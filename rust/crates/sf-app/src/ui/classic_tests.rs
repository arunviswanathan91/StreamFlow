//! The Classic look: the same session under another arrangement. Everything here goes through the window, as a hand would.

use super::*;
use crate::ui::classic::Line;
use crate::ui::theme::Look;
use crate::ui::Module;

pub(super) fn sample(name: &str, seed: u64) -> LoadedSample {
    let mut rng = Rng::new(seed);
    let ev = (0..2000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (rng.next_f64() * 20_000.0 - 500.0) as f32, (rng.next_f64() * 20_000.0 - 500.0) as f32]).collect();
    LoadedSample::synthetic(name, &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], ev)
}

pub(super) const PATH: [&str; 5] = ["Cells", "Single", "Live", "CD3+", "CD4+"];

/// Three samples, five gates one inside the other in the first, the Classic look on.
pub(super) fn classic(ctx: &egui::Context) -> App {
    let mut app = App::new();
    for (k, n) in ["a.fcs", "b.fcs", "c.fcs"].iter().enumerate() {
        app.session.add_sample(sample(n, k as u64 + 3));
    }
    // in the first sample only, so that a copy or a shared gate can be told
    app.session.draw_target = crate::session::DrawTarget::ThisSample;
    let mut node = GateTree::ROOT;
    for (i, name) in PATH.iter().enumerate() {
        let w = app.session.open_population(0, node).unwrap();
        let cut = 190_000.0 - 20_000.0 * i as f64;
        node = app.session.commit_shape(w, &Shape::Rect { x0: 1000.0, x1: cut, y0: 1000.0, y1: 95_000.0 }, name).unwrap();
    }
    app.close_graphs(None);
    app.set_look(Look::Classic);
    settle(&mut app, ctx);
    app
}

fn click(app: &mut App, ctx: &egui::Context, p: Pos2) {
    // far enough from the last click in time that two of these are never one double click
    CLOCK.with(|c| c.set(c.get() + 1.0));
    pointer(app, ctx, vec![egui::Event::PointerMoved(p)]);
    pointer(app, ctx, vec![button(p, true)]);
    pointer(app, ctx, vec![button(p, false)]);
    settle(app, ctx);
}

fn twice(app: &mut App, ctx: &egui::Context, p: Pos2) {
    CLOCK.with(|c| c.set(c.get() + 1.0));
    pointer(app, ctx, vec![egui::Event::PointerMoved(p)]);
    for on in [true, false, true, false] {
        pointer(app, ctx, vec![button(p, on)]);
    }
    settle(app, ctx);
}

fn drag(app: &mut App, ctx: &egui::Context, a: Pos2, b: Pos2) {
    drag_with(app, ctx, Default::default(), a, b);
    settle(app, ctx);
}

fn row(app: &App, want: impl Fn(&Line) -> bool) -> Rect {
    app.ws.classic.rows.iter().find(|r| want(&r.0)).expect("the row is in view").1
}

/// A point on a row's name, right of the fold mark.
fn on_name(r: Rect) -> Pos2 {
    Pos2::new(r.left() + 230.0, r.center().y)
}

pub(super) fn node(app: &App, s: usize, depth: usize) -> usize {
    app.session.tree(s).find(&PATH[..depth]).unwrap()
}

fn press_button(app: &mut App, ctx: &egui::Context, name: &str) {
    let r = app.ws.classic.buttons.iter().find(|b| b.0 == name).unwrap_or_else(|| panic!("no button {name}")).1;
    click(app, ctx, r.center());
}

#[test]
fn the_look_changes_the_arrangement_and_nothing_of_the_workspace() {
    let ctx = egui::Context::default();
    let mut app = classic(&ctx);
    let steps = app.session.undo_seq();
    let count = app.session.count(0, node(&app, 0, 5));
    let text = drawn_text(&frame(&mut app, &ctx)).join("\n");
    for t in ["Workspace", "Tools", "Reports", "Configure", "Navigate", "Shared gates", "#Cells", "CD4+"] {
        assert!(text.contains(t), "{t} is drawn");
    }
    press_button(&mut app, &ctx, "Configure");
    press_button(&mut app, &ctx, "StreamFLOW look");
    assert_eq!(app.look, Look::StreamFlow);
    assert!(!drawn_text(&frame(&mut app, &ctx)).join("\n").contains("Shared gates"));
    assert_eq!((app.session.undo_seq(), app.session.count(0, node(&app, 0, 5))), (steps, count));
}

