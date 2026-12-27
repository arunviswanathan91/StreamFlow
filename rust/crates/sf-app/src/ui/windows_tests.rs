//! Graphs, screens and dialogs in windows of their own, against a stand-in for the operating system: it keeps each
//! window's place, size, title and the one with the keyboard, and gives every window its own events.

use super::classic::{classic, node, PATH};
use super::*;
use crate::ui::theme::Look;
use crate::ui::windows::{graph_vid, screen_vid};
use crate::ui::Module;
use eframe::egui::{ViewportCommand, ViewportId, ViewportInfo};
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Default)]
struct Desk {
    windows: HashMap<ViewportId, (Rect, String)>,
    drawn: HashMap<ViewportId, String>,
    focus: Option<ViewportId>,
    events: HashMap<ViewportId, Vec<egui::Event>>,
    closing: Option<ViewportId>,
    time: f64,
}

thread_local! {
    static DESK: RefCell<Desk> = RefCell::default();
}

impl Desk {
    fn input(&mut self, v: ViewportId) -> egui::RawInput {
        self.time += 0.004;
        let mut infos: HashMap<ViewportId, ViewportInfo> = HashMap::new();
        for (id, r) in self.windows.iter().map(|(k, w)| (*k, w.0)).chain([(ViewportId::ROOT, screen())]) {
            let mut i = ViewportInfo { focused: Some(self.focus.unwrap_or(ViewportId::ROOT) == id), inner_rect: Some(r), outer_rect: Some(r), monitor_size: Some(egui::vec2(2400.0, 1000.0)), maximized: Some(false), ..Default::default() };
            if self.closing == Some(id) {
                i.events.push(egui::ViewportEvent::Close);
            }
            infos.insert(id, i);
        }
        if self.closing == Some(v) {
            self.closing = None;
        }
        let size = self.windows.get(&v).map_or(screen().size(), |w| w.0.size());
        egui::RawInput { viewport_id: v, viewports: infos.into_iter().collect(), screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), time: Some(self.time), focused: true, events: self.events.remove(&v).unwrap_or_default(), ..Default::default() }
    }

    fn output(&mut self, v: ViewportId, out: &egui::FullOutput) {
        self.drawn.insert(v, drawn_text(out).join("\n"));
        for (id, o) in &out.viewport_output {
            for c in &o.commands {
                match c {
                    ViewportCommand::Focus => self.focus = Some(*id),
                    ViewportCommand::InnerSize(s) => {
                        if let Some(w) = self.windows.get_mut(id) {
                            w.0 = Rect::from_min_size(w.0.min, *s);
                        }
                    }
                    ViewportCommand::OuterPosition(p) => {
                        if let Some(w) = self.windows.get_mut(id) {
                            w.0 = Rect::from_min_size(*p, w.0.size());
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn desk() -> egui::Context {
    let ctx = egui::Context::default();
    ctx.set_embed_viewports(false);
    DESK.with(|d| *d.borrow_mut() = Desk { time: 1.0, ..Default::default() });
    egui::Context::set_immediate_viewport_renderer(|ctx, mut v| {
        let id = v.ids.this;
        let input = DESK.with(|d| {
            let mut d = d.borrow_mut();
            let new = Rect::from_min_size(v.builder.position.unwrap_or_default(), v.builder.inner_size.unwrap());
            let w = d.windows.entry(id).or_insert((new, String::new()));
            w.1 = v.builder.title.clone().unwrap_or_default();
            d.input(id)
        });
        let out = ctx.run(input, |c| (v.viewport_ui_cb)(c));
        DESK.with(|d| d.borrow_mut().output(id, &out));
    });
    ctx
}

fn step(app: &mut App, ctx: &egui::Context) {
    let input = DESK.with(|d| d.borrow_mut().input(ViewportId::ROOT));
    let out = ctx.run(input, |c| app.show(c));
    DESK.with(|d| {
        let mut d = d.borrow_mut();
        d.output(ViewportId::ROOT, &out);
        // a window nothing asked for in this frame is gone
        let live: Vec<ViewportId> = out.viewport_output.keys().copied().collect();
        d.windows.retain(|k, _| live.contains(k));
        if d.focus.is_some_and(|f| f != ViewportId::ROOT && !d.windows.contains_key(&f)) {
            d.focus = None;
        }
    });
}

fn steps(app: &mut App, ctx: &egui::Context) {
    (0..6).for_each(|_| step(app, ctx));
}

fn send(app: &mut App, ctx: &egui::Context, v: ViewportId, e: Vec<egui::Event>) {
    DESK.with(|d| {
        let mut d = d.borrow_mut();
        d.focus = Some(v);
        d.events.insert(v, e);
    });
    step(app, ctx);
}

fn press(app: &mut App, ctx: &egui::Context, v: ViewportId, p: Pos2, times: usize) {
    DESK.with(|d| d.borrow_mut().time += 1.0);
    send(app, ctx, v, vec![egui::Event::PointerMoved(p)]);
    for _ in 0..times {
        send(app, ctx, v, vec![button(p, true)]);
        send(app, ctx, v, vec![button(p, false)]);
    }
    steps(app, ctx);
}

fn windows() -> HashMap<ViewportId, (Rect, String)> {
    DESK.with(|d| d.borrow().windows.clone())
}

fn text(v: ViewportId) -> String {
    DESK.with(|d| d.borrow().drawn.get(&v).cloned().unwrap_or_default())
}

fn key_of(k: egui::Key, ctrl: bool) -> Vec<egui::Event> {
    let modifiers = if ctrl { egui::Modifiers::COMMAND | egui::Modifiers::CTRL } else { Default::default() };
    [true, false].map(|pressed| egui::Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers }).to_vec()
}

fn started(look: Look) -> (egui::Context, App) {
    let ctx = desk();
    let mut app = classic(&egui::Context::default());
    app.set_look(look);
    steps(&mut app, &ctx);
    (ctx, app)
}

/// A point inside the only gate of a graph, off its name, in its window.
fn inside_gate(app: &App, id: u64) -> Pos2 {
    let s = app.ws.explore.seen.iter().find(|s| s.id == id).expect("the graph was drawn");
    assert_eq!(s.window, graph_vid(id));
    s.map.to_screen((20_000.0, 20_000.0))
}

#[test]
fn a_double_click_on_a_gate_opens_its_cells_in_a_window_at_every_depth() {
    let (ctx, mut app) = started(Look::Classic);
    app.open_tab(0, GateTree::ROOT).unwrap();
    steps(&mut app, &ctx);
    for depth in 1..=PATH.len() {
        let from = app.active_graph().unwrap();
        assert_eq!(windows().len(), depth);
        let at = inside_gate(&app, from);
        press(&mut app, &ctx, graph_vid(from), at, 2);
        let id = app.active_graph().unwrap();
        assert_eq!(app.session.window(id).unwrap().node, node(&app, 0, depth), "depth {depth}");
        assert!(windows()[&graph_vid(id)].1.contains(PATH[depth - 1]));
        assert_eq!(DESK.with(|d| d.borrow().focus), Some(graph_vid(id)), "the new window has the keyboard");
    }
    assert!(text(ViewportId::ROOT).contains("6 graphs are open"));
    // beside the main window, on the monitor, each in a place of its own
    let r: Vec<Rect> = windows().values().map(|w| w.0).collect();
    for (k, a) in r.iter().enumerate() {
        assert!(r[..k].iter().all(|b| b.min != a.min), "{r:?}");
    }
}

#[test]
fn keys_and_closing_belong_to_the_window_that_has_the_keyboard() {
    let (ctx, mut app) = started(Look::Classic);
    let a = app.open_tab(0, GateTree::ROOT).unwrap();
    let b = app.open_tab(1, GateTree::ROOT).unwrap();
    steps(&mut app, &ctx);
    send(&mut app, &ctx, graph_vid(a), key_of(egui::Key::R, false));
    assert_eq!((app.session.window(a).unwrap().tool, app.session.window(b).unwrap().tool), (Tool::Rectangle, Tool::Pointer));
    assert_eq!(app.active_graph(), Some(a));
    // a gate drawn in it, then undone with the keys there
    let seen = *app.ws.explore.seen.iter().find(|s| s.id == a).unwrap();
    let (p, q) = (seen.map.to_screen((150_000.0, 98_000.0)), seen.map.to_screen((199_000.0, 40_000.0)));
    let n = app.session.tree(0).len();
    send(&mut app, &ctx, graph_vid(a), vec![egui::Event::PointerMoved(p)]);
    send(&mut app, &ctx, graph_vid(a), vec![button(p, true)]);
    send(&mut app, &ctx, graph_vid(a), vec![egui::Event::PointerMoved(q)]);
    send(&mut app, &ctx, graph_vid(a), vec![button(q, false)]);
    steps(&mut app, &ctx);
    assert_eq!(app.session.tree(0).len(), n + 1);
    send(&mut app, &ctx, graph_vid(a), key_of(egui::Key::Escape, false));
    steps(&mut app, &ctx);
    send(&mut app, &ctx, graph_vid(a), key_of(egui::Key::Z, true));
    steps(&mut app, &ctx);
    assert_eq!(app.session.tree(0).len(), n);
    // Ctrl+W closes this one, the system's button the other
    send(&mut app, &ctx, graph_vid(a), key_of(egui::Key::W, true));
    steps(&mut app, &ctx);
    assert!(app.session.window(a).is_none() && app.session.window(b).is_some());
    DESK.with(|d| d.borrow_mut().closing = Some(graph_vid(b)));
    steps(&mut app, &ctx);
    assert!(app.session.windows.is_empty() && windows().is_empty());
}

#[test]
fn compensation_and_every_other_screen_open_in_their_own_window_and_go_back() {
    let (ctx, mut app) = started(Look::Classic);
    let all: Vec<Module> = Module::GROUPS.iter().flat_map(|g| g.1.iter().copied()).filter(|m| *m != Module::Workstation).collect();
    for m in all {
        app.set_module(m);
        steps(&mut app, &ctx);
        assert_eq!(app.module, Module::Workstation, "{}", m.label());
        let w = windows();
        assert!(w[&screen_vid(m)].1.contains(m.label()));
        assert!(!text(screen_vid(m)).is_empty());
        DESK.with(|d| d.borrow_mut().closing = Some(screen_vid(m)));
        steps(&mut app, &ctx);
        assert!(windows().is_empty(), "{} closed", m.label());
    }
    // the wizard beside its screen
    app.set_module(Module::Compensation);
    app.open_comp_wizard();
    steps(&mut app, &ctx);
    assert!(windows().values().any(|w| w.1 == "Compensation wizard") && windows().len() == 2);
    let v = *windows().iter().find(|w| w.1 .1 == "Compensation wizard").unwrap().0;
    assert!(text(v).contains("Calculate"));
    DESK.with(|d| d.borrow_mut().closing = Some(v));
    steps(&mut app, &ctx);
    assert!(!app.comp.wiz.open && windows().len() == 1);
    // back into the main window: it stays there when it is asked for again
    app.screen_in(Module::Compensation);
    steps(&mut app, &ctx);
    assert!(app.module == Module::Compensation && windows().is_empty());
    app.set_module(Module::Workstation);
    steps(&mut app, &ctx);
    app.set_module(Module::Compensation);
    steps(&mut app, &ctx);
    assert!(app.module == Module::Compensation && windows().is_empty());
}

#[test]
fn a_dialog_opens_in_the_window_it_was_asked_from_and_only_there() {
    let (ctx, mut app) = started(Look::Classic);
    let a = app.open_tab(0, GateTree::ROOT).unwrap();
    steps(&mut app, &ctx);
    app.dlg.keywords = Some(0);
    steps(&mut app, &ctx);
    assert!(text(graph_vid(a)).contains("$TOT") || text(graph_vid(a)).contains("eyword"), "{}", text(graph_vid(a)));
    assert_eq!(app.own.here, ViewportId::ROOT);
    // it stays there while the main window is used
    send(&mut app, &ctx, ViewportId::ROOT, vec![]);
    steps(&mut app, &ctx);
    assert!(app.own.floating && text(graph_vid(a)).contains("eyword"));
    // its window closes: the dialog goes to the main one instead of being lost
    DESK.with(|d| d.borrow_mut().closing = Some(graph_vid(a)));
    steps(&mut app, &ctx);
    assert!(app.dlg.keywords.is_some() && windows().is_empty() && app.own.floating);
}

#[test]
fn a_fold_and_the_channel_list_make_the_window_larger_not_the_plot_smaller() {
    let (ctx, mut app) = started(Look::Classic);
    let a = app.open_tab(0, GateTree::ROOT).unwrap();
    steps(&mut app, &ctx);
    let v = graph_vid(a);
    let (size, plot) = (windows()[&v].0.size(), app.ws.graphs[&a].plot_rect.unwrap());
    let head = app.ws.classic.wins[&a].fold_rects[2].center();
    press(&mut app, &ctx, v, head, 1);
    assert!(windows()[&v].0.height() > size.y + 30.0);
    assert!((app.ws.graphs[&a].plot_rect.unwrap().width() - plot.width()).abs() < 1.5);
    let head = app.ws.classic.wins[&a].fold_rects[2].center();
    press(&mut app, &ctx, v, head, 1);
    assert!((windows()[&v].0.height() - size.y).abs() < 1.5);
    let at = app.ws.classic.wins[&a].x_button.center();
    press(&mut app, &ctx, v, at, 1);
    assert!(windows()[&v].0.width() > size.x + 200.0);
    assert!((app.ws.graphs[&a].plot_rect.unwrap().width() - plot.width()).abs() < 1.5);
    assert!(text(v).contains("click to keep") && !text(ViewportId::ROOT).contains("click to keep"));
    app.stop_trying();
    steps(&mut app, &ctx);
    assert!((windows()[&v].0.width() - size.x).abs() < 1.5);
}

#[test]
fn the_streamflow_look_keeps_everything_inside_until_it_is_taken_out() {
    let (ctx, mut app) = started(Look::StreamFlow);
    let a = app.open_tab(0, GateTree::ROOT).unwrap();
    app.open_tab(0, node(&app, 0, 1)).unwrap();
    app.set_module(Module::Compensation);
    steps(&mut app, &ctx);
    assert!(windows().is_empty() && app.module == Module::Compensation);
    app.screen_out(Module::Compensation);
    app.ws.detached.insert(a);
    steps(&mut app, &ctx);
    assert!(app.module == Module::Workstation && windows().len() == 2);
    app.put_graph_in(a);
    steps(&mut app, &ctx);
    assert_eq!(windows().len(), 1);
    // the setting takes everything out, and brings everything in
    app.set_own(true);
    steps(&mut app, &ctx);
    assert_eq!(windows().len(), 3);
    app.set_own(false);
    steps(&mut app, &ctx);
    assert!(windows().is_empty() && app.session.windows.len() == 2);
}

#[test]
fn an_agent_sees_the_screen_it_asked_for_in_the_main_window() {
    let (ctx, mut app) = started(Look::Classic);
    app.own.asked = Some(Module::Statistics);
    app.set_module(Module::Statistics);
    steps(&mut app, &ctx);
    assert!(app.module == Module::Statistics && windows().is_empty());
    app.set_module(Module::Workstation);
    steps(&mut app, &ctx);
    app.set_module(Module::Statistics);
    steps(&mut app, &ctx);
    assert!(app.module == Module::Workstation && windows().len() == 1);
}

#[test]
fn side_by_side_lays_the_windows_over_no_other() {
    let (ctx, mut app) = started(Look::Classic);
    for n in 0..4 {
        let n = node(&app, 0, n + 1);
        app.open_tab(0, n).unwrap();
    }
    steps(&mut app, &ctx);
    app.arrange_windows(true);
    steps(&mut app, &ctx);
    let r: Vec<Rect> = windows().values().map(|w| w.0).collect();
    for (k, a) in r.iter().enumerate() {
        assert!(a.left() >= 0.0 && a.right() <= 2400.0, "{a:?}");
        // two rows of the smallest windows do not fit a low monitor: they are stepped, never on one place
        assert!(r[..k].iter().all(|b| (b.min - a.min).length() > 100.0), "{r:?}");
    }
}
