//! One graph tab: toolbar, breadcrumb, axis controls, the density canvas with gates, and the options panel.

use super::{cross_view::short_all, theme, workstation::Tab, App};
use crate::axis::ticks;
use crate::density::{bin, hist_path, hist_ticks, histogram, histogram_curve, render_kind, HistCurve, HistStyle, PlotKind, PlotStyle, Range};
use crate::drawing::{Drawing, Shape, Tool};
use crate::gate_edit::{self, Handle, Side};
use crate::session::{default_scale, GraphWindow};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, TextureOptions};
use sf_core::scale::ScaleSpec;
use sf_core::stats;
use sf_gating::{Gate, GateKind, GateTree, NodeId, NodeKind};
use std::collections::HashMap;

/// Display-space <-> screen mapping of a plot area (y grows upward in data, downward on screen).
#[derive(Debug, Clone, Copy)]
pub struct Mapper {
    pub rect: Rect,
    pub range: Range,
}

impl Mapper {
    pub fn to_screen(&self, p: (f64, f64)) -> Pos2 {
        let fx = (p.0 - self.range.x0) / (self.range.x1 - self.range.x0);
        let fy = (p.1 - self.range.y0) / (self.range.y1 - self.range.y0);
        Pos2::new(self.rect.left() + fx as f32 * self.rect.width(), self.rect.bottom() - fy as f32 * self.rect.height())
    }

    pub fn to_data(&self, s: Pos2) -> (f64, f64) {
        let fx = ((s.x - self.rect.left()) / self.rect.width()) as f64;
        let fy = ((self.rect.bottom() - s.y) / self.rect.height()) as f64;
        (self.range.x0 + fx * (self.range.x1 - self.range.x0), self.range.y0 + fy * (self.range.y1 - self.range.y0))
    }
}

/// How gates are drawn on this tab.
#[derive(Debug, Clone)]
pub struct GateStyle {
    pub color: Color32,
    pub width: f32,
    pub labels: bool,
    pub fill: bool,
    /// Draw the FMO reference lines.
    pub fmo: bool,
    /// Show each gate's % of parent and event count / its median(s).
    pub freqs: bool,
    pub medians: bool,
    /// While drawing, a gate edge near a density valley snaps onto it.
    pub snap: bool,
    /// A green / yellow / red dot by each gate: how cleanly its outline separates (see `gate_quality`).
    pub confidence: bool,
}

impl Default for GateStyle {
    fn default() -> Self {
        GateStyle { color: theme::GATE_RED, width: 1.8, labels: true, fill: false, fmo: true, freqs: true, medians: false, snap: false, confidence: false }
    }
}

/// Per-tab rendering cache and view state.
pub struct GraphUi {
    pub tex: Option<TextureHandle>,
    pub key: u64,
    pub range: Option<Range>,
    pub shown: usize,
    /// Set when axes changed; forces an auto range on the next frame.
    pub refit: bool,
    /// Where the plot area was last drawn on screen (for hit-testing and tests).
    pub plot_rect: Option<Rect>,
    /// Time and screen position of the previous click, to recognise a closing double-click ourselves.
    pub last_click: Option<(f64, Pos2)>,
    pub style: GateStyle,
    /// Population points cached per (version, node, axes), so resizing only re-bins.
    pts: Option<(u64, Vec<(f64, f64)>)>,
    summary: Option<(u64, Vec<(String, String)>)>,
    /// A gate being moved or resized: nothing is committed until the button is released.
    pub edit: Option<EditDrag>,
    /// Dragging an FMO line: `true` = the X channel's line.
    pub fmo_drag: Option<bool>,
    /// Intercept lines: a dashed reference crosshair at (x, y) in raw channel units, with the share of events on
    /// each side. A guide only; it gates nothing.
    pub intercept: Option<(f64, f64)>,
    /// Dragging an intercept line: `true` = the vertical (X) one.
    pub intercept_drag: Option<bool>,
    /// Dragging a gate's label: the population path and its offset when the drag began.
    pub label_drag: Option<(Vec<String>, (f32, f32))>,
    /// Valleys (x, y) and the density grid of the shown points in the view, with the key they were made for.
    pub(super) quality: Option<(u64, Vec<f64>, Vec<f64>, crate::gate_quality::DensityGrid)>,
    /// Dragging a quadrant gate's crosshair (or one of its two lines).
    pub quad_drag: Option<QuadDrag>,
    /// The compare strip under the plot is open.
    pub strip_open: bool,
    pub strip: HashMap<usize, (u64, StripThumb)>,
    /// Where each sample's card was drawn last frame (for hit-testing and tests).
    pub strip_rects: Vec<(usize, Rect)>,
    /// The whole canvas (plot and axis labels) as last drawn, for exporting what is shown.
    pub canvas_rect: Option<Rect>,
    /// Histogram, contour and density options of this plot.
    pub plot: PlotStyle,
    /// Where the last right-click on the plot landed, and the gate under it.
    pub menu: Option<super::gate_menu::MenuTarget>,
    /// The histogram as last computed (heights, Y axis), for drawing and exporting.
    pub curve: Option<HistCurve>,
    /// Where each child gate's name was drawn last frame: a right-click or double-click there means that gate.
    pub label_rects: Vec<(NodeId, Rect)>,
    /// The two-parameter plot type shown before switching to a histogram, to go back to.
    pub last_2d: Option<PlotKind>,
    /// Backgating: a population below the shown one (path from the root, so it follows when the sample changes),
    /// drawn on top of the plot in `backgate_colour`.
    pub backgate: Option<Vec<String>>,
    pub backgate_colour: [u8; 3],
    /// The backgate overlay as last drawn (key, texture) and how many of its events were inside the view.
    bg_tex: Option<(u64, TextureHandle)>,
    pub bg_shown: usize,
    /// The lit cells as last drawn.
    pub(super) lit: Option<(u64, Lit)>,
    /// The window around it names the axes (the Classic look), so the drawing leaves the names out.
    pub bare: bool,
}

/// The cells of a population pointed at in the tree, ready to draw over a plot.
pub enum Lit {
    Dots(TextureHandle),
    Curve(HistCurve),
}

/// One sample's picture in the compare strip.
#[derive(Clone)]
pub enum StripThumb {
    Tex(TextureHandle),
    Hist(Vec<f32>),
}

/// One in-progress move of a quadrant crosshair: all four populations follow when the button is released.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuadDrag {
    pub node: NodeId,
    /// The crosshair before the drag, and where it would be now.
    pub orig: (f64, f64),
    pub now: (f64, f64),
    /// Which of the two coordinates this drag changes (a line moves one, the centre both).
    pub moves: (bool, bool),
}

/// One in-progress move / resize of a gate.
pub struct EditDrag {
    pub node: NodeId,
    pub handle: Handle,
    pub start: (f64, f64),
    pub orig: Gate,
    /// The gate as it would be at the pointer's current position (`None` while the result would be degenerate).
    pub preview: Option<Gate>,
}

impl GraphUi {
    pub fn new() -> GraphUi {
        GraphUi { tex: None, key: 0, range: None, shown: 0, refit: true, plot_rect: None, last_click: None, style: GateStyle::default(), pts: None, summary: None, edit: None, fmo_drag: None, intercept: None, intercept_drag: None, label_drag: None, quality: None, quad_drag: None, strip_open: false, strip: HashMap::new(), strip_rects: Vec::new(), canvas_rect: None, plot: PlotStyle::default(), menu: None, curve: None, label_rects: Vec::new(), last_2d: None, backgate: None, backgate_colour: [0xD0, 0x00, 0xD0], bg_tex: None, bg_shown: 0, lit: None, bare: false }
    }

    /// The population's points as last worked out, in the order of its events.
    pub(super) fn points(&self) -> Option<&Vec<(f64, f64)>> {
        self.pts.as_ref().map(|p| &p.1)
    }

    /// Let go of what a graph out of view holds; it is worked out again when it comes into view.
    pub(super) fn forget_points(&mut self) {
        (self.pts, self.tex, self.lit, self.quality, self.bg_tex, self.key) = (None, None, None, None, None, 0);
    }
}

impl Default for GraphUi {
    fn default() -> Self {
        GraphUi::new()
    }
}

pub(super) fn hash_of<T: std::hash::Hash>(t: T) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    t.hash(&mut h);
    h.finish()
}

/// The Hyperlog parameters, kept inside the Gating-ML 2.0 limits (0 < W <= M/2, -W <= A <= M - 2W).
fn hyperlog_params(ui: &mut egui::Ui, t: &mut f64, w: &mut f64, m: &mut f64, a: &mut f64) {
    ui.label("Top of scale (T)");
    ui.add(egui::DragValue::new(t).speed(100.0).range(1.0..=1.0e9));
    ui.label("Linear width (W, decades)");
    ui.add(egui::DragValue::new(w).speed(0.01).range(0.01..=2.0));
    ui.label("Decades (M)");
    ui.add(egui::DragValue::new(m).speed(0.05).range(1.0..=8.0));
    ui.label("Extra negative (A)");
    ui.add(egui::DragValue::new(a).speed(0.05).range(0.0..=3.0));
    if 2.0 * *w > *m {
        *w = *m / 2.0;
    }
    if *a > *m - 2.0 * *w {
        *a = *m - 2.0 * *w;
    }
}

fn scale_name(s: &ScaleSpec) -> &'static str {
    match s {
        ScaleSpec::Identity | ScaleSpec::Linear { .. } => "Linear",
        ScaleSpec::Arcsinh { .. } => "Arcsinh",
        ScaleSpec::Logicle { .. } => "Logicle",
        ScaleSpec::Hyperlog { .. } => "Hyperlog",
        ScaleSpec::Biex { .. } => "Biex",
        ScaleSpec::Log { .. } => "Log",
    }
}

/// The channel list of an axis menu, in sections so derived channels are easy to find: unmixed (spectral), then
/// compensated, then the measured channels. Headings appear only when a section is not the only one.
/// `labels[i]` is what is shown for `channels[i]` (the channel with its marker). A search box above the list keeps
/// only the parameters whose name or label holds every word typed (plan I4); the list scrolls under it.
pub(super) fn channel_list(ui: &mut egui::Ui, chan: &mut String, channels: &[String], labels: &[String]) {
    let shown_as = |c: &String| channels.iter().position(|x| x == c).and_then(|i| labels.get(i)).cloned().unwrap_or_else(|| c.clone());
    use crate::sample::{COMP_PREFIX, MAP_PREFIX, UNMIX_PREFIX};
    let query = theme::param_search(ui, "channels", channels.len(), true);
    let sections: [(&str, Vec<&String>); 4] = [
        ("Map (t-SNE / UMAP)", channels.iter().filter(|c| c.starts_with(MAP_PREFIX)).collect()),
        ("Unmixed", channels.iter().filter(|c| c.starts_with(UNMIX_PREFIX)).collect()),
        ("Compensated", channels.iter().filter(|c| c.starts_with(COMP_PREFIX)).collect()),
        ("Measured", channels.iter().filter(|c| !c.starts_with(UNMIX_PREFIX) && !c.starts_with(COMP_PREFIX) && !c.starts_with(MAP_PREFIX)).collect()),
    ];
    let shown = sections.iter().filter(|(_, v)| !v.is_empty()).count();
    let mut any = false;
    egui::ScrollArea::vertical().max_height(360.0).id_salt("chan_list").show(ui, |ui| {
        for (title, list) in &sections {
            let hits: Vec<&&String> = list.iter().filter(|c| theme::param_matches(&query, &[c.as_str(), &shown_as(c)])).collect();
            if hits.is_empty() {
                continue;
            }
            any = true;
            if shown > 1 {
                ui.label(RichText::new(format!("{title}  ({})", list.len())).size(11.0).strong().color(if *title != "Measured" && *title != "Compensated" { theme::accent() } else { theme::muted() }));
            }
            for c in hits {
                ui.selectable_value(chan, (*c).clone(), shown_as(c));
            }
        }
        if !any {
            ui.label(RichText::new("No parameter matches.").color(theme::muted()));
        }
    });
}

/// What a parameter picker lists for one sample: channels, their labels (with markers), ranges and the workspace's
/// default scales (plan I4).
pub(super) struct ParamMenu {
    pub channels: Vec<String>,
    pub labels: Vec<String>,
    pub ranges: Vec<f64>,
    pub defaults: std::collections::BTreeMap<String, ScaleSpec>,
}

impl ParamMenu {
    /// The highest value the detector of a channel can give.
    pub(super) fn range(&self, chan: &str) -> f64 {
        self.channels.iter().position(|c| c == chan).and_then(|i| self.ranges.get(i).copied()).unwrap_or(262_144.0)
    }

    /// The scale a channel opens on: the workspace's (scaling rules), else the built-in default.
    pub fn default_scale(&self, chan: &str) -> ScaleSpec {
        if let Some(s) = self.defaults.get(chan) {
            return s.clone();
        }
        let r = self.channels.iter().position(|c| c == chan).map_or(262_144.0, |i| self.ranges[i]);
        default_scale(chan, r)
    }
}

impl App {
    /// The parameter menu of sample `si`.
    pub(super) fn param_menu(&self, si: usize) -> ParamMenu {
        let s = self.session.sample(si);
        ParamMenu { labels: s.channels.iter().map(|c| self.session.channel_label(c)).collect(), channels: s.channels.clone(), ranges: s.ranges.clone(), defaults: self.session.scale_defaults.clone() }
    }
}

/// Every kind of scale an axis can have; a click changes to it with its usual settings.
pub(super) fn scale_choices(ui: &mut egui::Ui, scale: &mut ScaleSpec, range: f64) {
    if ui.selectable_label(matches!(scale, ScaleSpec::Identity), "Linear").clicked() {
        *scale = ScaleSpec::Identity;
    }
    if ui.selectable_label(matches!(scale, ScaleSpec::Arcsinh { .. }), "Arcsinh").clicked() {
        *scale = ScaleSpec::Arcsinh { cofactor: 150.0 };
    }
    if ui.selectable_label(matches!(scale, ScaleSpec::Logicle { .. }), "Logicle").clicked() {
        *scale = ScaleSpec::Logicle { t: range.max(262_144.0), w: 0.5, m: 4.5, a: 0.0 };
    }
    if ui.selectable_label(matches!(scale, ScaleSpec::Hyperlog { .. }), "Hyperlog").on_hover_text("Bagwell's hyperlog (Gating-ML 2.0): linear near zero, logarithmic at the top, like Logicle with a linear instead of an exponential term near zero").clicked() {
        *scale = ScaleSpec::Hyperlog { t: range.max(262_144.0), w: 0.5, m: 4.5, a: 0.0 };
    }
    if ui.selectable_label(matches!(scale, ScaleSpec::Biex { .. }), "Biex").on_hover_text("FlowJo's biexponential (width basis -10, 4.42 positive decades)").clicked() {
        *scale = ScaleSpec::Biex { neg: 0.0, width: -10.0, pos: 4.42, max: range.max(262_144.0) };
    }
    if ui.selectable_label(matches!(scale, ScaleSpec::Log { .. }), "Log").on_hover_text("Logarithmic, 4.5 decades below the top of the range; values below the lowest one pile up at the bottom of the axis (as in FlowJo)").clicked() {
        *scale = ScaleSpec::Log { offset: range.max(262_144.0) / 10f64.powf(4.5), decades: 4.5 };
    }
}

/// The settings of the scale an axis has.
pub(super) fn scale_params(ui: &mut egui::Ui, scale: &mut ScaleSpec) {
    match scale {
        ScaleSpec::Arcsinh { cofactor } => {
            ui.label("Cofactor");
            ui.add(egui::DragValue::new(cofactor).speed(1.0).range(0.1..=100_000.0));
            ui.horizontal(|ui| {
                for c in [5.0, 150.0, 6000.0] {
                    if ui.small_button(format!("{c}")).clicked() {
                        *cofactor = c;
                    }
                }
            });
        }
        ScaleSpec::Biex { neg, width, pos, max } => {
            ui.label("Width basis");
            ui.add(egui::DragValue::new(width).speed(1.0).range(-1000.0..=-1.0));
            ui.label("Positive decades");
            ui.add(egui::DragValue::new(pos).speed(0.05).range(2.0..=7.0));
            ui.label("Extra negative decades");
            ui.add(egui::DragValue::new(neg).speed(0.05).range(0.0..=1.0));
            ui.label("Top of scale");
            ui.add(egui::DragValue::new(max).speed(100.0).range(1.0..=1.0e9));
        }
        ScaleSpec::Log { offset, decades } => {
            ui.label("Decades");
            ui.add(egui::DragValue::new(decades).speed(0.05).range(1.0..=8.0));
            ui.label("Lowest value shown");
            ui.add(egui::DragValue::new(offset).speed(0.1).range(1e-6..=1.0e6));
        }
        ScaleSpec::Hyperlog { t, w, m, a } => hyperlog_params(ui, t, w, m, a),
        ScaleSpec::Logicle { t, w, m, a } => {
            ui.label("Top of scale (T)");
            ui.add(egui::DragValue::new(t).speed(100.0).range(1.0..=1.0e9));
            ui.label("Linear width (W, decades)");
            ui.add(egui::DragValue::new(w).speed(0.01).range(0.0..=2.0));
            ui.label("Decades (M)");
            ui.add(egui::DragValue::new(m).speed(0.05).range(1.0..=8.0));
            ui.label("Extra negative (A)");
            ui.add(egui::DragValue::new(a).speed(0.05).range(0.0..=3.0));
            // Logicle needs 2W <= M
            if 2.0 * *w > *m {
                *w = *m / 2.0;
            }
        }
        _ => {
            ui.label(RichText::new("Linear axes have no parameters.").color(theme::muted()));
        }
    }
}