#[test]
fn every_button_of_the_ribbon_does_something_and_the_tab_follows_the_screen() {
    let ctx = egui::Context::default();
    let mut app = classic(&ctx);
    let to = |app: &mut App, tab: &str, name: &str| {
        press_button(app, &ctx, tab);
        press_button(app, &ctx, name);
    };
    for (tab, name, m) in [
        ("Workspace", "Quality", Module::Qc),
        ("Workspace", "Table", Module::Statistics),
        ("Workspace", "Compensation", Module::Compensation),
        ("Workspace", "Unmixing", Module::Spectral),
        ("Tools", "Maps", Module::DimReduction),
        ("Tools", "Clustering", Module::Clustering),
        ("Tools", "Classifier", Module::Classifier),
        ("Tools", "Compare groups", Module::StatsComparison),
        ("Tools", "Across samples", Module::CrossSample),
        ("Tools", "Over time", Module::Longitudinal),
        ("Tools", "3D", Module::Scatter3d),
        ("Tools", "Panel", Module::PanelDesigner),
        ("Tools", "Assays", Module::Assays),
        ("Tools", "Plugins", Module::Plugins),
        ("Reports", "Layout", Module::Layout),
        ("Reports", "Export", Module::Export),
        ("Reports", "Analysis log", Module::AnalysisLog),
        ("Workspace", "Samples", Module::Workstation),
    ] {
        to(&mut app, tab, name);
        assert_eq!(app.module, m, "{tab} > {name}");
    }
    // opened another way, the ribbon shows the tab that holds the screen
    app.set_module(Module::Clustering);
    settle(&mut app, &ctx);
    assert!(app.ws.classic.buttons.iter().any(|b| b.0 == "Clustering"));
    to(&mut app, "Workspace", "Groups…");
    to(&mut app, "Workspace", "Keywords");
    assert_eq!(app.dlg.keywords, Some(0));
    app.dlg.keywords = None;
    to(&mut app, "Workspace", "Channel markers…");
    assert!(app.ws.markers_open && app.module == Module::Workstation);
    app.ws.markers_open = false;
    to(&mut app, "Workspace", "At a glance");
    assert!(app.classic_glance());
    to(&mut app, "Workspace", "At a glance");
    assert!(!app.classic_glance());
    to(&mut app, "Configure", "Inspector");
    assert!(app.dock_open(crate::ui::docks::Side::Right));
    to(&mut app, "Configure", "Shortcuts");
    assert!(app.shortcuts_open);
    // a double click on the tab folds the bands, another tab brings them back
    app.shortcuts_open = false;
    settle(&mut app, &ctx);
    let tab = app.ws.classic.buttons.iter().find(|b| b.0 == "Configure").unwrap().1.center();
    twice(&mut app, &ctx, tab);
    assert!(!app.ws.classic.ribbon);
    press_button(&mut app, &ctx, "Tools");
    assert!(app.ws.classic.ribbon);
}

#[test]
fn a_double_click_opens_a_graph_window_at_every_depth() {
    let ctx = egui::Context::default();
    let mut app = classic(&ctx);
    for depth in 0..=5 {
        let n = if depth == 0 { GateTree::ROOT } else { node(&app, 0, depth) };
        let r = row(&app, |l| l.sample == 0 && l.node == n && l.stat.is_none());
        twice(&mut app, &ctx, on_name(r));
        let w = app.session.windows.iter().find(|w| w.sample == 0 && w.node == n).unwrap_or_else(|| panic!("depth {depth} opened"));
        assert_eq!(app.ws.tab, Tab::Graph(w.id));
        assert!(app.ws.graphs[&w.id].plot_rect.is_some(), "depth {depth} is drawn");
    }
    assert_eq!(app.session.windows.len(), 6);
    // and from the gate in the plot itself
    app.close_graphs(None);
    let (w, _) = ready_tab(&mut app, &ctx);
    let cells = node(&app, 0, 1);
    let label = app.ws.graphs[&w].label_rects.iter().find(|l| l.0 == cells).expect("the gate has its name").1;
    twice(&mut app, &ctx, label.center());
    assert!(app.session.windows.iter().any(|w| w.node == cells), "the gate's own double click");
}