/// Channel + scale pickers for one axis. Returns true when anything changed.
/// `histogram`, when given, adds a "Histogram" entry above the channels and is set when it is picked.
#[allow(clippy::too_many_arguments)]
pub(super) fn axis_controls(ui: &mut egui::Ui, id: (&str, u64), menu: &ParamMenu, chan: &mut String, scale: &mut ScaleSpec, width: f32, histogram: Option<&mut bool>) -> bool {
    let (channels, labels, ranges) = (&menu.channels, &menu.labels, &menu.ranges);
    let (before_c, before_s) = (chan.clone(), scale.clone());
    let shown = channels.iter().position(|c| c == chan).and_then(|i| labels.get(i)).cloned().unwrap_or_else(|| chan.clone());
    super::theme::combo((id, "chan")).width(width).truncate().selected_text(shown).show_ui(ui, |ui| {
        if let Some(h) = histogram {
            if ui.selectable_label(false, "Histogram").on_hover_text("Show the X channel alone, as a histogram").clicked() {
                *h = true;
            }
            ui.separator();
        }
        channel_list(ui, chan, channels, labels);
        ui.separator();
        if ui.selectable_label(false, "New channel from a formula…").on_hover_text(super::sheet::Work::Formula.about().why).clicked() {
            super::sheet::ask(ui, super::sheet::Work::Formula);
        }
    });
    if *chan != before_c {
        *scale = menu.default_scale(chan);
    }
    let range = channels.iter().position(|c| c == chan).map_or(262_144.0, |i| ranges[i]);
    ui.horizontal(|ui| {
        super::theme::combo((id, "scale")).width(width - 34.0).selected_text(scale_name(scale)).show_ui(ui, |ui| {
            scale_choices(ui, scale, range);
        });
        ui.menu_button("⚙", |ui| {
            ui.set_min_width(190.0);
            scale_params(ui, scale);
        })
        .response
        .on_hover_text("Scale parameters");
    });
    *chan != before_c || *scale != before_s
}