#[test]
fn windows_stay_on_the_canvas_and_side_by_side_covers_none() {
    let ctx = egui::Context::default();
    let mut app = classic(&ctx);
    for d in 1..=5 {
        let n = node(&app, 0, d);
        app.open_tab(0, n).unwrap();
        settle(&mut app, &ctx);
    }
    let canvas = app.ws.classic.canvas;
    // thrown far outside, a window stops at the edge
    let id = app.session.windows[0].id;
    let from = app.ws.classic.wins[&id].title.left_center() + egui::vec2(60.0, 0.0);
    app.ws.tab = Tab::Graph(id);
    settle(&mut app, &ctx);
    drag(&mut app, &ctx, from, Pos2::new(1495.0, 895.0));
    for w in app.ws.classic.wins.values() {
        assert!(canvas.expand(0.5).contains_rect(w.rect), "{:?} in {canvas:?}", w.rect);
        assert!(canvas.expand(0.5).contains_rect(w.title));
    }
    app.close_graphs(Some(id));
    let n = node(&app, 0, 2);
    let other = app.open_tab(0, n).unwrap();
    app.arrange_windows(true);
    settle(&mut app, &ctx);
    let (a, b) = (app.ws.classic.wins[&id].rect, app.ws.classic.wins[&other].rect);
    assert!(!a.shrink(1.0).intersects(b), "{a:?} {b:?}");
    // the last window closed with Ctrl+W leaves an empty canvas, not an old window
    for _ in 0..2 {
        pointer(&mut app, &ctx, vec![key(egui::Key::W, true, false)]);
        settle(&mut app, &ctx);
    }
    assert!(app.session.windows.is_empty() && app.ws.classic.wins.is_empty());
}

#[test]
fn the_table_answers_the_keys_after_a_press_in_it() {
    let ctx = egui::Context::default();
    let mut app = classic(&ctx);
    let r = row(&app, |l| l.sample == 0 && l.node == GateTree::ROOT);
    click(&mut app, &ctx, on_name(r));
    assert!(app.ws.classic.keys);
    let hit = |app: &mut App, k| {
        pointer(app, &ctx, vec![key(k, false, false)]);
        settle(app, &ctx);
    };
    hit(&mut app, egui::Key::ArrowDown);
    assert_eq!(app.session.selected, Some((0, node(&app, 0, 1))));
    hit(&mut app, egui::Key::Enter);
    assert_eq!(app.session.windows.len(), 1);
    hit(&mut app, egui::Key::ArrowLeft);
    assert!(app.ws.collapsed.contains(&(0, node(&app, 0, 1))));
    // past a folded population comes the next sample; the graph window keeps its own
    hit(&mut app, egui::Key::ArrowDown);
    assert_eq!(app.session.selected, Some((1, GateTree::ROOT)));
    assert_eq!(app.session.windows[0].sample, 0);
    hit(&mut app, egui::Key::ArrowUp);
    hit(&mut app, egui::Key::ArrowRight);
    assert!(app.ws.collapsed.is_empty());
    // F2 renames here and does not open the agent's panel
    hit(&mut app, egui::Key::F2);
    assert!(app.ws.rename.is_some() && !app.ai.open);
    app.ws.rename.as_mut().unwrap().2 = "White cells".into();
    hit(&mut app, egui::Key::Enter);
    assert!(app.session.tree(0).find(&["White cells"]).is_some());
    let n = app.session.tree(0).find(&["White cells"]).unwrap();
    assert_eq!(app.session.selected, Some((0, n)));
    hit(&mut app, egui::Key::Delete);
    assert!(app.session.tree(0).find(&["White cells"]).is_none(), "{} keys {} typing {} rename {:?}", app.status, app.ws.classic.keys, ctx.wants_keyboard_input(), app.ws.rename);
}