impl App {
    /// One graph: the plot, its axes and its compare strip. `chrome` (a window of its own, which may cover the
    /// Inspector) can also show the plot options over its right edge.
    pub(super) fn graph_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: u64, chrome: bool) {
        let Some(w) = self.session.window(id).cloned() else { return };
        self.graph_shortcuts(ctx, id, &w);
        let w = self.session.window(id).cloned().unwrap_or(w);
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            g.bare = false;
        }
        // egui's panels set their clip to their own rectangle, dropping the clip of the Ui they sit in: inside a
        // scrolled or partly hidden graph tile the plot then painted over the toolbar, the tabs and the side docks.
        // Every panel below starts by putting the outer clip back.
        let outer = ui.clip_rect();

        let strip_open = self.ws.graphs.get(&id).map_or(false, |g| g.strip_open);
        egui::TopBottomPanel::bottom(egui::Id::new(("g_strip", id))).resizable(false).exact_height(236.0).frame(egui::Frame::none().inner_margin(egui::Margin::symmetric(10.0, 6.0))).show_animated_inside(ui, strip_open, |ui| { clip_fill(ui, outer, theme::bg(), egui::vec2(10.0, 6.0)); self.compare_strip(ui, ctx, id, &w) });
        let open = chrome && self.ws.own_options.contains(&id);
        if open {
            // floats over the right edge instead of taking width from the plot, so showing it never reshapes the graph
            let r = ui.available_rect_before_wrap();
            let width = 250.0;
            super::windows::not_a_dialog(ui.ctx(), egui::Id::new(("g_opts", id)));
            egui::Area::new(egui::Id::new(("g_opts", id))).order(egui::Order::Middle).fixed_pos(Pos2::new((r.right() - width - 24.0).max(r.left()), r.top() + 6.0)).show(ui.ctx(), |ui| {
                egui::Frame::none().fill(theme::panel_2()).rounding(8.0).stroke(Stroke::new(1.0_f32, theme::line())).inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
                    ui.set_width(width);
                    egui::ScrollArea::vertical().id_salt(("g_opts_scroll", id)).max_height((r.height() - 36.0).max(160.0)).show(ui, |ui| {
                        theme::section(ui, "Axes");
                        self.axes_editor(ui, id);
                        ui.add_space(6.0);
                        self.graph_options(ui, id, &w)
                    });
                });
            });
        }
        egui::CentralPanel::default().frame(egui::Frame::none().inner_margin(egui::Margin::same(8.0))).show_inside(ui, |ui| { clip_fill(ui, outer, theme::bg(), egui::vec2(8.0, 8.0)); self.graph_canvas(ui, ctx, id) });
    }

    pub(super) fn graph_shortcuts(&mut self, ctx: &egui::Context, id: u64, w: &GraphWindow) {
        if ctx.wants_keyboard_input() || self.ws.tab != Tab::Graph(id) {
            return;
        }
        let (undo, redo, key) = ctx.input_mut(|i| {
            let z = i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z);
            let y = i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y);
            let u = i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z);
            let tool_key = if i.modifiers.command || i.modifiers.alt {
                None
            } else {
                [(egui::Key::P, Tool::Polygon), (egui::Key::R, Tool::Rectangle), (egui::Key::E, Tool::Ellipse), (egui::Key::I, Tool::Interval), (egui::Key::Q, Tool::Quadrant), (egui::Key::B, Tool::Bisector), (egui::Key::N, Tool::Pointer), (egui::Key::W, Tool::Wand), (egui::Key::L, Tool::Lasso)]
                    .into_iter()
                    .find(|(k, _)| i.key_pressed(*k))
                    .map(|(_, t)| t)
            };
            (u, y || z, tool_key)
        });
        if undo {
            self.do_undo(w.sample);
        }
        if redo {
            self.do_redo(w.sample);
        }
        if let Some(t) = key {
            if let Some(win) = self.session.window_mut(id) {
                win.tool = t;
                win.drawing.cancel();
            }
        }
        let alt = ctx.input_mut(|i| {
            let m = egui::Modifiers::ALT;
            (i.consume_key(m, egui::Key::T), i.consume_key(m, egui::Key::ArrowRight), i.consume_key(m, egui::Key::ArrowLeft), i.consume_key(m, egui::Key::ArrowDown), i.consume_key(m, egui::Key::ArrowUp))
        });
        match alt {
            (true, ..) => self.axis_action(id, true, 0),
            (_, true, ..) => self.axis_action(id, true, 1),
            (_, _, true, ..) => self.axis_action(id, true, -1),
            (_, _, _, true, _) => self.axis_action(id, false, 1),
            (.., true) => self.axis_action(id, false, -1),
            _ => {}
        }
        // Ctrl+arrows nudge the selected gate by 0.4% of the visible axis, Ctrl+Shift+arrows by 2% (plain arrows step
        // through the samples). Checked with Shift first: Ctrl alone would also match Ctrl+Shift.
        let nudge = ctx.input_mut(|i| {
            let mut out = None;
            for (mods, frac) in [(egui::Modifiers::CTRL | egui::Modifiers::SHIFT, 0.02), (egui::Modifiers::CTRL, 0.004)] {
                for (key, dir) in [(egui::Key::ArrowLeft, (-1.0, 0.0)), (egui::Key::ArrowRight, (1.0, 0.0)), (egui::Key::ArrowDown, (0.0, -1.0)), (egui::Key::ArrowUp, (0.0, 1.0))] {
                    if out.is_none() && i.consume_key(mods, key) {
                        out = Some((dir, frac));
                    }
                }
            }
            out
        });
        if let Some(((dx, dy), frac)) = nudge {
            self.nudge_gate(id, dx * frac, dy * frac, ctx.input(|i| i.time));
        }
        let (left, right, del) = ctx.input(|i| (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight), i.key_pressed(egui::Key::Delete)));
        if left {
            if let Some(p) = self.step_sample(w.sample, -1) {
                self.hop_sample(id, p);
            }
        }
        if right {
            if let Some(p) = self.step_sample(w.sample, 1) {
                self.hop_sample(id, p);
            }
        }
        let selected_child = self.session.selected.filter(|&(s, n)| s == w.sample && self.session.tree(s).parent(n).ok().flatten() == Some(w.node)).map(|(_, n)| n);
        if del {
            if let Some(n) = selected_child {
                self.gate_delete(w.sample, n);
            } else if let Some((s, n)) = self.session.selected.filter(|&(s, n)| s == w.sample && n != GateTree::ROOT) {
                // the population in the tree; not the one this graph shows, which a stray key must not take away
                if n == w.node {
                    self.status = format!("{} is what this graph shows. Delete it from its menu in the tree.", self.pop_name(s, n));
                } else {
                    self.gate_delete(s, n);
                }
            }
        }
        // Ctrl+C / Ctrl+V reach egui as Copy / Paste events, not as keys. Copy takes the selected gate on this plot, or the
        // plotted population's own gate; paste puts the copied gate (and the gates below it) under the plotted population.
        let (copy, paste) = ctx.input(|i| (i.events.iter().any(|e| matches!(e, egui::Event::Copy)), i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)))));
        if copy {
            let node = selected_child.unwrap_or(w.node);
            if node == GateTree::ROOT {
                let line = self.result_line(w.sample, node);
                ctx.copy_text(line.clone());
                self.status = format!("Copied: {line}. To copy a gate, select one on this plot first.");
            } else {
                self.gate_copy(w.sample, node);
                // the clipboard gets the result as a sentence; winit only sends Ctrl+V on when it holds text at all
                let line = self.result_line(w.sample, node);
                ctx.copy_text(line.clone());
                if self.ws.gate_clip.is_some() {
                    self.status = format!("Copied: {line}. Ctrl+V pastes the gate.");
                }
            }
        }
        if paste && self.ws.gate_clip.is_some() {
            self.gate_paste(w.sample, w.node);
        }
    }

    /// Move the gate selected on this graph by a fraction of the visible axis span (`fx`, `fy`), as one undoable step.
    /// Nudges in quick succession (`now`, in seconds) are one step together.
    pub fn nudge_gate(&mut self, id: u64, fx: f64, fy: f64, now: f64) {
        let Some(w) = self.session.window(id).cloned() else { return };
        let Some(node) = self.session.selected.filter(|&(s, n)| s == w.sample && self.session.tree(s).parent(n).ok().flatten() == Some(w.node)).map(|(_, n)| n) else {
            self.status = "Select a gate on this plot first (click its outline or name), then Ctrl+arrows move it.".into();
            return;
        };
        let Ok(NodeKind::Gate(g)) = self.session.tree(w.sample).kind(node).cloned() else { return };
        if !gate_on_axes(&g, &w) || matches!(g.kind, GateKind::Quadrant(_)) {
            self.status = "That gate is not drawn on these axes (or is a quadrant), so it cannot be nudged here.".into();
            return;
        }
        let Some(r) = self.ws.graphs.get(&id).and_then(|g| g.range) else { return };
        let (dx, dy) = (fx * (r.x1 - r.x0), if g.y_chan.is_some() { fy * (r.y1 - r.y0) } else { 0.0 });
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let Some(mut new) = gate_edit::apply(&g, gate_edit::Handle::Body, (0.0, 0.0), (dx, dy)) else { return };
        // an edge of a range that lies at or past the outermost event is an open end: it stays, so moving the other
        // edge never cuts events off there
        if g.kind == GateKind::Interval {
            if let Some((_, pts)) = self.ws.graphs.get(&id).and_then(|gu| gu.pts.as_ref()) {
                let (lo, hi) = pts.iter().map(|p| p.0).filter(|v| v.is_finite()).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
                for (to, &was) in new.xs.iter_mut().zip(&g.xs) {
                    if was <= lo || was >= hi {
                        *to = was;
                    }
                }
            }
            if !(new.xs[0] < new.xs[1]) {
                return;
            }
        }
        self.nudge_begins((w.sample, node), now);
        let name = self.session.tree(w.sample).name(node).unwrap_or("gate").to_string();
        let done = self.session.edit_gate(w.sample, node, new);
        self.nudge_ends();
        match done {
            Ok(after) => {
                let place = self.where_changed(w.sample, node);
                self.status = format!("Moved '{name}'{} ({after} events). Ctrl+arrows nudge 0.4%, Ctrl+Shift+arrows 2%; Ctrl+Z takes the whole move back.", place.as_ref().map_or(String::new(), |p| format!(" {}", p.0)));
                if let (Some((_, only)), Some(seq)) = (place, self.nudge_since()) {
                    self.offer_other(w.sample, node, seq, only);
                }
            }
            Err(e) => self.status = format!("Could not move the gate: {e}"),
        }
        if let Some(gu) = self.ws.graphs.get_mut(&id) {
            gu.key = 0;
        }
    }

    /// The child gate whose name label (as drawn last frame) is under a screen position.
    pub fn gate_label_at(&self, id: u64, p: Pos2) -> Option<NodeId> {
        self.ws.graphs.get(&id)?.label_rects.iter().rev().find(|(_, r)| r.contains(p)).map(|(k, _)| *k)
    }

    /// The compensation editor goes back (or forward) with the sample when it held the sample's own matrix `was`;
    /// a matrix that is only in the editor stays. With nothing applied any more, the editor keeps what it has.
    fn editor_follows(&mut self, sample: usize, was: Option<crate::sample::CompInfo>) {
        let now = self.session.sample(sample).comp.clone();
        if let (Some(w), Some(n), Some(e)) = (was, now, self.comp.matrix.as_mut()) {
            if e.detectors == w.detectors && e.spill == w.spill && n != w {
                *e = n;
            }
        }
    }

    pub(crate) fn do_undo(&mut self, sample: usize) {
        let was = self.session.samples().get(sample).and_then(|s| s.comp.clone());
        let what = self.undo_name(sample, false).map_or("Undone.".into(), |n| format!("Undone: {n}."));
        self.status = match self.session.undo_linked(sample) {
            // a sample gated again since keeps its later work, so it also keeps this
            Some(r) if !r.kept.is_empty() => format!("{what} {} changed since and {} it.", r.kept.iter().take(4).map(|&s| self.short_sample(s)).collect::<Vec<_>>().join(", ") + if r.kept.len() > 4 { " and others" } else { "" }, if r.kept.len() == 1 { "keeps" } else { "keep" }),
            Some(_) => what,
            None => "Nothing to undo.".into(),
        };
        if was.is_some() {
            self.editor_follows(sample, was);
        }
    }

    pub(crate) fn do_redo(&mut self, sample: usize) {
        let was = self.session.samples().get(sample).and_then(|s| s.comp.clone());
        let name = self.undo_name(sample, true);
        let what = name.as_ref().map_or("Redone.".into(), |n| format!("Redone: {n}."));
        let seen = self.session.undo_seq();
        self.status = if self.session.redo_linked(sample).is_some() {
            self.keep_step_names(seen, name);
            what
        } else {
            "Nothing to redo.".into()
        };
        if was.is_some() {
            self.editor_follows(sample, was);
        }
    }

    /// Transpose (`dir == 0`) or step an axis to its next/previous channel, then refit the view.
    pub fn axis_action(&mut self, id: u64, x_axis: bool, dir: i32) {
        let r = if dir == 0 { self.session.transpose_axes(id).map(|_| "Axes swapped".to_string()) } else { self.session.step_axis(id, x_axis, dir).map(|n| format!("{} axis: {n}", if x_axis { "X" } else { "Y" })) };
        match r {
            Ok(m) => {
                self.status = m;
                if let Some(g) = self.ws.graphs.get_mut(&id) {
                    g.refit = true;
                }
            }
            Err(e) => self.fail(e),
        }
    }

    /// Put this window on unmixed markers: the first two, then each press steps to the next pair.
    pub(super) fn unmixed_axes(&mut self, id: u64) {
        let Some(w) = self.session.window(id).cloned() else { return };
        let chans: Vec<String> = self.session.sample(w.sample).channels.iter().filter(|c| c.starts_with(crate::sample::UNMIX_PREFIX) && !c.ends_with("Residual") && !c.ends_with("-AF")).cloned().collect();
        if chans.len() < 2 {
            self.status = "This sample has fewer than two unmixed markers.".into();
            return;
        }
        let at = chans.iter().position(|c| *c == w.x_chan).map_or(0, |i| (i + 1) % chans.len());
        let (cx, cy) = (chans[at].clone(), chans[(at + 1) % chans.len()].clone());
        let (xs, ys) = (self.session.default_scale_of(w.sample, &cx), self.session.default_scale_of(w.sample, &cy));
        if let Some(win) = self.session.window_mut(id) {
            win.x_scale = xs;
            win.y_scale = ys;
            win.x_chan = cx.clone();
            win.y_chan = cy.clone();
            win.kind = PlotKind::Pseudocolor;
            win.drawing.cancel();
        }
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            g.refit = true;
        }
        self.status = format!("Showing {cx} against {cy}.");
    }

    pub(super) fn hop_sample(&mut self, id: u64, sample: usize) {
        if self.ws.shared.across.is_some() {
            self.across_go(sample);
            return;
        }
        match self.session.retarget_window(id, sample) {
            Ok(()) => {
                if let Some(g) = self.ws.graphs.get_mut(&id) {
                    g.refit = true;
                }
                self.ws.tree_sample = sample;
            }
            Err(e) => self.fail(e),
        }
    }

    /// The options of a graph that has them beside itself (the Inspector shows the same parts under its own head).
    pub(super) fn graph_options(&mut self, ui: &mut egui::Ui, id: u64, w: &GraphWindow) {
        ui.label(RichText::new("Plot options").strong().size(15.0));
        ui.add_space(4.0);
        egui::CollapsingHeader::new("Population").default_open(true).show(ui, |ui| {
            let (total, c) = (self.session.sample(w.sample).n_events.max(1), self.session.count(w.sample, w.node));
            let parent = self.session.tree(w.sample).parent(w.node).ok().flatten().map(|p| self.session.count(w.sample, p)).unwrap_or(total).max(1);
            egui::Grid::new(("g_pop", id)).num_columns(2).spacing([14.0, 3.0]).show(ui, |ui| {
                for (k, v) in [("Events", format!("{c}")), ("% of parent", format!("{:.2}", 100.0 * c as f64 / parent as f64)), ("% of sample", format!("{:.2}", 100.0 * c as f64 / total as f64))] {
                    ui.label(RichText::new(k).color(theme::muted()).size(12.0));
                    ui.label(RichText::new(v).monospace().size(12.0));
                    ui.end_row();
                }
            });
            self.axis_numbers(ui, id, w);
        });
        egui::CollapsingHeader::new("View").default_open(true).show(ui, |ui| self.axis_ranges(ui, id, w));
        self.graph_sections(ui, id, w);
    }

    /// Median, mean, CV and the share above the FMO line, a column per axis.
    pub(super) fn axis_numbers(&mut self, ui: &mut egui::Ui, id: u64, w: &GraphWindow) {
        let s = self.session.sample(w.sample);
        let (xi, yi) = (s.channel_index(&w.x_chan), s.channel_index(&w.y_chan));
        let version = self.session.version(w.sample);
        let key = hash_of((version, w.node, &w.x_chan, &w.y_chan, self.session.fmo(&w.x_chan).map(|f| f.level.to_bits()), self.session.fmo(&w.y_chan).map(|f| f.level.to_bits())));
        let cached = self.ws.graphs.get(&id).and_then(|g| g.summary.as_ref()).filter(|(k, _)| *k == key).map(|(_, v)| v.clone());
        let rows = match cached {
            Some(r) => r,
            None => {
                let mut rows = Vec::new();
                for (chan, idx) in [(&w.x_chan, xi), (&w.y_chan, yi)] {
                    if idx.is_some() && !(chan == &w.y_chan && w.kind == PlotKind::Histogram) {
                        if let Ok(vals) = self.session.population_values(w.sample, w.node, chan) {
                            let vals = stats::finite(&vals);
                            if !vals.is_empty() {
                                rows.push((format!("{chan} median"), format!("{:.1}", stats::median(&vals))));
                                rows.push((format!("{chan} mean"), format!("{:.1}", stats::mean(&vals))));
                                rows.push((format!("{chan} CV %"), if stats::mean(&vals) == 0.0 { "-".to_string() } else { format!("{:.1}", stats::cv(&vals)) }));
                                if let Some(frac) = self.session.fraction_above_fmo(w.sample, w.node, chan) {
                                    rows.push((format!("{chan} ≥ FMO"), format!("{:.2} %", 100.0 * frac)));
                                }
                            }
                        }
                    }
                }
                if let Some(g) = self.ws.graphs.get_mut(&id) {
                    g.summary = Some((key, rows.clone()));
                }
                rows
            }
        };
        if rows.is_empty() {
            return;
        }
        let chans: Vec<String> = [&w.x_chan, &w.y_chan].into_iter().take(if w.kind == PlotKind::Histogram || w.x_chan == w.y_chan { 1 } else { 2 }).cloned().collect();
        egui::Grid::new(("g_axis", id)).num_columns(1 + chans.len()).striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
            ui.label("");
            for c in &chans {
                let full = self.session.channel_label(c);
                let short = theme::elide_middle(ui, &full, &egui::FontId::proportional(12.0), 96.0);
                ui.label(RichText::new(short).color(theme::muted()).size(12.0)).on_hover_text(full);
            }
            ui.end_row();
            for what in ["median", "mean", "CV %", "≥ FMO"] {
                let cells: Vec<Option<&String>> = chans.iter().map(|c| rows.iter().find(|r| r.0 == format!("{c} {what}")).map(|r| &r.1)).collect();
                if cells.iter().all(|c| c.is_none()) {
                    continue;
                }
                ui.label(RichText::new(match what { "median" => "Median", "mean" => "Mean", w => w }).color(theme::muted()).size(12.0));
                for v in cells {
                    ui.label(RichText::new(v.map_or("—", |v| v.as_str())).monospace().size(12.0));
                }
                ui.end_row();
            }
        });
    }

    /// The part of the axes shown, in the data's own numbers.
    pub(super) fn axis_ranges(&mut self, ui: &mut egui::Ui, id: u64, w: &GraphWindow) {
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            if let Some(r) = g.range.as_mut() {
                for (label, scale, lo, hi) in [("X", &w.x_scale, &mut r.x0, &mut r.x1), ("Y", &w.y_scale, &mut r.y0, &mut r.y1)] {
                    if label == "Y" && w.kind == PlotKind::Histogram {
                        continue;
                    }
                    if let Ok(t) = scale.build() {
                        let (mut a, mut b) = (t.inverse(*lo), t.inverse(*hi));
                        ui.label(RichText::new(format!("{label} range (data units)")).size(12.0).color(theme::muted()));
                        let speed = ((b - a).abs() / 200.0).max(1e-9);
                        ui.horizontal(|ui| {
                            let ra = ui.add(egui::DragValue::new(&mut a).speed(speed));
                            ui.label("to");
                            let rb = ui.add(egui::DragValue::new(&mut b).speed(speed));
                            if ra.changed() || rb.changed() {
                                let (na, nb) = (t.forward(a), t.forward(b));
                                if na.is_finite() && nb.is_finite() && nb > na {
                                    *lo = na;
                                    *hi = nb;
                                }
                            }
                        });
                    }
                }
            }
        }
        if ui.button("Fit to population").clicked() {
            if let Some(g) = self.ws.graphs.get_mut(&id) {
                g.refit = true;
            }
        }
    }

    /// The foldable parts: each says in its title what it is set to, so a folded one can be read without opening it.
    pub(super) fn graph_sections(&mut self, ui: &mut egui::Ui, id: u64, w: &GraphWindow) {
        let title = |what: &str, state: String| if state.is_empty() { what.to_string() } else { format!("{what} · {state}") };
        let g = self.ws.graphs.get(&id);
        let backgate = g.and_then(|g| g.backgate.as_ref()).and_then(|p| p.last().cloned()).unwrap_or_default();
        let intercept = if g.is_some_and(|g| g.intercept.is_some()) { "shown".to_string() } else { String::new() };
        let gates = g.map_or(String::new(), |g| [(g.style.labels, "names"), (g.style.freqs, "frequencies"), (g.style.medians, "medians"), (g.style.fill, "tint")].iter().filter(|x| x.0).map(|x| x.1).collect::<Vec<_>>().join(", "));
        let fmo = match self.session.fmo_all().len() {
            0 => String::new(),
            n => format!("{n} set"),
        };
        let comp = self.session.sample(w.sample).comp.as_ref().map_or("none".to_string(), |c| c.source.clone());
        {
            egui::CollapsingHeader::new(title("Plot style", w.kind.label().to_string())).id_salt("opt_style").default_open(true).show(ui, |ui| {
                if let Some(g) = self.ws.graphs.get_mut(&id) {
                    super::plot_style_ui::plot_style_controls(ui, w.kind, &mut g.plot, "gw_style");
                }
            });
            egui::CollapsingHeader::new(title("Gates", gates)).id_salt("opt_gates").default_open(false).show(ui, |ui| {
                if let Some(g) = self.ws.graphs.get_mut(&id) {
                    ui.horizontal(|ui| {
                        ui.label("Colour");
                        ui.color_edit_button_srgba(&mut g.style.color);
                    });
                    ui.add(egui::Slider::new(&mut g.style.width, 0.8..=4.0).text("Width"));
                    ui.checkbox(&mut g.style.labels, "Show gate names");
                    ui.checkbox(&mut g.style.snap, "Snap edges to density valleys while drawing").on_hover_text("A vertical or horizontal edge (or a vertex) drawn within a few pixels of a valley between two populations lands on it. The valleys show as faint magenta lines.");
                    ui.checkbox(&mut g.style.confidence, "Show how cleanly each gate cuts").on_hover_text("A dot by each gate's name: green = the outline runs through sparse space, yellow = it grazes a population, red = it cuts through a dense one (small moves change the count a lot).");
                    ui.checkbox(&mut g.style.freqs, "Show gate frequencies");
                    ui.checkbox(&mut g.style.medians, "Show gate medians");
                    ui.checkbox(&mut g.style.fill, "Tint inside");
                }
            });
            egui::CollapsingHeader::new(title("Backgate", backgate)).id_salt("opt_backgate").default_open(false).show(ui, |ui| {
                theme::caption(ui, "Draw a population gated further down on this plot, to check where its cells sit here.");
                let tree = self.session.tree(w.sample).clone();
                let base = tree.path(w.node).unwrap_or_default();
                let below: Vec<Vec<String>> = tree.self_and_descendants(w.node).unwrap_or_default().into_iter().filter(|&k| k != w.node).filter_map(|k| tree.path(k).ok()).collect();
                if let Some(g) = self.ws.graphs.get_mut(&id) {
                    if below.is_empty() {
                        ui.label(RichText::new("No population below this one.").size(11.0).color(theme::muted()));
                    } else {
                        let shown = g.backgate.as_ref().map_or("none".to_string(), |p| p[base.len().min(p.len())..].join(" ▸ "));
                        super::theme::combo(("backgate", id)).width(180.0).selected_text(shown).show_ui(ui, |ui| {
                            ui.selectable_value(&mut g.backgate, None, "none");
                            for p in &below {
                                ui.selectable_value(&mut g.backgate, Some(p.clone()), p[base.len()..].join(" ▸ "));
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Colour");
                            ui.color_edit_button_srgb(&mut g.backgate_colour);
                        });
                        if g.backgate.is_some() {
                            if w.kind == PlotKind::Histogram {
                                ui.label(RichText::new("Backgating is drawn on two-parameter plots.").size(11.0).color(theme::warn()));
                            } else if g.backgate.as_ref().is_some_and(|p| tree.find(&p.iter().map(String::as_str).collect::<Vec<_>>()).is_none()) {
                                ui.label(RichText::new("This sample has no such population.").size(11.0).color(theme::warn()));
                            } else {
                                theme::caption(ui, format!("{} of its events inside the view", g.bg_shown));
                            }
                        }
                    }
                }
            });
            egui::CollapsingHeader::new(title("FMO reference", fmo)).id_salt("opt_fmo").default_open(false).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Percentile");
                    ui.add(egui::DragValue::new(&mut self.ws.fmo_pct).range(50.0..=100.0).speed(0.1));
                });
                ui.horizontal(|ui| {
                    if ui.button("Set from this population").clicked() {
                        let pct = self.ws.fmo_pct;
                        self.status = match self.session.set_fmo_from_window(id, pct) {
                            Ok(done) => format!("FMO set at the {pct:.0}th percentile: {}.", done.iter().map(|(c, l)| format!("{c} = {l:.0}")).collect::<Vec<_>>().join(", ")),
                            Err(e) => format!("Could not set the FMO: {e}"),
                        };
                        if let Some(g) = self.ws.graphs.get_mut(&id) {
                            g.summary = None;
                        }
                    }
                    if ui.button("Clear all").clicked() {
                        let keys: Vec<String> = self.session.fmo_all().keys().cloned().collect();
                        keys.iter().for_each(|k| self.session.clear_fmo(k));
                        if let Some(g) = self.ws.graphs.get_mut(&id) {
                            g.summary = None;
                        }
                    }
                });
                if let Some(g) = self.ws.graphs.get_mut(&id) {
                    ui.checkbox(&mut g.style.fmo, "Show FMO lines");
                }
                let levels: Vec<(String, String)> = self.session.fmo_all().iter().map(|(c, f)| (c.clone(), format!("{:.0}   (P{:.0} of {} events, {})", f.level, f.percentile, f.n, f.source))).collect();
                if levels.is_empty() {
                    theme::caption(ui, "No FMO set. Open the FMO control, then press Set FMO.");
                }
                for (c, t) in levels {
                    ui.label(RichText::new(format!("{c}: {t}")).size(11.5));
                }
                theme::caption(ui, "A visual guide for placing positive gates. Drag a dashed line to adjust it. It does not gate anything by itself.");
            });
            egui::CollapsingHeader::new(title("Intercept lines", intercept)).id_salt("opt_intercept").default_open(false).show(ui, |ui| {
                let range = self.ws.graphs.get(&id).and_then(|g| g.range);
                let mut on = self.ws.graphs.get(&id).map_or(false, |g| g.intercept.is_some());
                if ui.checkbox(&mut on, "Show a crosshair with the % of events on each side").changed() {
                    let centre = range.and_then(|r| {
                        let (tx, ty) = (w.x_scale.build().ok()?, w.y_scale.build().ok()?);
                        Some((tx.inverse((r.x0 + r.x1) / 2.0), ty.inverse((r.y0 + r.y1) / 2.0)))
                    });
                    if let Some(g) = self.ws.graphs.get_mut(&id) {
                        g.intercept = if on { centre.or(Some((0.0, 0.0))) } else { None };
                    }
                }
                if let Some(g) = self.ws.graphs.get_mut(&id) {
                    if let Some((x, y)) = g.intercept.as_mut() {
                        ui.horizontal(|ui| {
                            ui.label("X");
                            let sp = (x.abs() * 0.01).max(1.0);
                                ui.add(egui::DragValue::new(x).speed(sp));
                            if w.kind != PlotKind::Histogram {
                                ui.label("Y");
                                let sp = (y.abs() * 0.01).max(1.0);
                                ui.add(egui::DragValue::new(y).speed(sp));
                            }
                        });
                    }
                }
                theme::caption(ui, "Drag a line, or type a value (channel units). A guide only: it gates nothing.");
            });
            egui::CollapsingHeader::new(title("Compensation", comp)).id_salt("opt_comp").default_open(false).show(ui, |ui| {
                let s = self.session.sample(w.sample);
                match &s.comp {
                    Some(c) => {
                        ui.label(format!("Applied: {} ({} detectors)", c.source, c.detectors.len()));
                        theme::caption(ui, "Pick a Comp-… channel on an axis to use the compensated values.");
                    }
                    None => {
                        ui.label("No compensation applied.");
                        if ui.button("Open Compensation").clicked() {
                            self.module = super::Module::Compensation;
                        }
                    }
                }
            });
        }
    }

    pub(super) fn graph_canvas(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: u64) {
        let Some(w) = self.session.window(id).cloned() else { return };
        let hist = w.kind == PlotKind::Histogram;
        if !hist {
            if let Some(g) = self.ws.graphs.get_mut(&id) {
                g.last_2d = Some(w.kind);
            }
        }
        let w = self.session.window(id).cloned().unwrap_or(w);
        self.ws.graphs.entry(id).or_default();

        // ---- range
        let refit = {
            let g = &self.ws.graphs[&id];
            g.refit || g.range.is_none()
        };
        if refit {
            let r = self.fit_range(id, &w);
            let g = self.ws.graphs.get_mut(&id).unwrap();
            g.range = r;
            g.refit = false;
        }
        let Some(range) = self.ws.graphs[&id].range.filter(|r| r.is_valid()) else {
            ui.centered_and_justified(|ui| ui.label(RichText::new("This population has no events on these axes.").color(theme::muted())));
            return;
        };

        // ---- plot rectangle
        let avail = ui.available_rect_before_wrap();
        // The plot's size follows the window height only (square), never the width left over by side panels, so
        // opening or closing the options, populations or any other pane never stretches or shrinks the graph.
        let bare = self.ws.graphs[&id].bare;
        // a picture taken of the graph has to name its axes itself
        let named = !bare || self.capture.as_ref().is_some_and(|c| self.ws.graphs[&id].canvas_rect == Some(c.rect));
        let (left, below) = if bare { (46.0, if named { 34.0 } else { 21.0 }) } else { (52.0, 34.0) };
        let full = Rect::from_min_max(Pos2::new(avail.left() + left, avail.top() + 8.0), Pos2::new(avail.right() - 12.0, avail.bottom() - below));
        let side = full.height().min(full.width());
        let plot = Rect::from_min_size(full.min, egui::vec2(side, side));
        if plot.width() < 80.0 || plot.height() < 80.0 {
            return;
        }
        let resp = ui.allocate_rect(avail, Sense::click_and_drag());
        let painter = ui.painter_at(avail);
        let mut map = Mapper { rect: plot, range };
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            g.plot_rect = Some(plot);
            g.canvas_rect = Some(avail);
        }
        painter.rect_filled(plot, 0.0, Color32::WHITE);
        self.paint_population(ctx, id, &w, &map, &painter);
        let curve = self.ws.graphs.get(&id).and_then(|g| g.curve.clone());
        let st = self.ws.graphs.get(&id).map(|g| g.plot.clone()).unwrap_or_default();
        let titles = draw_axes(&painter, &map, &w, hist, curve.as_ref(), &st, &if named { self.session.channel_label(&w.x_chan) } else { String::new() }, &if named { self.session.channel_label(&w.y_chan) } else { String::new() });
        let style = self.ws.graphs[&id].style.clone();
        if style.snap || style.confidence {
            self.ensure_quality(id, &map);
        }
        if style.snap {
            if let Some((_, vx, vy, _)) = self.ws.graphs.get(&id).and_then(|g| g.quality.as_ref()) {
                let guide = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0xFF, 0x2E, 0xC4, 150));
                for &x in vx {
                    let sx = map.to_screen((x, map.range.y0)).x;
                    painter.extend(egui::Shape::dashed_line(&[Pos2::new(sx, plot.top()), Pos2::new(sx, plot.bottom())], guide, 3.0, 5.0));
                }
                if !hist {
                    for &y in vy {
                        let sy = map.to_screen((map.range.x0, y)).y;
                        painter.extend(egui::Shape::dashed_line(&[Pos2::new(plot.left(), sy), Pos2::new(plot.right(), sy)], guide, 3.0, 5.0));
                    }
                }
            }
        }
        self.gate_edit_input(ctx, id, &w, &resp, &map, hist);
        self.draw_moving(ctx, id, &w);
        self.draw_child_gates(&painter, &map, &w, &style, id, &std::iter::once(titles.0).chain(titles.1).collect::<Vec<_>>());
        if let Some(room) = Self::beside_plot(plot, avail).filter(|_| !bare) {
            if self.gate_lines(ui, id, &w, room) || self.channel_sheet(ui, id, &w, room) {
                // a picture of the graph is the graph, without the lines beside it
                let own = if room.top() > plot.bottom() { Rect::from_min_max(avail.min, Pos2::new(avail.right(), room.top() - 4.0)) } else { Rect::from_min_max(avail.min, Pos2::new(room.left() - 10.0, avail.bottom())) };
                if let Some(g) = self.ws.graphs.get_mut(&id) {
                    g.canvas_rect = Some(own);
                }
            }
        }
        if style.fmo {
            self.draw_fmo(&painter, &map, &w, true);
        }
        self.draw_intercept(&painter, &map, &w, id);
        draw_in_progress(&painter, &map, &w.drawing, w.tool);
        // the live count: how many of the shown events the gate would hold if it were finished now
        if let Some((n, pct, approx)) = self.live_count(id, &w) {
            if let Some(h) = w.drawing.hover() {
                let at = map.to_screen(h) + egui::vec2(14.0, -14.0);
                let text = format!("{}{} events · {:.1}%", if approx { "≈" } else { "" }, n, pct);
                let r = painter.text(at, Align2::LEFT_BOTTOM, &text, FontId::proportional(12.0), Color32::TRANSPARENT);
                painter.rect_filled(r.expand(3.0), 3.0, Color32::from_rgba_unmultiplied(255, 255, 255, 230));
                painter.text(at, Align2::LEFT_BOTTOM, text, FontId::proportional(12.0), Color32::from_rgb(10, 90, 200));
            }
        }

        // ---- zoom & pan
        let hovered_in_plot = resp.hover_pos().filter(|p| plot.contains(*p));
        // imaging (plan I2): the picked event ringed in orange, and the nearest event's image under the pointer
        self.image_overlays(ctx, &painter, &map, &w, id, hovered_in_plot);
        if let Some(p) = hovered_in_plot {
            let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.5 {
                let f = (1.0 - scroll as f64 * 0.0015).clamp(0.5, 1.6);
                let c = map.to_data(p);
                let r = &mut self.ws.graphs.get_mut(&id).unwrap().range;
                if let Some(r) = r.as_mut() {
                    r.x0 = c.0 + (r.x0 - c.0) * f;
                    r.x1 = c.0 + (r.x1 - c.0) * f;
                    if !hist {
                        r.y0 = c.1 + (r.y0 - c.1) * f;
                        r.y1 = c.1 + (r.y1 - c.1) * f;
                    }
                    map.range = *r;
                }
            }
        }
        if w.tool == Tool::Pointer && resp.dragged() && self.ws.graphs[&id].edit.is_none() && self.ws.graphs[&id].fmo_drag.is_none() && self.ws.graphs[&id].intercept_drag.is_none() && self.ws.graphs[&id].label_drag.is_none() && self.ws.graphs[&id].quad_drag.is_none() {
            let d = resp.drag_delta();
            let (dx, dy) = ((d.x / plot.width()) as f64 * (range.x1 - range.x0), (d.y / plot.height()) as f64 * (range.y1 - range.y0));
            if let Some(r) = self.ws.graphs.get_mut(&id).unwrap().range.as_mut() {
                r.x0 -= dx;
                r.x1 -= dx;
                if !hist {
                    r.y0 += dy;
                    r.y1 += dy;
                }
            }
        }

        // ---- hover read-out
        if let Some(pos) = hovered_in_plot {
            let d = map.to_data(pos);
            let snapped = self.snapper(id, &map, hist)(d);
            if let Some(win) = self.session.window_mut(id) {
                win.drawing.move_to(snapped);
            }
            let tx = w.x_scale.build().map(|t| t.inverse(d.0)).unwrap_or(f64::NAN);
            let ty = w.y_scale.build().map(|t| t.inverse(d.1)).unwrap_or(f64::NAN);
            let text = if hist { format!("{}: {:.0}", w.x_chan, tx) } else { format!("{}: {:.0}    {}: {:.0}", w.x_chan, tx, w.y_chan, ty) };
            // the axes carry the names already: only the numbers when the names would run into the axis title at the left
            let wide = painter.layout_no_wrap(text.clone(), FontId::proportional(11.0), Color32::PLACEHOLDER).size().x;
            let text = if hist || wide < plot.width() * 0.45 { text } else { format!("{tx:.0}, {ty:.0}") };
            painter.text(Pos2::new(plot.right() - 6.0, plot.top() + 4.0), Align2::RIGHT_TOP, text, FontId::proportional(11.0), Color32::from_gray(70));
            if w.tool == Tool::Quadrant {
                let s = Stroke::new(1.2_f32, theme::accent());
                painter.line_segment([Pos2::new(pos.x, plot.top()), Pos2::new(pos.x, plot.bottom())], s);
                painter.line_segment([Pos2::new(plot.left(), pos.y), Pos2::new(plot.right(), pos.y)], s);
            }
            if w.tool == Tool::Bisector {
                painter.line_segment([Pos2::new(pos.x, plot.top()), Pos2::new(pos.x, plot.bottom())], Stroke::new(1.2_f32, theme::accent()));
            }
        }

        // ---- right-click: the gate under the pointer, or the plot itself
        if resp.secondary_clicked() {
            let at = resp.interact_pointer_pos().filter(|p| plot.contains(*p)).map(|p| map.to_data(p));
            // a gate's name sits outside its outline: a click on the name means that gate too
            let on_label = resp.interact_pointer_pos().and_then(|p| self.gate_label_at(id, p));
            let hit = on_label.or_else(|| at.and_then(|a| self.gate_under(&w, a)));
            if let Some(k) = hit {
                self.session.selected = Some((w.sample, k));
            }
            if let Some(g) = self.ws.graphs.get_mut(&id) {
                g.menu = Some((at.unwrap_or((0.0, 0.0)), hit));
            }
        }
        resp.context_menu(|ui| self.plot_menu(ui, id));
        // A gate's name behaves like its body: click selects, double-click OPENS the population. It must not rename:
        // the name sits a few pixels from the outline, so whether a double-click opened or renamed would depend on
        // where exactly it landed. Renaming is on the right-click menu.
        if w.tool == Tool::Pointer && (resp.clicked() || resp.double_clicked()) {
            if let Some(k) = resp.interact_pointer_pos().and_then(|p| self.gate_label_at(id, p)) {
                self.session.selected = Some((w.sample, k));
                if resp.double_clicked() {
                    if let Err(e) = self.open_tab(w.sample, k) {
                        self.fail(e);
                    }
                }
            }
        }

        // ---- gate drawing (positions snap to density valleys when that is switched on)
        let snapper = self.snapper(id, &map, hist);
        let pointer = resp.interact_pointer_pos().filter(|p| plot.contains(*p)).map(|p| snapper(map.to_data(p)));
        let mut finished: Option<Shape> = None;
        let mut quadrant_at: Option<(f64, f64)> = None;
        let mut bisect_at: Option<f64> = None;
        let mut wand_at: Option<(f64, f64)> = None;
        let mut clicked_gate: Option<(Option<NodeId>, bool)> = None;
        if let Some(win) = self.session.window_mut(id) {
            match win.tool {
                Tool::Pointer => {
                    if resp.clicked() || resp.double_clicked() {
                        if let Some(p) = pointer {
                            clicked_gate = Some((None, resp.double_clicked()));
                            let _ = p;
                        }
                    }
                }
                Tool::Quadrant => {
                    if resp.clicked() {
                        quadrant_at = pointer;
                    }
                }
                Tool::Bisector => {
                    if resp.clicked() {
                        bisect_at = pointer.map(|p| p.0);
                    }
                }
                Tool::Wand => {
                    if resp.clicked() {
                        wand_at = pointer;
                    }
                }
                Tool::Polygon => {
                    if resp.clicked() {
                        // egui calls any two quick clicks a double click regardless of distance, which would close the
                        // polygon while vertices are still being placed; require the same spot as well
                        let (now, at) = (ctx.input(|i| i.time), resp.interact_pointer_pos());
                        let last = self.ws.graphs.get(&id).and_then(|g| g.last_click);
                        let closing = matches!((last, at), (Some((t, q)), Some(p)) if now - t < 0.4 && q.distance(p) < 6.0);
                        if closing {
                            finished = win.drawing.finish_polygon();
                        } else if let Some(p) = pointer {
                            win.drawing.press(Tool::Polygon, p);
                        }
                        if let Some(g) = self.ws.graphs.get_mut(&id) {
                            g.last_click = at.map(|p| (now, p));
                        }
                    }
                }
                tool => {
                    if resp.drag_started() {
                        // egui reports the start only after the pointer has moved past a small threshold; the gate must
                        // begin where the button went DOWN
                        let origin = ctx.input(|i| i.pointer.press_origin()).filter(|p| plot.contains(*p)).map(|p| snapper(map.to_data(p)));
                        if let Some(p) = origin.or(pointer) {
                            win.drawing.press(tool, p);
                        }
                    }
                    if resp.drag_stopped() {
                        if let Some(p) = resp.interact_pointer_pos().map(|p| snapper(map.to_data(Pos2::new(p.x.clamp(plot.left(), plot.right()), p.y.clamp(plot.top(), plot.bottom()))))) {
                            finished = win.drawing.release(tool, p);
                        }
                    }
                }
            }
        }
        if let Some((_, dbl)) = clicked_gate {
            // a click on a gate's name was handled above (it means that gate, though it lies outside the outline)
            if let Some(pos) = resp.interact_pointer_pos().filter(|p| self.gate_label_at(id, *p).is_none()) {
                let at = map.to_data(pos);
                // a double-click on the edge of a range sends it to the nearest dip; anywhere else it opens the gate
                if !(dbl && self.settle_edge_at(&w, at.0, 6.0 / plot.width() as f64 * (map.range.x1 - map.range.x0))) {
                    self.pick_gate(&w, at, dbl);
                }
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if let Some(win) = self.session.window_mut(id) {
                win.drawing.cancel();
            }
        }
        if w.tool == Tool::Polygon && ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
            if let Some(win) = self.session.window_mut(id) {
                finished = win.drawing.finish_polygon();
            }
        }
        if let Some(at) = wand_at {
            match self.wand_shape(&w, at, hist) {
                Ok(shape) => finished = Some(shape),
                Err(e) => self.status = format!("The wand found no region there: {e}"),
            }
        }
        if let Some(cx) = bisect_at {
            self.status = match self.session.add_bisector(w.sample, w.node, &w.x_chan, &w.x_scale, cx) {
                Ok(ids) => {
                    if let Some(win) = self.session.window_mut(id) {
                        win.tool = Tool::Pointer;
                    }
                    let c: Vec<usize> = ids.iter().map(|&n| self.session.count(w.sample, n)).collect();
                    format!("Split {} into {} - ({}) and + ({}). Ctrl+Z to undo.", w.x_chan, self.session.gate_word(&w.x_chan), c[0], c[1])
                }
                Err(e) => format!("Could not add the bisector: {e}"),
            };
            if let Some(g) = self.ws.graphs.get_mut(&id) {
                g.key = 0;
            }
        }
        if let Some((cx, cy)) = quadrant_at {
            self.status = match self.session.commit_quadrants(id, cx, cy) {
                Ok(ids) => {
                    if let Some(win) = self.session.window_mut(id) {
                        win.tool = Tool::Pointer;
                    }
                    format!("Added {} quadrant populations. Double-click one to open it; Ctrl+Z to undo.", ids.len())
                }
                Err(e) => format!("Could not add the quadrant: {e}"),
            };
            if let Some(g) = self.ws.graphs.get_mut(&id) {
                g.key = 0;
            }
        }
        if let Some(shape) = finished {
            // a name from the axes and the side the gate sits on (Singlets, Live, CD4+ CD8-), else Population n
            let name = self.session.suggest_name(id, &shape).unwrap_or_else(|| self.session.next_name(w.sample, w.node));
            match self.session.commit_shape(id, &shape, &name) {
                Ok(nid) => {
                    let c = self.session.count(w.sample, nid);
                    self.session.selected = Some((w.sample, nid));
                    self.status = format!("Added '{name}' — {c} events. Double-click the gate to open it; Ctrl+Z to undo.");
                    // the natural next move is to double-click the new gate, so go back to the pointer
                    if let Some(win) = self.session.window_mut(id) {
                        win.tool = Tool::Pointer;
                    }
                    if let Some(g) = self.ws.graphs.get_mut(&id) {
                        g.key = 0;
                    }
                }
                Err(e) => self.status = format!("Could not add the gate: {e}"),
            }
        }
        // ---- what is being looked at, over everything else
        let seen = super::explore::Seen { id, map, clip: ui.clip_rect(), layer: ui.layer_id(), window: self.own.here };
        self.ws.explore.seen.push(seen);
        if let Some(rows) = self.ws.explore.near.as_ref().filter(|n| n.sample == w.sample).map(|n| n.rows.clone()) {
            let marks = if hist { self.session.points_of_rows(w.sample, w.node, &rows, (&w.x_chan, &w.x_scale), (&w.y_chan, &w.y_scale)).unwrap_or_default() } else { Vec::new() };
            self.draw_near(&painter, &seen, &w, &marks);
        }
        self.draw_cell(&painter, &seen, &w);
        if w.tool == Tool::Pointer && !bare {
            self.axis_name(ui, id, true, titles.0);
            if let Some(r) = titles.1 {
                self.axis_name(ui, id, false, r);
            }
        }
        // the in-progress hint under the cursor
        if self.session.window(id).map_or(false, |w| w.drawing.is_active()) {
            ctx.request_repaint();
        }
    }

    /// The graph window's Export menu: this plot as PDF / SVG (vector), or as the pixels shown (PNG / clipboard).
    pub(super) fn export_menu(&mut self, ui: &mut egui::Ui, id: u64, w: &GraphWindow) {
        let stem = format!("{}_{}_{}", w.x_chan, w.y_chan, self.session.sample(w.sample).name.trim_end_matches(".fcs")).replace(['/', '\\', ':', ' '], "_");
        if ui.button("Plot as PDF…").on_hover_text("Vector graphics with live text; the current view, gates and FMO lines").clicked() {
            ui.close_menu();
            if let Some(p) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name(format!("{stem}.pdf")).save_file() {
                let set = super::plot_export::Settings { format: super::plot_export::Format::Pdf, ..self.quick_export_settings(id) };
                self.status = match self.export_bytes(id, &set, &stem).and_then(|b| std::fs::write(&p, b).map_err(|e| e.to_string())) {
                    Ok(()) => format!("Saved the plot to {}.", p.display()),
                    Err(e) => format!("Could not export the plot: {e}"),
                };
            }
        }
        if ui.button("Plot as SVG…").on_hover_text("Vector graphics for Illustrator / Inkscape / PowerPoint").clicked() {
            ui.close_menu();
            if let Some(p) = rfd::FileDialog::new().add_filter("SVG", &["svg"]).set_file_name(format!("{stem}.svg")).save_file() {
                let set = super::plot_export::Settings { format: super::plot_export::Format::Svg, ..self.quick_export_settings(id) };
                self.status = match self.export_bytes(id, &set, &stem).and_then(|b| std::fs::write(&p, b).map_err(|e| e.to_string())) {
                    Ok(()) => format!("Saved the plot to {}.", p.display()),
                    Err(e) => format!("Could not export the plot: {e}"),
                };
            }
        }
        if ui.button("Plot as PNG…").on_hover_text("Saved at your export size and resolution").clicked() {
            ui.close_menu();
            self.quick_save_plot(id, super::plot_export::Format::Png);
        }
        ui.separator();
        if ui.button("Export editor…").on_hover_text("Choose the size, resolution, format and what appears on the plot, with a preview").clicked() {
            ui.close_menu();
            self.open_plot_export(id);
        }
        let canvas = self.ws.graphs.get(&id).and_then(|g| g.canvas_rect);
        if ui.add_enabled(canvas.is_some(), egui::Button::new("Plot as PNG (as shown)…")).on_hover_text("The pixels on screen, at screen resolution").clicked() {
            ui.close_menu();
            if let (Some(rect), Some(p)) = (canvas, rfd::FileDialog::new().add_filter("PNG", &["png"]).set_file_name(format!("{stem}.png")).save_file()) {
                self.begin_capture(rect, super::CaptureDest::File(p));
            }
        }
        if ui.button("Copy image to clipboard").on_hover_text("With your export settings (Export editor, Use as my default)").clicked() {
            ui.close_menu();
            self.quick_copy_plot(id);
        }
    }

    /// The histogram / contour / density options of a graph window (created if the window has not been drawn yet).
    pub fn plot_style_mut(&mut self, id: u64) -> &mut PlotStyle {
        &mut self.ws.graphs.entry(id).or_insert_with(GraphUi::new).plot
    }

    /// Open or close the compare strip of a graph window.
    pub fn set_strip_open(&mut self, id: u64, open: bool) {
        self.ws.graphs.entry(id).or_insert_with(GraphUi::new).strip_open = open;
    }

    /// Make a graph window fit its view to the population on its next frame.
    pub fn refit_window(&mut self, id: u64) {
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            g.refit = true;
        }
    }

    /// The same as the toolbar's Set FMO / Clear FMO button, for the right-click menu.
    pub(super) fn toggle_fmo_public(&mut self, id: u64) {
        if let Some(w) = self.session.window(id).cloned() {
            self.toggle_fmo(id, &w);
        }
    }

    /// Set the FMO reference from this population, or clear it when one is already set for the shown channel(s).
    fn toggle_fmo(&mut self, id: u64, w: &GraphWindow) {
        let mut shown = vec![w.x_chan.clone()];
        if w.kind != PlotKind::Histogram {
            shown.push(w.y_chan.clone());
        }
        if shown.iter().any(|c| self.session.fmo(c).is_some()) {
            shown.iter().for_each(|c| self.session.clear_fmo(c));
            self.status = format!("FMO reference cleared for {}.", shown.join(", "));
        } else {
            let pct = self.ws.fmo_pct;
            self.status = match self.session.set_fmo_from_window(id, pct) {
                Ok(done) => format!("FMO set at the {pct:.0}th percentile: {}.", done.iter().map(|(c, l)| format!("{c} = {l:.0}")).collect::<Vec<_>>().join(", ")),
                Err(e) => format!("Could not set the FMO: {e}"),
            };
        }
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            g.summary = None;
        }
    }

    /// Dashed FMO reference lines for the window's channels, on the window's own scales.
    fn draw_fmo(&self, painter: &egui::Painter, map: &Mapper, w: &GraphWindow, handles: bool) {
        let colour = Color32::from_rgb(142, 68, 173);
        let stroke = Stroke::new(1.5_f32, colour);
        let painter = painter.with_clip_rect(map.rect.expand(3.0));
        let square = |c: Pos2| {
            if handles {
                let r = Rect::from_center_size(c, egui::vec2(8.0, 8.0));
                painter.rect_filled(r, 1.0, colour);
            }
        };
        if let (Some(f), Ok(t)) = (self.session.fmo(&w.x_chan), w.x_scale.build()) {
            let x = t.forward(f.level);
            let sx = map.to_screen((x, map.range.y0)).x;
            if x.is_finite() && sx >= map.rect.left() && sx <= map.rect.right() {
                painter.extend(egui::Shape::dashed_line(&[Pos2::new(sx, map.rect.top()), Pos2::new(sx, map.rect.bottom())], stroke, 6.0, 4.0));
                if handles {
                    painter.text(Pos2::new(sx + 3.0, map.rect.top() + 12.0), Align2::LEFT_TOP, "FMO", FontId::proportional(10.5), colour);
                }
                square(Pos2::new(sx, map.rect.top()));
                square(Pos2::new(sx, map.rect.bottom()));
            }
        }
        if w.kind != PlotKind::Histogram {
            if let (Some(f), Ok(t)) = (self.session.fmo(&w.y_chan), w.y_scale.build()) {
                let y = t.forward(f.level);
                let sy = map.to_screen((map.range.x0, y)).y;
                if y.is_finite() && sy >= map.rect.top() && sy <= map.rect.bottom() {
                    painter.extend(egui::Shape::dashed_line(&[Pos2::new(map.rect.left(), sy), Pos2::new(map.rect.right(), sy)], stroke, 6.0, 4.0));
                    if handles {
                        painter.text(Pos2::new(map.rect.left() + 4.0, sy - 2.0), Align2::LEFT_BOTTOM, "FMO", FontId::proportional(10.5), colour);
                    }
                    square(Pos2::new(map.rect.left(), sy));
                    square(Pos2::new(map.rect.right(), sy));
                }
            }
        }
    }

    /// Events inside the gate being drawn: (count, % of the shown population, estimated from a sample?).
    pub fn live_count(&self, id: u64, w: &GraphWindow) -> Option<(usize, f64, bool)> {
        let shape = w.drawing.preview(w.tool)?;
        let gate = crate::drawing::to_gate(&shape, &w.x_chan, &w.y_chan, &w.x_scale, &w.y_scale).ok()?;
        let pts = &self.ws.graphs.get(&id)?.pts.as_ref()?.1;
        if pts.is_empty() {
            return None;
        }
        // very large populations: an even sample keeps drawing smooth (the count then says ≈)
        let step = (pts.len() / 200_000).max(1);
        let (mut inside, mut seen) = (0usize, 0usize);
        for p in pts.iter().step_by(step) {
            seen += 1;
            if gate.contains(p.0, p.1) {
                inside += 1;
            }
        }
        let frac = inside as f64 / seen as f64;
        Some(((frac * pts.len() as f64).round() as usize, 100.0 * frac, step > 1))
    }

    /// Valleys and density of the points shown in the current view, recomputed when either changes.
    fn ensure_quality(&mut self, id: u64, map: &Mapper) {
        let Some(g) = self.ws.graphs.get(&id) else { return };
        let Some((pkey, pts)) = g.pts.as_ref() else { return };
        let r = map.range;
        let key = hash_of((*pkey, r.x0.to_bits(), r.x1.to_bits(), r.y0.to_bits(), r.y1.to_bits()));
        if g.quality.as_ref().map_or(false, |q| q.0 == key) {
            return;
        }
        let vx = crate::gate_quality::valleys(pts.iter().map(|p| p.0), r.x0, r.x1);
        let vy = crate::gate_quality::valleys(pts.iter().map(|p| p.1), r.y0, r.y1);
        let grid = crate::gate_quality::DensityGrid::new(pts, r);
        self.ws.graphs.get_mut(&id).unwrap().quality = Some((key, vx, vy, grid));
    }

    /// Maps a data position to the nearest valley within 12 px on each axis (identity when snapping is off).
    /// The W tool: the region the wand outlines around a click (display units), by the same function as auto_gate.
    /// On a histogram, the valley threshold, keeping the side that was clicked.
    pub(super) fn wand_shape(&mut self, w: &GraphWindow, at: (f64, f64), hist: bool) -> Result<Shape, String> {
        if hist {
            let (v, lo, hi) = super::assistant_wand::wand_1d_on(&mut self.session, w.sample, w.node, &w.x_chan, &w.x_scale)?;
            let far = 10.0 * (hi - lo);
            return Ok(if at.0 >= v.threshold { Shape::Interval { x0: v.threshold, x1: hi + far } } else { Shape::Interval { x0: lo - far, x1: v.threshold } });
        }
        let (r, _) = super::assistant_wand::wand_2d_on(&mut self.session, w.sample, w.node, &w.x_chan, &w.y_chan, &w.x_scale, &w.y_scale, Some(at))?;
        Ok(Shape::Polygon(r.polygon))
    }

    fn snapper(&self, id: u64, map: &Mapper, hist: bool) -> impl Fn((f64, f64)) -> (f64, f64) + use<> {
        let g = self.ws.graphs.get(&id);
        let on = g.map_or(false, |g| g.style.snap);
        let (vx, vy) = g.and_then(|g| g.quality.as_ref()).filter(|_| on).map(|q| (q.1.clone(), q.2.clone())).unwrap_or_default();
        let (r, rect) = (map.range, map.rect);
        let (tx, ty) = (12.0 / rect.width() as f64 * (r.x1 - r.x0), 12.0 / rect.height() as f64 * (r.y1 - r.y0));
        move |(x, y)| (crate::gate_quality::snap(x, &vx, tx), if hist { y } else { crate::gate_quality::snap(y, &vy, ty) })
    }

    /// The intercept crosshair's screen position: (x line, y line); a coordinate is `None` off the plot.
    fn intercept_screen(&self, id: u64, w: &GraphWindow, map: &Mapper) -> Option<(Option<f32>, Option<f32>)> {
        let (x, y) = self.ws.graphs.get(&id)?.intercept?;
        let sx = w.x_scale.build().ok().map(|t| map.to_screen((t.forward(x), map.range.y0)).x).filter(|v| v.is_finite() && *v >= map.rect.left() && *v <= map.rect.right());
        let sy = if w.kind == PlotKind::Histogram { None } else { w.y_scale.build().ok().map(|t| map.to_screen((map.range.x0, t.forward(y))).y).filter(|v| v.is_finite() && *v >= map.rect.top() && *v <= map.rect.bottom()) };
        Some((sx, sy))
    }

    fn intercept_hit(&self, id: u64, w: &GraphWindow, map: &Mapper, p: Pos2) -> Option<bool> {
        let (sx, sy) = self.intercept_screen(id, w, map)?;
        match (sx, sy) {
            (Some(x), _) if (p.x - x).abs() <= 6.0 => Some(true),
            (_, Some(y)) if (p.y - y).abs() <= 6.0 => Some(false),
            _ => None,
        }
    }

    /// The share of the shown population on each side of the intercept lines: `[upper-left, upper-right,
    /// lower-left, lower-right]` (for a histogram, `[left, right]` in the first two), in percent.
    pub fn intercept_shares(&self, id: u64, w: &GraphWindow) -> Option<Vec<f64>> {
        let g = self.ws.graphs.get(&id)?;
        let (x, y) = g.intercept?;
        let pts = &g.pts.as_ref()?.1;
        if pts.is_empty() {
            return None;
        }
        let (cx, cy) = (w.x_scale.build().ok()?.forward(x), w.y_scale.build().ok()?.forward(y));
        // shares of ALL the population's events, as the gates made at these lines would report them (% of parent);
        // an event with no finite position (not on the map, a NaN) is on neither side, never counted as left/below
        let n = pts.len() as f64;
        if w.kind == PlotKind::Histogram {
            let right = pts.iter().filter(|p| p.0.is_finite() && p.0 >= cx).count() as f64;
            let left = pts.iter().filter(|p| p.0.is_finite() && p.0 < cx).count() as f64;
            return Some(vec![100.0 * left / n, 100.0 * right / n]);
        }
        let mut q = [0usize; 4];
        for p in pts.iter().filter(|p| p.0.is_finite() && p.1.is_finite()) {
            q[match (p.0 >= cx, p.1 >= cy) {
                (false, true) => 0,
                (true, true) => 1,
                (false, false) => 2,
                (true, false) => 3,
            }] += 1;
        }
        Some(q.iter().map(|&c| 100.0 * c as f64 / n).collect())
    }

    fn draw_intercept(&self, painter: &egui::Painter, map: &Mapper, w: &GraphWindow, id: u64) {
        let Some((sx, sy)) = self.intercept_screen(id, w, map) else { return };
        let colour = Color32::from_rgb(0x6B, 0x78, 0x86);
        let stroke = Stroke::new(1.2_f32, colour);
        let painter = painter.with_clip_rect(map.rect.expand(3.0));
        let r = map.rect;
        let handle = |c: Pos2| painter.rect_filled(Rect::from_center_size(c, egui::vec2(8.0, 8.0)), 1.0, colour);
        if let Some(x) = sx {
            painter.extend(egui::Shape::dashed_line(&[Pos2::new(x, r.top()), Pos2::new(x, r.bottom())], stroke, 4.0, 4.0));
            handle(Pos2::new(x, r.top()));
            handle(Pos2::new(x, r.bottom()));
        }
        if let Some(y) = sy {
            painter.extend(egui::Shape::dashed_line(&[Pos2::new(r.left(), y), Pos2::new(r.right(), y)], stroke, 4.0, 4.0));
            handle(Pos2::new(r.left(), y));
            handle(Pos2::new(r.right(), y));
        }
        // the percentages in the corners the lines make
        let Some(sh) = self.intercept_shares(id, w) else { return };
        let font = FontId::proportional(11.0);
        let t = |pos: Pos2, a: Align2, v: f64| {
            painter.text(pos, a, format!("{v:.1}%"), font.clone(), colour);
        };
        let pad = 5.0;
        if w.kind == PlotKind::Histogram {
            if let Some(x) = sx {
                t(Pos2::new(x - pad, r.top() + pad + 10.0), Align2::RIGHT_TOP, sh[0]);
                t(Pos2::new(x + pad, r.top() + pad + 10.0), Align2::LEFT_TOP, sh[1]);
            }
        } else {
            t(Pos2::new(r.left() + pad + 8.0, r.top() + pad + 8.0), Align2::LEFT_TOP, sh[0]);
            t(Pos2::new(r.right() - pad - 8.0, r.top() + pad + 8.0), Align2::RIGHT_TOP, sh[1]);
            t(Pos2::new(r.left() + pad + 8.0, r.bottom() - pad - 8.0), Align2::LEFT_BOTTOM, sh[2]);
            t(Pos2::new(r.right() - pad - 8.0, r.bottom() - pad - 8.0), Align2::RIGHT_BOTTOM, sh[3]);
        }
    }

    /// Which FMO line (`true` = the X channel's) is within a few pixels of a screen point.
    fn fmo_hit(&self, w: &GraphWindow, map: &Mapper, p: Pos2) -> Option<bool> {
        if let (Some(f), Ok(t)) = (self.session.fmo(&w.x_chan), w.x_scale.build()) {
            let sx = map.to_screen((t.forward(f.level), map.range.y0)).x;
            if (p.x - sx).abs() <= 6.0 {
                return Some(true);
            }
        }
        if w.kind != PlotKind::Histogram {
            if let (Some(f), Ok(t)) = (self.session.fmo(&w.y_chan), w.y_scale.build()) {
                let sy = map.to_screen((map.range.x0, t.forward(f.level))).y;
                if (p.y - sy).abs() <= 6.0 {
                    return Some(false);
                }
            }
        }
        None
    }

    /// The compare strip: this window's population on the same axes and view range in every sample, each with its
    /// own gates. Clicking a card shows that sample in the plot above.
    fn compare_strip(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: u64, w: &GraphWindow) {
        let Some(range) = self.ws.graphs.get(&id).and_then(|g| g.range).filter(|r| r.is_valid()) else {
            ui.horizontal(|ui| {
                if ui.button("✕ Close").clicked() {
                    self.set_strip_open(id, false);
                }
                theme::caption(ui, "Nothing to compare yet: this plot has no view range.");
            });
            return;
        };
        let path = self.session.tree(w.sample).path(w.node).unwrap_or_default();
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let n = self.session.samples().len();
        let names = short_all(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>());
        let pop = if path.is_empty() { "All Events".to_string() } else { path.join(" ▸ ") };
        let mut fit_all = false;
        let mut close = false;
        ui.horizontal(|ui| {
            if ui.button("✕ Close").on_hover_text("Hide the compare strip").clicked() {
                close = true;
            }
            ui.label(RichText::new("Compare").strong());
            if ui.small_button("⤢ Fit all").on_hover_text("Widen the shared view so every sample's population fits").clicked() {
                fit_all = true;
            }
            theme::caption(ui, format!("{pop} across {n} samples · same axes, scales and view as the plot above · click a sample to show it"));
        });
        if close {
            self.set_strip_open(id, false);
            return;
        }
        if fit_all {
            self.fit_all_samples(id, w);
        }
        let mut jump: Option<usize> = None;
        let mut rects: Vec<(usize, Rect)> = Vec::new();
        let hist = w.kind == PlotKind::Histogram;
        egui::ScrollArea::horizontal().id_salt(("strip", id)).auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for si in 0..n {
                    let node = if refs.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(si).find(&refs) };
                    let current = si == w.sample;
                    egui::Frame::none().fill(theme::panel_2()).rounding(8.0).stroke(Stroke::new(if current { 2.0_f32 } else { 0.0_f32 }, theme::accent())).inner_margin(egui::Margin::same(6.0)).show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(200.0);
                            ui.label(RichText::new(&names[si]).size(11.5).strong());
                            let Some(node) = node else {
                                ui.add_space(64.0);
                                theme::caption(ui, "no such population");
                                ui.add_space(64.0);
                                return;
                            };
                            let count = self.session.count(si, node);
                            let parent = self.session.tree(si).parent(node).ok().flatten().map(|p| self.session.count(si, p)).unwrap_or(self.session.sample(si).n_events).max(1);
                            match self.strip_thumb(ctx, id, si, node, w, range) {
                                Some(thumb) => {
                                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(200.0, 150.0), Sense::click());
                                    rects.push((si, rect));
                                    let p = ui.painter_at(rect);
                                    p.rect_filled(rect, 0.0, Color32::WHITE);
                                    match &thumb {
                                        StripThumb::Tex(t) => {
                                            p.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                        }
                                        StripThumb::Hist(h) => {
                                            let bw = rect.width() / h.len().max(1) as f32;
                                            for (i, v) in h.iter().enumerate() {
                                                let x = rect.left() + i as f32 * bw;
                                                p.rect_filled(Rect::from_min_max(Pos2::new(x, rect.bottom() - v * 0.94 * rect.height()), Pos2::new(x + bw + 0.5, rect.bottom())), 0.0, Color32::from_rgba_unmultiplied(0, 140, 200, 160));
                                            }
                                        }
                                    }
                                    let map = Mapper { rect, range };
                                    let kids: Vec<Gate> = self.session.tree(si).children(node).map(|c| c.to_vec()).unwrap_or_default().into_iter().filter_map(|k| match self.session.tree(si).kind(k) {
                                        Ok(NodeKind::Gate(g)) if gate_on_axes(g, w) => Some(g.clone()),
                                        _ => None,
                                    }).collect();
                                    for g in &kids {
                                        draw_gate(&p, &map, g, Stroke::new(1.3_f32, theme::GATE_RED), hist, false);
                                    }
                                    self.draw_fmo(&p, &map, w, false);
                                    if resp.on_hover_text("Click to show this sample").clicked() {
                                        jump = Some(si);
                                    }
                                }
                                None => {
                                    ui.add_space(64.0);
                                    theme::caption(ui, "channel not in this sample");
                                    ui.add_space(64.0);
                                }
                            }
                            theme::caption(ui, format!("{count} events · {:.1}% of parent", 100.0 * count as f64 / parent as f64));
                        });
                    });
                }
            });
        });
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            g.strip_rects = rects;
        }
        if let Some(si) = jump {
            if si != w.sample {
                match self.session.retarget_window(id, si) {
                    Ok(()) => {
                        if let Some(g) = self.ws.graphs.get_mut(&id) {
                            g.key = 0;
                        }
                    }
                    Err(e) => self.fail(e),
                }
            }
        }
    }

    /// Set the window's view to the union of every sample's population on these axes.
    pub fn fit_all_samples(&mut self, id: u64, w: &GraphWindow) {
        let path = self.session.tree(w.sample).path(w.node).unwrap_or_default();
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let (mut x0, mut x1, mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for si in 0..self.session.samples().len() {
            let node = if refs.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(si).find(&refs) };
            let Some(node) = node else { continue };
            let Ok(pts) = self.session.population_points(si, node, &w.x_chan, &w.y_chan, &w.x_scale, &w.y_scale) else { continue };
            for (a, b) in pts.iter().filter(|p| p.0.is_finite() && p.1.is_finite()) {
                x0 = x0.min(*a);
                x1 = x1.max(*a);
                y0 = y0.min(*b);
                y1 = y1.max(*b);
            }
        }
        if !(x1 > x0 && y1 > y0) {
            self.status = "No sample has events on these axes.".into();
            return;
        }
        let (px, py) = (0.01 * (x1 - x0), 0.01 * (y1 - y0));
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            g.range = Some(Range { x0: x0 - px, x1: x1 + px, y0: y0 - py, y1: y1 + py });
            g.refit = false;
            g.key = 0;
        }
    }

    /// A cached picture of one sample's population on the window's axes and view range.
    fn strip_thumb(&mut self, ctx: &egui::Context, id: u64, si: usize, node: NodeId, w: &GraphWindow, range: Range) -> Option<StripThumb> {
        let key = hash_of((self.session.version(si), node, &w.x_chan, &w.y_chan, w.x_scale.to_text(), w.y_scale.to_text(), range.x0.to_bits(), range.x1.to_bits(), range.y0.to_bits(), range.y1.to_bits(), w.kind as u8));
        if let Some((k, t)) = self.ws.graphs.get(&id).and_then(|g| g.strip.get(&si)) {
            if *k == key {
                return Some(t.clone());
            }
        }
        let pts = self.session.population_points(si, node, &w.x_chan, &w.y_chan, &w.x_scale, &w.y_scale).ok()?;
        let thumb = if w.kind == PlotKind::Histogram {
            let h = histogram(pts.iter().map(|p| p.0), range.x0, range.x1, 64);
            let mx = h.iter().copied().max().unwrap_or(1).max(1) as f32;
            StripThumb::Hist(h.into_iter().map(|c| c as f32 / mx).collect())
        } else {
            let grid = bin(pts.iter().copied(), range, 100, 75);
            let style = self.ws.graphs.get(&id).map(|g| g.plot.clone()).unwrap_or_default();
            let px = render_kind(&grid, w.kind, &style);
            let pixels: Vec<Color32> = px.into_iter().map(|p| Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3])).collect();
            StripThumb::Tex(ctx.load_texture(format!("strip{id}_{si}"), egui::ColorImage { size: [100, 75], pixels }, TextureOptions::NEAREST))
        };
        self.ws.graphs.get_mut(&id)?.strip.insert(si, (key, thumb.clone()));
        Some(thumb)
    }

    /// Move / resize the gates of this window with the Pointer tool: press on a handle (or inside a gate) and drag.
    /// The result is previewed live and committed as one undo step when the button is released; Esc cancels.
    fn gate_edit_input(&mut self, ctx: &egui::Context, id: u64, w: &GraphWindow, resp: &egui::Response, map: &Mapper, hist: bool) {
        let _ = hist;
        if w.tool != Tool::Pointer {
            if let Some(g) = self.ws.graphs.get_mut(&id) {
                g.edit = None; // choosing another tool abandons a half-done edit
            }
            return;
        }
        let (plot, range) = (map.rect, map.range);
        let tol = (7.0 / plot.width() as f64 * (range.x1 - range.x0), 7.0 / plot.height() as f64 * (range.y1 - range.y0));
        let y_mid = (range.y0 + range.y1) / 2.0;
        // a gate's label is grabbed first (it sits on top), then an intercept line, then an FMO line, then a gate
        if resp.drag_started() {
            if let Some(node) = ctx.input(|i| i.pointer.press_origin()).and_then(|o| self.gate_label_at(id, o)) {
                if let Ok(path) = self.session.tree(w.sample).path(node) {
                    let start = self.session.label_offsets.get(&path).copied().unwrap_or((0.0, 0.0));
                    self.ws.graphs.get_mut(&id).unwrap().label_drag = Some((path, start));
                }
            }
        }
        if let Some((path, start)) = self.ws.graphs.get(&id).and_then(|g| g.label_drag.clone()) {
            if resp.dragged() {
                let total = ctx.input(|i| i.pointer.press_origin().zip(i.pointer.interact_pos()).map(|(a, b)| b - a)).unwrap_or_default();
                self.session.label_offsets.insert(path.clone(), (start.0 + total.x / plot.width().max(1.0), start.1 + total.y / plot.height().max(1.0)));
                ctx.request_repaint();
            }
            if resp.drag_stopped() {
                self.ws.graphs.get_mut(&id).unwrap().label_drag = None;
                self.status = format!("Moved the label of {} (on every sample). Right-click it to put it back.", path.join(" > "));
            }
            return;
        }
        if resp.drag_started() {
            if let Some(o) = ctx.input(|i| i.pointer.press_origin()).filter(|p| plot.contains(*p)) {
                if let Some(is_x) = self.intercept_hit(id, w, map, o) {
                    self.ws.graphs.get_mut(&id).unwrap().intercept_drag = Some(is_x);
                }
            }
        }
        if let Some(is_x) = self.ws.graphs.get(&id).and_then(|g| g.intercept_drag) {
            if resp.dragged() {
                if let Some(p) = resp.interact_pointer_pos() {
                    let d = map.to_data(Pos2::new(p.x.clamp(plot.left(), plot.right()), p.y.clamp(plot.top(), plot.bottom())));
                    let t = if is_x { w.x_scale.build() } else { w.y_scale.build() };
                    if let (Ok(t), Some(g)) = (t, self.ws.graphs.get_mut(&id)) {
                        if let Some(c) = g.intercept.as_mut() {
                            if is_x {
                                c.0 = t.inverse(d.0);
                            } else {
                                c.1 = t.inverse(d.1);
                            }
                        }
                    }
                }
                ctx.request_repaint();
            }
            if resp.drag_stopped() {
                self.ws.graphs.get_mut(&id).unwrap().intercept_drag = None;
            }
            return;
        }
        let show_fmo = self.ws.graphs.get(&id).map_or(true, |g| g.style.fmo);
        if resp.drag_started() && show_fmo {
            if let Some(o) = ctx.input(|i| i.pointer.press_origin()).filter(|p| plot.contains(*p)) {
                if let Some(is_x) = self.fmo_hit(w, map, o) {
                    self.ws.graphs.get_mut(&id).unwrap().fmo_drag = Some(is_x);
                }
            }
        }
        if let Some(is_x) = self.ws.graphs.get(&id).and_then(|g| g.fmo_drag) {
            let (chan, scale) = if is_x { (w.x_chan.clone(), w.x_scale.clone()) } else { (w.y_chan.clone(), w.y_scale.clone()) };
            if resp.dragged() {
                if let Some(p) = resp.interact_pointer_pos() {
                    let d = map.to_data(Pos2::new(p.x.clamp(plot.left(), plot.right()), p.y.clamp(plot.top(), plot.bottom())));
                    if let Ok(t) = scale.build() {
                        self.session.move_fmo(&chan, t.inverse(if is_x { d.0 } else { d.1 }));
                    }
                }
                ctx.request_repaint();
            }
            if resp.drag_stopped() {
                self.ws.graphs.get_mut(&id).unwrap().fmo_drag = None;
                if let Some(f) = self.session.fmo(&chan) {
                    self.status = format!("FMO level for {chan} moved to {:.0}.", f.level);
                }
                self.ws.graphs.get_mut(&id).unwrap().summary = None;
            }
            return;
        }
        // a quadrant's crosshair: grab the centre to move both lines, or one line to move just that one
        if resp.drag_started() {
            let origin = ctx.input(|i| i.pointer.press_origin()).filter(|p| plot.contains(*p)).map(|p| map.to_data(p));
            if let Some((node, orig, moves)) = origin.and_then(|o| self.quadrant_hit(w, o, tol)) {
                self.session.selected = Some((w.sample, node));
                self.ws.graphs.get_mut(&id).unwrap().quad_drag = Some(QuadDrag { node, orig, now: orig, moves });
            }
        }
        if let Some(q) = self.ws.graphs.get(&id).and_then(|g| g.quad_drag) {
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.ws.graphs.get_mut(&id).unwrap().quad_drag = None;
                self.status = "Edit cancelled.".into();
                return;
            }
            if resp.dragged() {
                if let Some(p) = resp.interact_pointer_pos() {
                    let cur = map.to_data(Pos2::new(p.x.clamp(plot.left(), plot.right()), p.y.clamp(plot.top(), plot.bottom())));
                    let now = (if q.moves.0 { cur.0 } else { q.orig.0 }, if q.moves.1 { cur.1 } else { q.orig.1 });
                    self.ws.graphs.get_mut(&id).unwrap().quad_drag = Some(QuadDrag { now, ..q });
                }
                ctx.request_repaint();
            }
            if resp.drag_stopped() {
                self.ws.graphs.get_mut(&id).unwrap().quad_drag = None;
                if q.now != q.orig {
                    let (seq, alone) = (self.session.undo_seq(), ctx.input(|i| i.modifiers.alt));
                    let go = |s: &mut crate::session::Session| s.move_quadrants(w.sample, q.node, q.now.0, q.now.1);
                    match if alone { self.session.only_here(go) } else { go(&mut self.session) } {
                        Ok(n) => {
                            let place = self.where_changed(w.sample, q.node);
                            self.status = format!("Moved the quadrant gate{} ({n} populations). Ctrl+Z to undo.", place.as_ref().map_or(String::new(), |p| format!(" {}", p.0)));
                            if let Some((_, only)) = place {
                                self.offer_other(w.sample, q.node, seq, only);
                            }
                        }
                        Err(e) => self.status = format!("Could not move the quadrant: {e}"),
                    }
                    if let Some(g) = self.ws.graphs.get_mut(&id) {
                        g.key = 0;
                        g.summary = None;
                    }
                }
            }
            return;
        }
        if resp.drag_started() {
            let origin = ctx.input(|i| i.pointer.press_origin()).filter(|p| plot.contains(*p)).map(|p| map.to_data(p));
            if let Some(o) = origin {
                self.begin_gate_edit(id, w, o, tol, y_mid);
            }
        }
        let editing = self.ws.graphs.get(&id).map_or(false, |g| g.edit.is_some());
        if !editing {
            // show what a press here would grab
            if let Some(pos) = resp.hover_pos().filter(|p| plot.contains(*p)) {
                if let Some(is_x) = self.intercept_hit(id, w, map, pos) {
                    ctx.set_cursor_icon(if is_x { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::ResizeVertical });
                    return;
                }
                if show_fmo {
                    if let Some(is_x) = self.fmo_hit(w, map, pos) {
                        ctx.set_cursor_icon(if is_x { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::ResizeVertical });
                        return;
                    }
                }
                let at = map.to_data(pos);
                if let Some((_, _, moves)) = self.quadrant_hit(w, at, tol) {
                    ctx.set_cursor_icon(match moves {
                        (true, true) => egui::CursorIcon::Move,
                        (true, false) => egui::CursorIcon::ResizeHorizontal,
                        _ => egui::CursorIcon::ResizeVertical,
                    });
                    return;
                }
                let selected = self.session.selected.filter(|(s, _)| *s == w.sample).map(|(_, n)| n);
                let icon = selected.and_then(|n| match self.session.tree(w.sample).kind(n) {
                    Ok(NodeKind::Gate(g)) if gate_on_axes(g, w) && self.session.tree(w.sample).parent(n).ok().flatten() == Some(w.node) => gate_edit::hit(g, at, tol, y_mid),
                    _ => None,
                });
                match icon {
                    Some(Handle::Body) => ctx.set_cursor_icon(egui::CursorIcon::Grab),
                    Some(Handle::Edge(Side::Left | Side::Right)) => ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal),
                    Some(Handle::Edge(_)) => ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical),
                    Some(Handle::Corner { right, top }) => ctx.set_cursor_icon(if right == top { egui::CursorIcon::ResizeNeSw } else { egui::CursorIcon::ResizeNwSe }),
                    Some(_) => ctx.set_cursor_icon(egui::CursorIcon::Crosshair),
                    None => {}
                }
            }
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.ws.graphs.get_mut(&id).unwrap().edit = None;
            self.status = "Edit cancelled.".into();
            return;
        }
        if resp.dragged() {
            if let Some(p) = resp.interact_pointer_pos() {
                let cur = map.to_data(Pos2::new(p.x.clamp(plot.left(), plot.right()), p.y.clamp(plot.top(), plot.bottom())));
                if let Some(e) = self.ws.graphs.get_mut(&id).and_then(|g| g.edit.as_mut()) {
                    e.preview = gate_edit::apply(&e.orig, e.handle, e.start, cur);
                }
            }
            ctx.request_repaint();
        }
        if resp.drag_stopped() {
            let Some(e) = self.ws.graphs.get_mut(&id).and_then(|g| g.edit.take()) else { return };
            match e.preview {
                Some(new) if new != e.orig => {
                    let (seq, before) = (self.session.undo_seq(), self.session.count(w.sample, e.node));
                    let go = |s: &mut crate::session::Session| s.edit_gate(w.sample, e.node, new);
                    // a gate is the same in every sample; with Alt only this sample's moves
                    match if ctx.input(|i| i.modifiers.alt) { self.session.only_here(go) } else { go(&mut self.session) } {
                        Ok(_) => self.tell_gate(w.sample, e.node, seq, before),
                        Err(err) => self.status = format!("Could not change the gate: {err}"),
                    }
                    if let Some(g) = self.ws.graphs.get_mut(&id) {
                        g.key = 0;
                    }
                }
                Some(_) => {}
                None => self.status = "That would leave the gate with no size, so it was not changed.".into(),
            }
        }
    }

    /// A quadrant crosshair under `at`: the population to move, its centre, and which coordinates a drag from here
    /// changes (the centre moves both lines, a point on one line moves that line only).
    pub fn quadrant_hit(&self, w: &GraphWindow, at: (f64, f64), tol: (f64, f64)) -> Option<(NodeId, (f64, f64), (bool, bool))> {
        if w.kind == PlotKind::Histogram {
            return None;
        }
        let kids = self.session.tree(w.sample).children(w.node).ok()?;
        kids.iter().rev().find_map(|&k| match self.session.tree(w.sample).kind(k) {
            Ok(NodeKind::Gate(g)) if matches!(g.kind, GateKind::Quadrant(_)) && g.xs.len() == 1 && gate_on_axes(g, w) => {
                let (nx, ny) = (((at.0 - g.xs[0]) / tol.0).abs() <= 1.0, ((at.1 - g.ys[0]) / tol.1).abs() <= 1.0);
                (nx || ny).then_some((k, (g.xs[0], g.ys[0]), (nx, ny)))
            }
            _ => None,
        })
    }

    /// Pick what a press at `at` grabs: handles of the selected gate, then handles of the others, then bodies.
    fn begin_gate_edit(&mut self, id: u64, w: &GraphWindow, at: (f64, f64), tol: (f64, f64), y_mid: f64) {
        let mut order: Vec<NodeId> = self.session.tree(w.sample).children(w.node).map(|c| c.iter().rev().copied().collect()).unwrap_or_default();
        if let Some((s, n)) = self.session.selected {
            if s == w.sample && order.contains(&n) {
                order.retain(|k| *k != n);
                order.insert(0, n);
            }
        }
        let gates: Vec<(NodeId, Gate)> = order
            .into_iter()
            .filter_map(|k| match self.session.tree(w.sample).kind(k) {
                Ok(NodeKind::Gate(g)) if gate_on_axes(g, w) => Some((k, g.clone())),
                _ => None,
            })
            .collect();
        let found = gates.iter().find_map(|(k, g)| gate_edit::hit_handle(g, at, tol, y_mid).map(|h| (*k, g.clone(), h))).or_else(|| gates.iter().find_map(|(k, g)| gate_edit::hit(g, at, tol, y_mid).map(|h| (*k, g.clone(), h))));
        if let Some((k, g, h)) = found {
            self.session.selected = Some((w.sample, k));
            if let Some(gr) = self.ws.graphs.get_mut(&id) {
                gr.edit = Some(EditDrag { node: k, handle: h, start: at, orig: g, preview: None });
            }
        }
    }

    /// Select (and on double-click open) the topmost child gate under a display-space point.
    fn pick_gate(&mut self, w: &GraphWindow, at: (f64, f64), open: bool) {
        let kids: Vec<NodeId> = self.session.tree(w.sample).children(w.node).map(|c| c.to_vec()).unwrap_or_default();
        let mut hit = None;
        for k in kids {
            if let Ok(NodeKind::Gate(g)) = self.session.tree(w.sample).kind(k) {
                if gate_on_axes(g, w) && g.contains(at.0, at.1) != g.invert {
                    hit = Some(k);
                }
            }
        }
        match hit {
            Some(k) => {
                self.session.selected = Some((w.sample, k));
                if open {
                    if let Err(e) = self.open_tab(w.sample, k) {
                        self.fail(e);
                    }
                }
            }
            None if !open => self.session.selected = Some((w.sample, w.node)),
            None => {}
        }
    }

    fn fit_range(&mut self, id: u64, w: &GraphWindow) -> Option<Range> {
        // auto range per workspace (plan I4, opt-in): a few events far beyond the rest no longer squeeze the plot
        if self.session.robust_range {
            return self.session.auto_range(id);
        }
        let pts = self.session.window_points(id).ok()?;
        let finite: Vec<&(f64, f64)> = pts.iter().filter(|p| p.0.is_finite() && p.1.is_finite()).collect();
        if finite.is_empty() {
            return None;
        }
        let (x0, x1) = finite.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, p| (a.0.min(p.0), a.1.max(p.0)));
        let (y0, y1) = finite.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, p| (a.0.min(p.1), a.1.max(p.1)));
        let pad = |lo: f64, hi: f64| {
            let span = if hi > lo { hi - lo } else { 1.0 };
            (lo - 0.01 * span, hi + 0.01 * span)
        };
        let ((x0, x1), (y0, y1)) = (pad(x0, x1), pad(y0, y1));
        let _ = w;
        Some(Range { x0, x1, y0, y1 })
    }

    /// Density / dots / histogram of the window's population into the plot rectangle.
    fn paint_population(&mut self, ctx: &egui::Context, id: u64, w: &GraphWindow, map: &Mapper, painter: &egui::Painter) {
        let range = map.range;
        let version = self.session.version(w.sample);
        let pkey = hash_of((id, version, w.node, &w.x_chan, &w.y_chan, w.x_scale.to_text(), w.y_scale.to_text(), w.sample));
        let have = self.ws.graphs.get(&id).and_then(|g| g.pts.as_ref()).map_or(false, |(k, _)| *k == pkey);
        if !have {
            match self.session.window_points(id) {
                Ok(p) => {
                    if let Some(g) = self.ws.graphs.get_mut(&id) {
                        g.pts = Some((pkey, p));
                    }
                }
                Err(e) => {
                    self.fail(e);
                    return;
                }
            }
        }
        let gw = ((map.rect.width() / 2.0) as usize / 16 * 16).clamp(128, 512);
        let gh = ((map.rect.height() / 2.0) as usize / 16 * 16).clamp(128, 512);
        let style_key = self.ws.graphs.get(&id).map(|g| format!("{:?}", g.plot)).unwrap_or_default();
        let key = hash_of((pkey, range.x0.to_bits(), range.x1.to_bits(), range.y0.to_bits(), range.y1.to_bits(), gw, gh, w.kind as u8, style_key));
        let stale = self.ws.graphs.get(&id).map_or(true, |g| g.key != key);
        if stale {
            let Some(g) = self.ws.graphs.get_mut(&id) else { return };
            let pts = &g.pts.as_ref().unwrap().1;
            if w.kind == PlotKind::Histogram {
                let curve = histogram_curve(pts.iter().map(|p| p.0), range.x0, range.x1, gw, &g.plot);
                g.shown = curve.total as usize;
                g.curve = Some(curve);
                g.tex = None;
            } else {
                let grid = bin(pts.iter().copied(), range, gw, gh);
                let px = render_kind(&grid, w.kind, &g.plot);
                let pixels: Vec<Color32> = px.into_iter().map(|p| Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3])).collect();
                let tex = ctx.load_texture(format!("graph{id}"), egui::ColorImage { size: [gw, gh], pixels }, TextureOptions::NEAREST);
                g.tex = Some(tex);
                g.shown = grid.inside;
                g.curve = None;
            }
            g.key = key;
        }
        let Some(g) = self.ws.graphs.get(&id) else { return };
        if w.kind == PlotKind::Histogram {
            if let Some(c) = &g.curve {
                draw_histogram(painter, map, c, &g.plot);
            }
        } else if let Some(tex) = &g.tex {
            painter.image(tex.id(), map.rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        self.paint_backgate(ctx, id, w, map, painter, gw, gh);
        self.paint_lit(ctx, id, w, map, painter, gw, gh);
    }

    /// The cells of the population the pointer rests on in the tree, over the plot for as long as it rests there. The
    /// plot underneath is not drawn again, and exports never hold this.
    fn paint_lit(&mut self, ctx: &egui::Context, id: u64, w: &GraphWindow, map: &Mapper, painter: &egui::Painter, gw: usize, gh: usize) {
        let pointed = self.lit_on(w);
        let rows = self.lit_rows(w, pointed.is_some());
        if rows.is_none() && pointed.is_none() {
            return;
        }
        let r = map.range;
        let hist = w.kind == PlotKind::Histogram;
        let what = rows.as_ref().map_or(pointed.map_or(0, |n| n as u64), |x| x.0);
        let key = hash_of(((self.session.version(w.sample), w.sample, w.node, what, rows.is_some(), &w.x_chan, &w.y_chan, w.x_scale.to_text(), w.y_scale.to_text()), (r.x0.to_bits(), r.x1.to_bits(), r.y0.to_bits(), r.y1.to_bits()), gw, gh, hist));
        if self.ws.graphs.get(&id).and_then(|g| g.lit.as_ref()).map(|l| l.0) != Some(key) {
            let pts = match (&rows, pointed) {
                (Some((_, rows)), _) => self.session.points_of_rows(w.sample, w.node, rows, (&w.x_chan, &w.x_scale), (&w.y_chan, &w.y_scale)),
                (None, Some(node)) => self.session.population_points(w.sample, node, &w.x_chan, &w.y_chan, &w.x_scale, &w.y_scale),
                _ => return,
            };
            let Ok(pts) = pts else { return };
            let Some(g) = self.ws.graphs.get_mut(&id) else { return };
            let layer = if hist {
                // the share of each bin's events that are these cells, on the curve as it is drawn
                if g.plot.hist_y == crate::density::HistY::Cdf {
                    return;
                }
                let style = PlotStyle { hist_y: crate::density::HistY::Count, hist_ymax: 0.0, ..g.plot.clone() };
                let (Some(c), Some((_, all))) = (&g.curve, &g.pts) else { return };
                let raw = |v: &[(f64, f64)]| {
                    let c = histogram_curve(v.iter().map(|p| p.0), r.x0, r.x1, gw, &style);
                    c.heights.iter().map(|h| h * c.axis_max).collect::<Vec<f64>>()
                };
                let (part, whole) = (raw(&pts), raw(all));
                Lit::Curve(HistCurve { heights: c.heights.iter().zip(part.iter().zip(&whole)).map(|(h, (p, a))| if *a > 0.0 { h * (p / a).clamp(0.0, 1.0) } else { 0.0 }).collect(), ..c.clone() })
            } else {
                let mut pixels = vec![Color32::TRANSPARENT; gw * gh];
                for (x, y) in pts {
                    if x >= r.x0 && x <= r.x1 && y >= r.y0 && y <= r.y1 {
                        let cx = (((x - r.x0) / (r.x1 - r.x0) * gw as f64) as usize).min(gw - 1);
                        let cy = gh - 1 - (((y - r.y0) / (r.y1 - r.y0) * gh as f64) as usize).min(gh - 1);
                        pixels[cy * gw + cx] = super::linked::LIT;
                    }
                }
                Lit::Dots(ctx.load_texture(format!("lit{id}"), egui::ColorImage { size: [gw, gh], pixels }, TextureOptions::NEAREST))
            };
            g.lit = Some((key, layer));
        }
        let Some(g) = self.ws.graphs.get(&id) else { return };
        match g.lit.as_ref().map(|l| &l.1) {
            Some(Lit::Dots(tex)) => {
                painter.rect_filled(map.rect, 0.0, Color32::from_rgba_unmultiplied(255, 255, 255, 158));
                painter.image(tex.id(), map.rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
            Some(Lit::Curve(c)) => {
                let k = super::linked::LIT;
                let style = PlotStyle { hist_fill: [k.r(), k.g(), k.b()], hist_line: [k.r(), k.g(), k.b()], hist_fill_alpha: 128, ..g.plot.clone() };
                draw_histogram(painter, map, c, &style);
            }
            None => {}
        }
    }

    /// The backgated population's events on top of the plot, one dot each, on the plot's own axes and scales. The
    /// plot underneath is unchanged. Not drawn on a histogram.
    fn paint_backgate(&mut self, ctx: &egui::Context, id: u64, w: &GraphWindow, map: &Mapper, painter: &egui::Painter, gw: usize, gh: usize) {
        let Some(path) = self.ws.graphs.get(&id).and_then(|g| g.backgate.clone()) else { return };
        if w.kind == PlotKind::Histogram {
            return;
        }
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let Some(node) = self.session.tree(w.sample).find(&refs) else {
            if let Some(g) = self.ws.graphs.get_mut(&id) {
                g.bg_tex = None;
                g.bg_shown = 0;
            }
            return;
        };
        let colour = self.ws.graphs.get(&id).map_or([0, 0, 0], |g| g.backgate_colour);
        let range = map.range;
        let key = hash_of(((self.session.version(w.sample), node, &w.x_chan, &w.y_chan, w.x_scale.to_text(), w.y_scale.to_text()), (range.x0.to_bits(), range.x1.to_bits(), range.y0.to_bits(), range.y1.to_bits()), gw, gh, colour));
        if self.ws.graphs.get(&id).and_then(|g| g.bg_tex.as_ref()).map(|t| t.0) != Some(key) {
            let pts = match self.session.population_points(w.sample, node, &w.x_chan, &w.y_chan, &w.x_scale, &w.y_scale) {
                Ok(p) => p,
                Err(_) => Vec::new(),
            };
            let c = Color32::from_rgb(colour[0], colour[1], colour[2]);
            let mut pixels = vec![Color32::TRANSPARENT; gw * gh];
            let mut shown = 0usize;
            for (x, y) in pts {
                if !(x.is_finite() && y.is_finite()) || x < range.x0 || x > range.x1 || y < range.y0 || y > range.y1 {
                    continue;
                }
                shown += 1;
                let cx = ((((x - range.x0) / (range.x1 - range.x0)) * gw as f64) as usize).min(gw - 1);
                let cy = gh - 1 - ((((y - range.y0) / (range.y1 - range.y0)) * gh as f64) as usize).min(gh - 1);
                pixels[cy * gw + cx] = c;
            }
            let tex = ctx.load_texture(format!("backgate{id}"), egui::ColorImage { size: [gw, gh], pixels }, TextureOptions::NEAREST);
            if let Some(g) = self.ws.graphs.get_mut(&id) {
                g.bg_tex = Some((key, tex));
                g.bg_shown = shown;
            }
        }
        if let Some((_, tex)) = self.ws.graphs.get(&id).and_then(|g| g.bg_tex.as_ref()) {
            painter.image(tex.id(), map.rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
    }

    fn draw_child_gates(&mut self, painter: &egui::Painter, map: &Mapper, w: &GraphWindow, style: &GateStyle, id: u64, titles: &[Rect]) {
        let kids: Vec<NodeId> = self.session.tree(w.sample).children(w.node).map(|c| c.to_vec()).unwrap_or_default();
        let parent_count = self.session.count(w.sample, w.node).max(1);
        let painter = painter.with_clip_rect(map.rect.expand(2.0));
        let mut label_rects: Vec<(NodeId, Rect)> = Vec::new();
        let bare = self.ws.graphs.get(&id).is_some_and(|g| g.bare);
        for k in kids {
            let (name, mut gate) = match (self.session.tree(w.sample).name(k), self.session.tree(w.sample).kind(k)) {
                (Ok(n), Ok(NodeKind::Gate(g))) => (n.to_string(), g.clone()),
                _ => continue,
            };
            // a gate is only drawn on the axes (and scales) it was made on
            if !gate_on_axes(&gate, w) {
                continue;
            }
            // while it is being dragged, show where it would land
            if let Some(p) = self.ws.graphs.get(&id).and_then(|g| g.edit.as_ref()).filter(|e| e.node == k).and_then(|e| e.preview.clone()) {
                gate = p;
            }
            // a quadrant being dragged: all of its sectors are drawn where the crosshair would land
            if let Some(q) = self.ws.graphs.get(&id).and_then(|g| g.quad_drag) {
                if matches!(gate.kind, GateKind::Quadrant(_)) && gate.xs.len() == 1 && (gate.xs[0], gate.ys[0]) == q.orig {
                    gate.xs[0] = q.now.0;
                    gate.ys[0] = q.now.1;
                }
            }
            let selected = self.session.selected == Some((w.sample, k));
            let owner = self.session.gate_owner(w.sample, k);
            let own_tint = owner.as_ref().and_then(|o| o.color).map(|c| Color32::from_rgb(c[0], c[1], c[2]));
            let stroke = if bare {
                // thin and dark unless a colour was chosen; the chosen gate is thicker and has its handles
                let own = self.ws.gate_colors.get(&(w.sample, k)).map(|c| Color32::from_rgb(c[0], c[1], c[2])).or(own_tint);
                let ink = own.unwrap_or(if style.color == theme::GATE_RED { Color32::from_rgb(0x17, 0x19, 0x1C) } else { style.color });
                Stroke::new(if selected { style.width + 0.6 } else { style.width - 0.6 }, ink)
            } else {
                Stroke::new(if selected { style.width + 1.2 } else { style.width }, if selected { Color32::from_rgb(255, 214, 10) } else { self.ws.gate_colors.get(&(w.sample, k)).map_or(own_tint.unwrap_or(style.color), |c| Color32::from_rgb(c[0], c[1], c[2])) })
            };
            let anchor = draw_gate(&painter, map, &gate, stroke, w.kind == PlotKind::Histogram, style.fill);
            let middle = if bare { middle_of(map, &gate) } else { None };
            if selected && w.tool == Tool::Pointer {
                let y_mid = (map.range.y0 + map.range.y1) / 2.0;
                for (_, at) in gate_edit::handles(&gate, y_mid) {
                    let c = map.to_screen(at);
                    let r = Rect::from_center_size(c, egui::vec2(8.0, 8.0));
                    painter.rect_filled(r, 1.0, Color32::WHITE);
                    painter.rect_stroke(r, 1.0, Stroke::new(1.2_f32, Color32::from_rgb(40, 40, 40)));
                }
            }
            if style.confidence {
                if let (Some(a), Some(r)) = (anchor, self.ws.graphs.get(&id).and_then(|g| g.quality.as_ref()).and_then(|q| q.3.boundary_ratio(&gate))) {
                    let c = crate::gate_quality::confidence_colour(r);
                    let at = a + egui::vec2(-6.0, -9.0);
                    painter.circle(at, 4.5, Color32::from_rgb(c[0], c[1], c[2]), Stroke::new(1.0_f32, Color32::WHITE));
                }
            }
            if let (Some(o), Some(a)) = (&owner, anchor) {
                if o.edited {
                    // this sample has its own position of a shared gate: say so on the plot
                    let at = a + egui::vec2(3.0, -3.0 - 13.0 * (style.labels as u8 + style.freqs as u8 + 2 * style.medians as u8) as f32);
                    let text = "own position here";
                    let r = painter.text(at, Align2::LEFT_BOTTOM, text, FontId::proportional(10.5), Color32::TRANSPARENT);
                    label_rects.push((k, r.expand(2.0)));
                    painter.rect_filled(r.expand(2.0), 3.0, Color32::from_rgba_unmultiplied(255, 244, 214, 235));
                    painter.text(at, Align2::LEFT_BOTTOM, text, FontId::proportional(10.5), Color32::from_rgb(160, 80, 0));
                }
            }
            if style.labels || style.freqs || style.medians {
                if let Some(a) = anchor {
                    let count = self.session.count(w.sample, k);
                    let mut text = String::new();
                    if style.labels {
                        text.push_str(&name);
                    }
                    if style.freqs {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        let pct = 100.0 * count as f64 / parent_count as f64;
                        text.push_str(&if bare { format!("{pct:.1} %") } else { format!("{pct:.1}%  ({count})") });
                    }
                    if style.medians {
                        let mut chans = vec![w.x_chan.clone()];
                        if w.kind != PlotKind::Histogram {
                            chans.push(w.y_chan.clone());
                        }
                        for ch in chans {
                            let m = crate::stats_table::node_stat(&mut self.session, w.sample, k, crate::stats_table::Metric::Median, &ch);
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(&format!("Median {ch}: {}", m.map_or("–".to_string(), |v| format!("{v:.0}"))));
                        }
                    }
                    // in the Classic look they are rows of the samples table, and here they would hide the cells
                    for line in if bare { Vec::new() } else { self.gate_stat_lines(w.sample, k) } {
                        text.push('\n');
                        text.push_str(&line);
                    }
                    let off = self.session.tree(w.sample).path(k).ok().and_then(|p| self.session.label_offsets.get(&p).copied()).unwrap_or((0.0, 0.0));
                    let mut at = a + egui::vec2(3.0 + off.0 * map.rect.width(), -3.0 + off.1 * map.rect.height());
                    if bare {
                        // inside its gate, on a clear ground, so the outline stays free
                        let ink = Color32::from_rgb(0x17, 0x19, 0x1C);
                        let g = painter.layout_job({
                            let mut job = egui::text::LayoutJob::simple(text, FontId::proportional(11.0), ink, f32::INFINITY);
                            job.halign = egui::Align::Center;
                            job
                        });
                        let size = g.size();
                        let c = middle.unwrap_or(a + egui::vec2(size.x / 2.0 + 4.0, -size.y / 2.0)) + egui::vec2(off.0 * map.rect.width(), off.1 * map.rect.height());
                        let half = (size / 2.0 + egui::vec2(5.0, 3.0)).min(map.rect.size() / 2.0);
                        let c = Pos2::new(c.x.clamp(map.rect.left() + half.x, map.rect.right() - half.x), c.y.clamp(map.rect.top() + half.y, map.rect.bottom() - half.y));
                        let r = Rect::from_center_size(c, size);
                        painter.rect_filled(r.expand2(egui::vec2(3.0, 1.0)), 1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 196));
                        painter.galley(Pos2::new(c.x, r.top()), g, ink);
                        label_rects.push((k, r.expand(2.0)));
                        continue;
                    }
                    // never over an axis name; where the user put the label it stays
                    if off == (0.0, 0.0) {
                        let size = painter.layout_no_wrap(text.clone(), FontId::proportional(11.0), Color32::BLACK).size();
                        let r = Align2::LEFT_BOTTOM.anchor_size(at, size);
                        if let Some(t) = titles.iter().find(|t| t.intersects(r)) {
                            at.y = if t.center().y < map.rect.center().y { t.bottom() + 2.0 + size.y } else { t.top() - 2.0 };
                        }
                    }
                    let r = painter.text(at, Align2::LEFT_BOTTOM, text, FontId::proportional(11.0), Color32::from_rgb(120, 15, 15));
                    label_rects.push((k, r.expand(2.0)));
                }
            }
        }
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            g.label_rects = label_rects;
        }
    }
}

/// Is this gate drawn on exactly the window's current axes and scales?
pub(super) fn gate_on_axes(g: &Gate, w: &GraphWindow) -> bool {
    if matches!(g.kind, GateKind::Indexed(_)) {
        return false;
    }
    if g.x_chan != w.x_chan || g.x_scale != w.x_scale {
        return false;
    }
    match &g.y_chan {
        Some(y) => w.kind != PlotKind::Histogram && *y == w.y_chan && g.y_scale == w.y_scale,
        None => true,
    }
}

/// The histogram curve: filled strips (or bars) under the path, then the outline, in the style's colours.
fn draw_histogram(painter: &egui::Painter, map: &Mapper, c: &HistCurve, style: &PlotStyle) {
    let (r, n) = (map.rect, c.heights.len().max(1));
    let to = |xf: f64, h: f64| Pos2::new(r.left() + xf as f32 * r.width(), r.bottom() - h as f32 * r.height());
    if style.hist_style != HistStyle::Line {
        let fill = Color32::from_rgba_unmultiplied(style.hist_fill[0], style.hist_fill[1], style.hist_fill[2], style.hist_fill_alpha);
        for (i, h) in c.heights.iter().enumerate() {
            let (x0, x1) = (r.left() + i as f32 / n as f32 * r.width(), r.left() + (i + 1) as f32 / n as f32 * r.width());
            painter.rect_filled(Rect::from_min_max(Pos2::new(x0, r.bottom() - *h as f32 * r.height()), Pos2::new(x1 + 0.5, r.bottom())), 0.0, fill);
        }
    }
    let path: Vec<Pos2> = hist_path(c, style.hist_style).into_iter().map(|(xf, h)| to(xf, h)).collect();
    if path.len() > 1 {
        painter.add(egui::Shape::line(path, Stroke::new(1.4_f32, Color32::from_rgb(style.hist_line[0], style.hist_line[1], style.hist_line[2]))));
    }
}

/// Which axis labels to draw so none overlap: `items` are (position along the axis, text). Labels are taken in
/// order of closeness to the zero tick (or the first label when there is none), and one that would touch an
/// already kept label (within `gap` points) is dropped, so changing decades or zooming never prints numbers on top
/// of each other.
pub(super) fn declutter(p: &egui::Painter, items: &[(f32, String)], font: &FontId, horizontal: bool, zero: Option<usize>, gap: f32) -> Vec<bool> {
    let extent: Vec<f32> = items
        .iter()
        .map(|(_, t)| {
            if t.is_empty() {
                0.0
            } else {
                let g = p.layout_no_wrap(t.clone(), font.clone(), Color32::BLACK);
                if horizontal { g.size().x } else { g.size().y }
            }
        })
        .collect();
    let origin = zero.map_or_else(|| items.iter().find(|i| !i.1.is_empty()).map_or(0.0, |i| i.0), |z| items[z].0);
    let mut order: Vec<usize> = (0..items.len()).filter(|&i| !items[i].1.is_empty()).collect();
    order.sort_by(|&a, &b| (items[a].0 - origin).abs().partial_cmp(&(items[b].0 - origin).abs()).unwrap_or(std::cmp::Ordering::Equal));
    let mut keep = vec![false; items.len()];
    let mut taken: Vec<(f32, f32)> = Vec::new();
    for i in order {
        let (lo, hi) = (items[i].0 - extent[i] / 2.0 - gap / 2.0, items[i].0 + extent[i] / 2.0 + gap / 2.0);
        if taken.iter().all(|&(a, b)| hi <= a || lo >= b) {
            taken.push((lo, hi));
            keep[i] = true;
        }
    }
    keep
}

#[allow(clippy::too_many_arguments)]
fn draw_axes(p: &egui::Painter, map: &Mapper, w: &GraphWindow, hist: bool, curve: Option<&HistCurve>, st: &PlotStyle, x_title: &str, y_title: &str) -> (Rect, Option<Rect>) {
    let (show_grid, sci) = (st.grid, st.sci);
    let lab = |l: &str| if sci { crate::axis::sci_label(l) } else { l.to_string() };
    let axis = Stroke::new(1.0_f32, Color32::from_gray(150));
    let grid = Stroke::new(if show_grid { 0.5_f32 } else { 0.0 }, if show_grid { Color32::from_gray(228) } else { Color32::TRANSPARENT });
    let text = theme::text();
    let r = map.rect;
    let font = FontId::proportional(10.5);
    let xticks = ticks(&w.x_scale, map.range.x0, map.range.x1);
    let xlabels: Vec<(f32, String)> = xticks.iter().map(|t| (map.to_screen((t.pos, map.range.y0)).x, if t.major { lab(&t.label) } else { String::new() })).collect();
    let xshow = declutter(p, &xlabels, &font, true, xticks.iter().position(|t| t.major && t.label == "0"), 6.0);
    for (ti, t) in xticks.iter().enumerate() {
        let x = map.to_screen((t.pos, map.range.y0)).x;
        if t.major {
            p.line_segment([Pos2::new(x, r.top()), Pos2::new(x, r.bottom())], grid);
            p.line_segment([Pos2::new(x, r.bottom()), Pos2::new(x, r.bottom() + 5.0)], axis);
            if xshow[ti] {
                p.text(Pos2::new(x, r.bottom() + 7.0), Align2::CENTER_TOP, &xlabels[ti].1, font.clone(), text);
            }
        } else {
            p.line_segment([Pos2::new(x, r.bottom()), Pos2::new(x, r.bottom() + 2.5)], axis);
        }
    }
    if !hist {
        let yticks = ticks(&w.y_scale, map.range.y0, map.range.y1);
        let ylabels: Vec<(f32, String)> = yticks.iter().map(|t| (map.to_screen((map.range.x0, t.pos)).y, if t.major { lab(&t.label) } else { String::new() })).collect();
        let yshow = declutter(p, &ylabels, &font, false, yticks.iter().position(|t| t.major && t.label == "0"), 2.0);
        for (ti, t) in yticks.iter().enumerate() {
            let y = map.to_screen((map.range.x0, t.pos)).y;
            if t.major {
                p.line_segment([Pos2::new(r.left(), y), Pos2::new(r.right(), y)], grid);
                p.line_segment([Pos2::new(r.left() - 5.0, y), Pos2::new(r.left(), y)], axis);
                if yshow[ti] {
                    p.text(Pos2::new(r.left() - 8.0, y), Align2::RIGHT_CENTER, &ylabels[ti].1, font.clone(), text);
                }
            } else {
                p.line_segment([Pos2::new(r.left() - 2.5, y), Pos2::new(r.left(), y)], axis);
            }
        }
    } else {
        if let Some(c) = curve {
            for (frac, label) in hist_ticks(c) {
                let y = r.bottom() - frac as f32 * r.height();
                p.line_segment([Pos2::new(r.left(), y), Pos2::new(r.right(), y)], grid);
                p.line_segment([Pos2::new(r.left() - 5.0, y), Pos2::new(r.left(), y)], axis);
                p.text(Pos2::new(r.left() - 8.0, y), Align2::RIGHT_CENTER, lab(&label), FontId::proportional(10.5), text);
            }
            p.text(Pos2::new(r.left() + 4.0, r.top() + 3.0), Align2::LEFT_TOP, c.y_label, FontId::proportional(11.5), Color32::from_gray(60));
        }
    }
    p.rect_stroke(r, 0.0, axis);
    let x = p.text(Pos2::new(r.center().x, r.bottom() + 20.0), Align2::CENTER_TOP, x_title, FontId::proportional(11.5), text);
    let y = (!hist).then(|| p.text(Pos2::new(r.left() + 4.0, r.top() + 3.0), Align2::LEFT_TOP, y_title, FontId::proportional(11.5), Color32::from_gray(60)));
    (x, y)
}

/// The middle of the part of a gate that is in view. A range's label stands high, off the bulk of its cells.
fn middle_of(map: &Mapper, g: &Gate) -> Option<Pos2> {
    let ends = |v: &[f64]| (v.iter().cloned().fold(f64::INFINITY, f64::min), v.iter().cloned().fold(f64::NEG_INFINITY, f64::max));
    let (x, y) = (ends(&g.xs), ends(&g.ys));
    match &g.kind {
        GateKind::Interval | GateKind::Percentile { .. } | GateKind::Tethered { .. } => {
            let r = Rect::from_x_y_ranges(map.to_screen((x.0, map.range.y0)).x..=map.to_screen((x.1, map.range.y0)).x, map.rect.y_range()).intersect(map.rect);
            (r.width() > 0.0).then(|| Pos2::new(r.center().x, r.top() + r.height() * 0.14))
        }
        GateKind::Rectangle | GateKind::Polygon | GateKind::Ellipse => {
            let r = Rect::from_two_pos(map.to_screen((x.0, y.0)), map.to_screen((x.1, y.1))).intersect(map.rect);
            r.is_positive().then(|| r.center())
        }
        _ => None,
    }
}

/// Draw a gate; returns a good anchor for its label.
fn draw_gate(p: &egui::Painter, map: &Mapper, g: &Gate, stroke: Stroke, hist: bool, fill: bool) -> Option<Pos2> {
    let lo = |v: &[f64]| v.iter().cloned().fold(f64::INFINITY, f64::min);
    let hi = |v: &[f64]| v.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let tint = Color32::from_rgba_unmultiplied(stroke.color.r(), stroke.color.g(), stroke.color.b(), 28);
    match &g.kind {
        GateKind::Rectangle => {
            let (a, b) = (map.to_screen((lo(&g.xs), lo(&g.ys))), map.to_screen((hi(&g.xs), hi(&g.ys))));
            let r = Rect::from_two_pos(a, b);
            if fill {
                p.rect_filled(r, 0.0, tint);
            }
            p.rect_stroke(r, 0.0, stroke);
            Some(r.left_top())
        }
        GateKind::CurlyQuad(q) => {
            let c = map.to_screen((g.xs[0], g.ys[0]));
            let (r, t) = (map.rect, stroke);
            // straight below and left of the centre; the arms above and to the right bend with sqrt(signal)
            p.line_segment([c, Pos2::new(c.x, r.bottom())], t);
            p.line_segment([Pos2::new(r.left(), c.y), c], t);
            if let Some((up, right)) = g.curly_arms(map.range.x1, map.range.y1, 64) {
                for arm in [up, right] {
                    p.add(egui::Shape::line(arm.iter().map(|&q| map.to_screen(q)).collect(), t));
                }
            }
            use sf_gating::Quad;
            Some(match q {
                Quad::Q1 => Pos2::new(r.right() - 60.0, r.top() + 26.0),
                Quad::Q2 => Pos2::new(r.left() + 6.0, r.top() + 26.0),
                Quad::Q3 => Pos2::new(r.left() + 6.0, r.bottom() - 4.0),
                Quad::Q4 => Pos2::new(r.right() - 60.0, r.bottom() - 4.0),
            })
        }
        GateKind::Interval | GateKind::Percentile { .. } | GateKind::Tethered { .. } => {
            let (a, b) = (map.to_screen((lo(&g.xs), map.range.y0)), map.to_screen((hi(&g.xs), map.range.y1)));
            if fill || hist {
                p.rect_filled(Rect::from_min_max(Pos2::new(a.x, map.rect.top()), Pos2::new(b.x, map.rect.bottom())), 0.0, tint);
            }
            p.line_segment([Pos2::new(a.x, map.rect.top()), Pos2::new(a.x, map.rect.bottom())], stroke);
            p.line_segment([Pos2::new(b.x, map.rect.top()), Pos2::new(b.x, map.rect.bottom())], stroke);
            Some(Pos2::new(a.x, map.rect.top() + 14.0))
        }
        GateKind::Ellipse => {
            let (cx, cy) = ((lo(&g.xs) + hi(&g.xs)) / 2.0, (lo(&g.ys) + hi(&g.ys)) / 2.0);
            let (rx, ry) = ((hi(&g.xs) - lo(&g.xs)) / 2.0, (hi(&g.ys) - lo(&g.ys)) / 2.0);
            let (c, s) = (g.angle.cos(), g.angle.sin());
            let pts: Vec<Pos2> = (0..72)
                .map(|k| {
                    let t = k as f64 * std::f64::consts::TAU / 72.0;
                    let (ex, ey) = (rx * t.cos(), ry * t.sin());
                    map.to_screen((cx + ex * c - ey * s, cy + ex * s + ey * c))
                })
                .collect();
            if fill {
                p.add(egui::Shape::convex_polygon(pts.clone(), tint, Stroke::NONE));
            }
            p.add(egui::Shape::closed_line(pts.clone(), stroke));
            pts.iter().min_by(|a, b| a.y.total_cmp(&b.y)).copied()
        }
        GateKind::Polygon => {
            let pts: Vec<Pos2> = g.xs.iter().zip(&g.ys).map(|(&x, &y)| map.to_screen((x, y))).collect();
            p.add(egui::Shape::closed_line(pts.clone(), stroke));
            pts.iter().min_by(|a, b| a.y.total_cmp(&b.y)).copied()
        }
        GateKind::Quadrant(q) => {
            let c = map.to_screen((g.xs[0], g.ys[0]));
            let (r, t) = (map.rect, stroke);
            p.line_segment([Pos2::new(c.x, r.top()), Pos2::new(c.x, r.bottom())], t);
            p.line_segment([Pos2::new(r.left(), c.y), Pos2::new(r.right(), c.y)], t);
            use sf_gating::Quad;
            Some(match q {
                Quad::Q1 => Pos2::new(c.x + 6.0, r.top() + 26.0),
                Quad::Q2 => Pos2::new(r.left() + 6.0, r.top() + 26.0),
                Quad::Q3 => Pos2::new(r.left() + 6.0, r.bottom() - 4.0),
                Quad::Q4 => Pos2::new(c.x + 6.0, r.bottom() - 4.0),
            })
        }
        GateKind::Indexed(_) => None,
    }
}

fn draw_in_progress(p: &egui::Painter, map: &Mapper, d: &Drawing, tool: Tool) {
    let stroke = Stroke::new(1.5_f32, Color32::from_rgb(10, 124, 255));
    let pts = d.points();
    match tool {
        Tool::Lasso if pts.len() >= 2 => {
            p.add(egui::Shape::line(pts.iter().map(|&q| map.to_screen(q)).collect(), stroke));
        }
        Tool::Polygon => {
            let mut s: Vec<Pos2> = pts.iter().map(|&q| map.to_screen(q)).collect();
            if let Some(h) = d.hover().filter(|_| !pts.is_empty()) {
                s.push(map.to_screen(h));
            }
            if s.len() >= 2 {
                p.add(egui::Shape::line(s.clone(), stroke));
            }
            for q in s {
                p.circle_filled(q, 2.5, stroke.color);
            }
        }
        Tool::Rectangle | Tool::Ellipse | Tool::Interval if pts.len() == 2 => {
            let (a, b) = (map.to_screen(pts[0]), map.to_screen(pts[1]));
            match tool {
                Tool::Rectangle => {
                    p.rect_stroke(Rect::from_two_pos(a, b), 0.0, stroke);
                }
                Tool::Interval => {
                    p.line_segment([Pos2::new(a.x, map.rect.top()), Pos2::new(a.x, map.rect.bottom())], stroke);
                    p.line_segment([Pos2::new(b.x, map.rect.top()), Pos2::new(b.x, map.rect.bottom())], stroke);
                }
                _ => {
                    let r = Rect::from_two_pos(a, b);
                    let pts: Vec<Pos2> = (0..72)
                        .map(|k| {
                            let t = k as f32 * std::f32::consts::TAU / 72.0;
                            r.center() + egui::vec2(r.width() / 2.0 * t.cos(), r.height() / 2.0 * t.sin())
                        })
                        .collect();
                    p.add(egui::Shape::closed_line(pts, stroke));
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod nan_tests {
    use super::*;

    #[test]
    fn intercept_shares_put_events_without_a_position_on_neither_side() {
        let mut app = App::new();
        // one event in each quadrant around (10, 10), plus 4 with no position (events not on the map)
        let ev: Vec<f32> = vec![5.0, 15.0, 15.0, 15.0, 5.0, 5.0, 15.0, 5.0, f32::NAN, f32::NAN, f32::NAN, f32::NAN, f32::NAN, f32::NAN, f32::NAN, f32::NAN];
        app.session.add_sample(crate::sample::LoadedSample::synthetic("m.fcs", &["Map-1", "Map-2"], vec![100.0, 100.0], ev));
        let id = app.session.open_population(0, GateTree::ROOT).unwrap();
        let w = {
            let w = app.session.window_mut(id).unwrap();
            (w.x_chan, w.y_chan, w.x_scale, w.y_scale, w.kind) = ("Map-1".into(), "Map-2".into(), ScaleSpec::Identity, ScaleSpec::Identity, PlotKind::Dot);
            w.clone()
        };
        let pts = app.session.window_points(id).unwrap();
        assert_eq!(pts.len(), 8);
        let mut g = GraphUi::default();
        g.pts = Some((1, pts));
        g.intercept = Some((10.0, 10.0));
        app.ws.graphs.insert(id, g);
        let sh = app.intercept_shares(id, &w).unwrap();
        assert_eq!(sh, vec![12.5, 12.5, 12.5, 12.5], "each quadrant holds 1 of the 8 events (% of parent, as its gate would); the 4 without a position are in none");
        let mut hw = w.clone();
        hw.kind = PlotKind::Histogram;
        assert_eq!(app.intercept_shares(id, &hw).unwrap(), vec![25.0, 25.0]);
    }
}

/// Start of a panel inside a graph: put back the clip of the Ui the graph sits in (egui's panels replace it with
/// their own rectangle) and paint the panel's fill under that clip. A panel frame's own fill is painted before its
/// contents can restore the clip, so in a scrolled tile it covered the toolbar and the tabs.
fn clip_fill(ui: &mut egui::Ui, outer: Rect, fill: Color32, margin: egui::Vec2) {
    ui.set_clip_rect(ui.clip_rect().intersect(outer));
    ui.painter().rect_filled(ui.max_rect().expand2(margin), 0.0, fill);
}