#[test]
fn a_statistic_is_a_row_under_its_population_and_can_be_taken_away() {
    let ctx = egui::Context::default();
    let mut app = classic(&ctx);
    let n = node(&app, 0, 1);
    app.toggle_stat(0, n, crate::stats_table::Metric::Median, "CD3-A");
    for _ in 0..4 {
        settle(&mut app, &ctx);
    }
    let r = row(&app, |l| l.node == n && l.stat == Some(0));
    let v = crate::stats_table::node_stat(&mut app.session, 0, n, crate::stats_table::Metric::Median, "CD3-A").unwrap();
    let text = drawn_text(&frame(&mut app, &ctx)).join("\n");
    assert!(text.contains(format!("{v:.1}").as_str()) && text.contains("Median : CD3-A"), "{text}");
    click(&mut app, &ctx, on_name(r));
    assert_eq!(app.ws.classic.stat, Some(0));
    pointer(&mut app, &ctx, vec![key(egui::Key::Delete, false, false)]);
    settle(&mut app, &ctx);
    assert!(app.session.tree(0).is_alive(n), "the statistic goes, not the population");
    assert!(!app.ws.classic.rows.iter().any(|r| r.0.stat.is_some()));
}

#[test]
fn a_row_dropped_on_a_group_or_a_sample_shares_or_copies_the_gate() {
    let ctx = egui::Context::default();
    let mut app = classic(&ctx);
    app.session.modify_group("", "Treated", &[1, 2], [200, 80, 20], false).ok();
    if app.session.group("Treated").is_none() {
        app.session.groups.push(crate::session::Group { name: "Treated".into(), members: vec!["b.fcs".into(), "c.fcs".into()], color: [200, 80, 20], synced: false });
    }
    settle(&mut app, &ctx);
    let group = |app: &App| app.ws.classic.group_rects.iter().find(|g| g.0 == "Treated").unwrap().1;
    let n = node(&app, 0, 1);
    // onto another sample: a copy there, and what was on the clipboard stays
    app.gate_copy(0, node(&app, 0, 5));
    let clip = app.ws.gate_clip.clone().unwrap().1;
    let (a, b) = (row(&app, |l| l.sample == 0 && l.node == n), row(&app, |l| l.sample == 1));
    drag(&mut app, &ctx, on_name(a), on_name(b));
    assert!(app.session.tree(1).find(&["Cells"]).is_some(), "{}", app.status);
    assert!(app.session.tree(2).find(&["Cells"]).is_none());
    assert_eq!(app.ws.gate_clip.clone().unwrap().1, clip);
    // onto a group: every sample of it
    let (a, g) = (row(&app, |l| l.sample == 0 && l.node == n), group(&app));
    drag(&mut app, &ctx, on_name(a), g.center());
    assert!(app.status.contains("already"), "{}", app.status);
    let old = app.session.tree(1).find(&["Cells"]).unwrap();
    app.gate_delete(1, old);
    settle(&mut app, &ctx);
    let (a, g) = (row(&app, |l| l.sample == 0 && l.node == n), group(&app));
    drag(&mut app, &ctx, on_name(a), g.center());
    assert!((1..3).all(|s| app.session.tree(s).find(&["Cells"]).is_some()), "{}", app.status);
    // a sample onto a group joins it
    let (a, g) = (row(&app, |l| l.sample == 0 && l.node == GateTree::ROOT), group(&app));
    drag(&mut app, &ctx, on_name(a), g.center());
    assert_eq!(app.session.member_indices("Treated"), vec![0, 1, 2]);
    // a click on the group shows its samples only
    let g = group(&app);
    click(&mut app, &ctx, g.center());
    assert_eq!(app.ws.cur_group.as_deref(), Some("Treated"));
}

#[test]
fn a_graph_window_changes_its_channels_steps_its_sample_and_opens_its_folds() {
    let ctx = egui::Context::default();
    let mut app = classic(&ctx);
    let (id, _) = ready_tab(&mut app, &ctx);
    let b = app.ws.classic.wins[&id].x_button.center();
    click(&mut app, &ctx, b);
    assert!(app.ws.shared.trying.as_ref().is_some_and(|t| t.x_axis), "the channel list opens");
    app.stop_trying();
    settle(&mut app, &ctx);
    for k in 0..3 {
        let r = app.ws.classic.wins[&id].fold_rects[k];
        click(&mut app, &ctx, r.center());
        assert!(app.ws.classic.wins[&id].open[k], "fold {k}");
        let (w, c) = (app.ws.classic.wins[&id].rect, app.ws.classic.canvas);
        assert!(c.expand(0.5).contains_rect(w));
        let r = app.ws.classic.wins[&id].fold_rects[k];
        click(&mut app, &ctx, r.center());
        assert!(!app.ws.classic.wins[&id].open[k]);
    }
    // a second window on the same cells, then both a sample further
    app.graph_twin(id);
    settle(&mut app, &ctx);
    assert_eq!(app.session.windows.len(), 2);
    app.close_graphs(Some(id));
    app.open_tab(1, GateTree::ROOT).unwrap();
    app.step_graphs(id, 1, true);
    let mut s: Vec<usize> = app.session.windows.iter().map(|w| w.sample).collect();
    s.sort();
    assert_eq!(s, [1, 2]);
    settle(&mut app, &ctx);
    // the same window goes into a gate and back up
    app.hop_sample(id, 0);
    let n = node(&app, 0, 1);
    app.graph_goes(id, 0, n);
    assert_eq!(app.session.window(id).unwrap().node, n);
    settle(&mut app, &ctx);
    assert!(app.ws.graphs[&id].plot_rect.is_some());
}

#[test]
fn a_gate_is_drawn_in_a_graph_window_like_in_the_other_look() {
    let ctx = egui::Context::default();
    let mut app = classic(&ctx);
    let id = app.open_tab(1, GateTree::ROOT).unwrap();
    settle(&mut app, &ctx);
    app.set_tool(id, Tool::Rectangle);
    let plot = app.ws.graphs[&id].plot_rect.unwrap();
    assert!((plot.width() - plot.height()).abs() < 0.5, "the plot stays square");
    drag(&mut app, &ctx, plot.lerp_inside(egui::vec2(0.2, 0.2)), plot.lerp_inside(egui::vec2(0.7, 0.7)));
    assert_eq!(app.session.tree(1).children(GateTree::ROOT).unwrap().len(), 1, "{}", app.status);
    // the wheel, the keys and the undo of the ribbon work on it
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, false)]);
    assert!(app.session.tree(1).children(GateTree::ROOT).unwrap().is_empty());
}

#[test]
fn an_empty_program_and_small_windows_draw_without_a_fault() {
    let ctx = egui::Context::default();
    let mut app = App::new();
    app.set_look(Look::Classic);
    settle(&mut app, &ctx);
    let mut app = classic(&ctx);
    app.open_tab(0, GateTree::ROOT).unwrap();
    let n = node(&app, 0, 5);
    app.open_tab(0, n).unwrap();
    for size in [(1100.0, 700.0), (820.0, 520.0), (640.0, 400.0), (2400.0, 1300.0)] {
        for _ in 0..3 {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(size.0, size.1))), ..Default::default() };
            let _ = ctx.run(input, |c| app.show(c));
        }
    }
    app.toggle_focus();
    settle(&mut app, &ctx);
    assert!(app.ws.classic.rows.is_empty() || !app.ws.classic.keys);
    app.toggle_focus();
    app.toggle_across();
    settle(&mut app, &ctx);
    app.toggle_across();
    settle(&mut app, &ctx);
}

/// Pictures of the look (`SF_SNAPSHOT_DIR`) on a workspace of your own (`SF_CLASSIC_WS`, a .sfw).
#[test]
#[ignore]
fn classic_pictures() {
    let out = std::env::var_os("SF_SNAPSHOT_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("sf-snapshots"));
    std::fs::create_dir_all(&out).unwrap();
    let Some(ws) = std::env::var_os("SF_CLASSIC_WS").map(std::path::PathBuf::from) else {
        eprintln!("SKIPPED: SF_CLASSIC_WS is not set");
        return;
    };
    for (dark, w, h) in [(false, 1440usize, 900usize), (true, 1000, 640)] {
        let ctx = egui::Context::default();
        let mut snap = crate::ui::snapshot::Snapshotter::default();
        let mut app = App::new();
        app.theme_choice = if dark { theme::Choice::Dark } else { theme::Choice::Light };
        app.open_workspace_fresh(&ws);
        app.set_look(Look::Classic);
        let mut t = 1.0;
        let mut run = |app: &mut App, name: &str, events: Vec<egui::Event>| {
            let events_empty = events.is_empty();
            let mut ev = Some(events);
            // a press or a release alone is two frames, so that the two make a click
            let last = if name.is_empty() && !events_empty { 1 } else { 17 };
            for k in 0..=last {
                t += 0.03;
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w as f32, h as f32))), time: Some(t), events: ev.take().unwrap_or_default(), ..Default::default() };
                let o = ctx.run(input, |c| app.show(c));
                snap.update(&o.textures_delta);
                if k == last && !name.is_empty() {
                    crate::ui::snapshot::write_png(&out.join(format!("classic-{w}-{name}.png")), w, h, &snap.render(&ctx, &o, w, h)).unwrap();
                }
            }
        };
        app.close_graphs(None);
        run(&mut app, "empty", vec![]);
        let kids: Vec<_> = app.session.tree(0).self_and_descendants(GateTree::ROOT).unwrap().into_iter().take(4).collect();
        for n in kids {
            let id = app.open_tab(0, n).unwrap();
            let _ = id;
            run(&mut app, "", vec![]);
        }
        let n = app.session.tree(0).children(GateTree::ROOT).unwrap()[0];
        let chan = app.session.sample(0).channels.last().unwrap().clone();
        app.toggle_stat(0, n, crate::stats_table::Metric::Median, &chan);
        run(&mut app, "graphs", vec![]);
        app.arrange_windows(true);
        let id = app.session.windows[0].id;
        app.ws.tab = Tab::Graph(id);
        app.session.selected = Some((0, n));
        run(&mut app, "tiled", vec![]);
        app.arrange_windows(false);
        app.ws.tab = Tab::Graph(id);
        for k in 0..3 {
            app.ws.classic.wins.get_mut(&id).unwrap().open = std::array::from_fn(|i| i == k);
            run(&mut app, &format!("fold-{k}"), vec![]);
        }
        app.close_graphs(Some(id));
        app.ws.classic.wins.get_mut(&id).unwrap().open = [false; 3];
        run(&mut app, "", vec![]);
        for (name, at) in [("channels", app.ws.classic.wins[&id].x_button.center()), ("file-menu", app.ws.classic.wins[&id].title.left_bottom() + egui::vec2(20.0, 11.0)), ("go-menu", app.ws.classic.wins[&id].title.left_bottom() + egui::vec2(180.0, 11.0))] {
            run(&mut app, "", vec![egui::Event::PointerMoved(at)]);
            run(&mut app, "", vec![button(at, true)]);
            run(&mut app, name, vec![button(at, false)]);
            run(&mut app, "", vec![key(egui::Key::Escape, false, false)]);
            app.stop_trying();
        }
        for (tab, m) in [("Tools", Module::Clustering), ("Reports", Module::Layout), ("Configure", Module::Compensation)] {
            app.set_module(m);
            run(&mut app, "", vec![]);
            let at = app.ws.classic.buttons.iter().find(|b| b.0 == tab).unwrap().1.center();
            run(&mut app, "", vec![egui::Event::PointerMoved(at)]);
            run(&mut app, "", vec![button(at, true)]);
            run(&mut app, "", vec![button(at, false)]);
            run(&mut app, tab, vec![]);
        }
    }
}
