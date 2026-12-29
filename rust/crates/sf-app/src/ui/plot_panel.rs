//! The plot of an analysis screen (cell cycle, proliferation, apoptosis, kinetics, dose response…), drawn as the
//! graphs of the Workstation are: a white field, their histogram, their ticks and axis titles. Its right edge, its
//! bottom edge and its corner drag it to any size, and its button takes it out into a window of its own, which stays
//! open while other screens are used.

use super::icons::{self, Icon};
use super::picture::{self, Ask, What};
use super::{theme, App};
use crate::axis::{self, Tick};
use crate::density::{hist_path, HistCurve, HistStyle, HistY, PlotStyle};
use eframe::egui::{self, Align, Align2, Color32, CursorIcon, FontId, Layout, Pos2, Rect, RichText, Sense, Shape, Stroke, Vec2, ViewportId};
use sf_core::scale::ScaleSpec;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// What is drawn on the white field, in both themes.
pub(super) const INK: Color32 = Color32::from_gray(55);
pub(super) const INK_SOFT: Color32 = Color32::from_gray(150);
pub(super) const GRID: Color32 = Color32::from_gray(228);
/// One curve or the points that matter, and what is recommended.
pub(super) const LINE: Color32 = Color32::from_rgb(0, 100, 160);
pub(super) const GOOD: Color32 = Color32::from_rgb(0x2E, 0x7D, 0x32);
const AXIS: Color32 = Color32::from_gray(150);

/// The smallest a plot can be dragged to, and the largest height.
const LEAST: Vec2 = Vec2::new(260.0, 200.0);
const TALLEST: f32 = 1600.0;

type Draw = Arc<dyn Fn(&mut egui::Ui, Rect) + Send + Sync>;

#[derive(Clone)]
struct Out {
    title: String,
    size: Vec2,
    draw: Draw,
}

/// The plots that are in windows of their own, by key: each keeps what it draws, so it stays when its screen is left.
type Outs = Arc<Mutex<BTreeMap<String, Out>>>;

fn outs(ctx: &egui::Context) -> Outs {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Outs>(egui::Id::new("plots in windows")).clone())
}

fn size_id(key: &str) -> egui::Id {
    egui::Id::new(("plot size", key))
}

fn vid(key: &str) -> ViewportId {
    ViewportId::from_hash_of(("plot window", key))
}

/// The size the plot `key` has: as dragged, else `size`; never wider than the room there is.
fn size_of(ui: &egui::Ui, key: &str, size: Vec2) -> Vec2 {
    let s = ui.data(|d| d.get_temp::<Vec2>(size_id(key))).unwrap_or(size);
    Vec2::new(s.x.min(ui.available_width()).max(LEAST.x), s.y.clamp(LEAST.y, TALLEST))
}

/// Room for something that can be dragged to size; [`grips`] is called with the same rectangle once it is drawn.
pub(super) fn room(ui: &mut egui::Ui, key: &str, size: Vec2) -> Rect {
    let s = size_of(ui, key, size);
    ui.allocate_exact_size(s, Sense::hover()).0
}

/// The edges and the corner that resize it. Two clicks on the corner give the first size back.
pub(super) fn grips(ui: &mut egui::Ui, key: &str, rect: Rect) {
    let widest = (ui.max_rect().right() - rect.left()).max(LEAST.x);
    let zones = [
        ("right", Rect::from_min_max(Pos2::new(rect.right() - 5.0, rect.top()), Pos2::new(rect.right() + 3.0, rect.bottom() - 14.0)), Vec2::new(1.0, 0.0), CursorIcon::ResizeHorizontal),
        ("bottom", Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - 5.0), Pos2::new(rect.right() - 14.0, rect.bottom() + 3.0)), Vec2::new(0.0, 1.0), CursorIcon::ResizeVertical),
        ("corner", Rect::from_min_max(rect.max - Vec2::splat(14.0), rect.max + Vec2::splat(3.0)), Vec2::new(1.0, 1.0), CursorIcon::ResizeNwSe),
    ];
    let mut hot = false;
    for (name, zone, way, cursor) in zones {
        let resp = ui.interact(zone, egui::Id::new(("plot grip", key, name)), Sense::click_and_drag());
        if resp.dragged() {
            let to = rect.size() + resp.drag_delta() * way;
            let to = Vec2::new(to.x.clamp(LEAST.x, widest), to.y.clamp(LEAST.y, TALLEST));
            ui.data_mut(|d| d.insert_temp(size_id(key), to));
        }
        if name == "corner" && resp.double_clicked() {
            ui.data_mut(|d| d.remove::<Vec2>(size_id(key)));
        }
        hot |= resp.hovered() || resp.dragged();
        resp.on_hover_and_drag_cursor(cursor);
    }
    let c = if hot { theme::accent() } else { theme::muted() };
    for k in [4.0, 8.0, 12.0] {
        ui.painter().line_segment([Pos2::new(rect.right() - k, rect.bottom() - 1.0), Pos2::new(rect.right() - 1.0, rect.bottom() - k)], Stroke::new(1.0_f32, c));
    }
}

/// Copy and Save for the plot `key`, and the format its copies have.
fn picture_buttons(ui: &mut egui::Ui, key: &str) {
    if icons::button(ui, Icon::Save, 22.0, false, "Export this plot: PNG, TIFF, WebP, PDF or SVG at any size and resolution").clicked() {
        picture::ask(ui.ctx(), Ask::Export(key.to_string()));
    }
    picture::format_menu(ui);
    if icons::button(ui, Icon::Copy, 22.0, false, "Copy this plot (or click it and press Ctrl+C)").clicked() {
        picture::ask(ui.ctx(), Ask::Copy(key.to_string()));
    }
}

/// One plot of a screen. `key` names it (its size and its window belong to the key), `size` is what it opens at, and
/// `draw` paints it into the rectangle it is given; it owns what it shows.
pub(super) fn show(ui: &mut egui::Ui, key: &str, title: &str, size: [f32; 2], draw: impl Fn(&mut egui::Ui, Rect) + Send + Sync + 'static) {
    let list = outs(ui.ctx());
    let mut held = list.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(o) = held.get_mut(key) {
        // what the window shows follows the screen
        (o.title, o.draw) = (title.to_string(), Arc::new(draw));
        let mut back = false;
        ui.horizontal(|ui| {
            theme::caption(ui, "This plot is in a window of its own.");
            back = ui.small_button("Put it back").clicked();
        });
        if back {
            held.remove(key);
        }
        return;
    }
    let s = size_of(ui, key, size.into());
    let (head, _) = ui.allocate_exact_size(Vec2::new(s.x, 24.0), Sense::hover());
    let rect = room(ui, key, size.into());
    let out;
    // a child of its own: allocated here it would take the place back to the header, and what follows would lie on the plot
    {
        let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(head).layout(Layout::right_to_left(Align::Center)));
        ui.spacing_mut().item_spacing.x = 2.0;
        out = icons::button(ui, Icon::Detach, 22.0, false, "Open this plot in a window of its own").clicked();
        picture_buttons(ui, key);
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(RichText::new(title).size(11.5).color(theme::muted())).truncate()).on_hover_text(title));
    }
    #[cfg(test)]
    let out = ui.data_mut(|d| d.remove_temp::<bool>(egui::Id::new(("take out", key)))).is_some() || out;
    #[cfg(test)]
    ui.data_mut(|d| {
        d.insert_temp(egui::Id::new(("last rect", key)), rect);
        d.insert_temp(egui::Id::new("drawing"), key.to_string());
    });
    let from = picture::start(ui);
    draw(ui, rect);
    picture::mark(ui, key, title, rect, from, What::Shown, true);
    grips(ui, key, rect);
    #[cfg(test)]
    ui.data_mut(|d| d.insert_temp(egui::Id::new(("next at", key)), ui.cursor().top()));
    if out {
        held.insert(key.to_string(), Out { title: title.to_string(), size: s, draw: Arc::new(draw) });
    }
}

/// Whether the plot `key` is in a window of its own.
#[cfg(test)]
pub(super) fn is_out(ctx: &egui::Context, key: &str) -> bool {
    outs(ctx).lock().unwrap().contains_key(key)
}

#[cfg(test)]
pub(super) fn last_rect(ctx: &egui::Context, key: &str) -> Option<Rect> {
    ctx.data(|d| d.get_temp(egui::Id::new(("last rect", key))))
}

#[cfg(test)]
pub(super) fn last_field(ctx: &egui::Context, key: &str) -> Option<Frame> {
    ctx.data(|d| d.get_temp(egui::Id::new(("last field", key.to_string()))))
}

/// Press the plot's window button at the next frame.
#[cfg(test)]
pub(super) fn take_out(ctx: &egui::Context, key: &str) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(("take out", key)), true));
}

impl App {
    /// The plots in windows of their own, drawn whatever screen is open. They close with the samples.
    pub(super) fn plot_windows(&mut self, ctx: &egui::Context) {
        let list = outs(ctx);
        let now: Vec<(String, Out)> = {
            let mut held = list.lock().unwrap_or_else(|e| e.into_inner());
            if self.session.samples().is_empty() {
                held.clear();
            }
            held.iter().map(|(k, o)| (k.clone(), o.clone())).collect()
        };
        let mut closed = Vec::new();
        for (key, o) in now {
            let body = |ui: &mut egui::Ui| {
                let all = ui.available_rect_before_wrap();
                let rect = Rect::from_min_max(Pos2::new(all.left(), all.top() + 26.0), all.max);
                picture_buttons(&mut ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(all.min, Vec2::new(all.width(), 24.0))).layout(Layout::right_to_left(Align::Center))), &key);
                ui.allocate_rect(rect, Sense::hover());
                let from = picture::start(ui);
                (o.draw)(ui, rect);
                picture::mark(ui, key.as_str(), o.title.as_str(), rect, from, What::Shown, true);
            };
            if ctx.embed_viewports() {
                let mut open = true;
                super::windows::not_a_dialog(ctx, egui::Id::new(("plot window", &key)));
                egui::Window::new(&o.title).id(egui::Id::new(("plot window", &key))).default_size(o.size).min_size(LEAST).open(&mut open).show(ctx, body);
                if !open {
                    closed.push(key);
                }
                continue;
            }
            let v = vid(&key);
            let shut = ctx.show_viewport_immediate(v, super::windows::builder(&o.title, o.size + Vec2::new(16.0, 42.0), [LEAST.x, LEAST.y]), |ctx, _| {
                egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::bg()).inner_margin(egui::Margin::same(8.0))).show(ctx, body);
                let was = std::mem::replace(&mut self.own.here, v);
                self.picture_frame(ctx);
                self.own_picture(ctx, v);
                self.own.here = was;
                ctx.input(|i| i.viewport().close_requested())
            });
            if shut {
                closed.push(key);
            }
        }
        let mut held = list.lock().unwrap_or_else(|e| e.into_inner());
        for k in closed {
            held.remove(&k);
        }
    }
}

// ---- drawing ------------------------------------------------------------------------------------------------------

/// How the positions along an axis stand for data values.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Along {
    Linear,
    /// Positions are `asinh(value / cofactor)`.
    Arcsinh(f64),
    /// Positions are `log10(value)`.
    Log10,
    /// No ticks: the plot writes its own.
    Bare,
}

impl Along {
    fn ticks(self, a: f64, b: f64) -> Vec<Tick> {
        let decades = |to: &dyn Fn(f64) -> f64, from: i32, upto: i32, both: bool| {
            let mut out = Vec::new();
            for k in from..=upto {
                for m in 1..=9 {
                    let v = m as f64 * 10f64.powi(k);
                    for v in if both { vec![v, -v] } else { vec![v] } {
                        let pos = to(v);
                        if pos >= a && pos <= b {
                            out.push(Tick { pos, label: axis::format_raw(v), major: m == 1 });
                        }
                    }
                }
            }
            out
        };
        match self {
            Along::Linear => axis::ticks(&ScaleSpec::Identity, a, b),
            Along::Arcsinh(c) if c > 0.0 => {
                let mut t = decades(&|v| (v / c).asinh(), c.log10().floor() as i32, 7, true);
                if a <= 0.0 && b >= 0.0 {
                    t.push(Tick { pos: 0.0, label: "0".into(), major: true });
                }
                t
            }
            Along::Arcsinh(_) => axis::ticks(&ScaleSpec::Identity, a, b),
            Along::Log10 => {
                let mut t = decades(&|v: f64| v.log10(), a.floor() as i32, b.ceil() as i32, false);
                // with few decades in view, 2 and 5 are written too
                if t.iter().filter(|t| t.major).count() < 3 {
                    for t in &mut t {
                        let lead = 10f64.powf(t.pos - (t.pos + 1e-9).floor()).round() as i32;
                        t.major |= lead == 2 || lead == 5;
                    }
                }
                t
            }
            Along::Bare => Vec::new(),
        }
    }
}

/// Data-to-screen mapping for one plot, with the margins the graphs keep for their numbers and titles.
#[derive(Clone)]
pub(super) struct Frame {
    pub(super) rect: Rect,
    pub(super) x0: f64,
    pub(super) x1: f64,
    pub(super) y0: f64,
    pub(super) y1: f64,
    pub(super) x: Along,
    pub(super) y: Along,
    /// The name under the x axis, and the one in the field's upper left corner.
    pub(super) titles: (String, String),
}

impl Frame {
    pub(super) fn new(outer: Rect, x0: f64, x1: f64, y0: f64, y1: f64) -> Frame {
        Frame { rect: Rect::from_min_max(Pos2::new(outer.left() + 52.0, outer.top() + 8.0), Pos2::new(outer.right() - 14.0, outer.bottom() - 38.0)), x0, x1, y0, y1, x: Along::Linear, y: Along::Linear, titles: Default::default() }
    }
    pub(super) fn titled(mut self, x: impl Into<String>, y: impl Into<String>) -> Frame {
        self.titles = (x.into(), y.into());
        self
    }
    /// The data position of a screen point (the inverse of [`Frame::to_screen`]).
    pub(super) fn to_data(&self, p: Pos2) -> (f64, f64) {
        let fx = ((p.x - self.rect.left()) / self.rect.width()) as f64;
        let fy = ((self.rect.bottom() - p.y) / self.rect.height()) as f64;
        (self.x0 + fx * (self.x1 - self.x0), self.y0 + fy * (self.y1 - self.y0))
    }
    pub(super) fn to_screen(&self, x: f64, y: f64) -> Pos2 {
        let fx = ((x - self.x0) / (self.x1 - self.x0)) as f32;
        let fy = ((y - self.y0) / (self.y1 - self.y0)) as f32;
        Pos2::new(self.rect.left() + fx * self.rect.width(), self.rect.bottom() - fy * self.rect.height())
    }
    /// A number (or name) under the x axis at `x`, for an axis that writes its own.
    pub(super) fn x_label(&self, ui: &egui::Ui, x: f64, text: &str) {
        let s = self.to_screen(x, self.y0);
        ui.painter().line_segment([Pos2::new(s.x, self.rect.bottom()), Pos2::new(s.x, self.rect.bottom() + 5.0)], Stroke::new(1.0_f32, AXIS));
        ui.painter().text(Pos2::new(s.x, self.rect.bottom() + 7.0), Align2::CENTER_TOP, text, FontId::proportional(10.5), theme::text());
    }
    /// The white field, the numbers and the titles: first, under everything else.
    pub(super) fn draw_axes(&self, ui: &egui::Ui) {
        #[cfg(test)]
        ui.data_mut(|d| {
            let key: String = d.get_temp(egui::Id::new("drawing")).unwrap_or_default();
            d.insert_temp(egui::Id::new(("last field", key)), self.clone());
        });
        let p = ui.painter();
        let (r, font) = (self.rect, FontId::proportional(10.5));
        let (grid, axis, text) = (Stroke::new(0.5_f32, GRID), Stroke::new(1.0_f32, AXIS), theme::text());
        p.rect_filled(r, 0.0, Color32::WHITE);
        for (across, along, a, b) in [(true, self.x, self.x0, self.x1), (false, self.y, self.y0, self.y1)] {
            let ticks = along.ticks(a, b);
            let at = |v: f64| if across { self.to_screen(v, self.y0).x } else { self.to_screen(self.x0, v).y };
            let labels: Vec<(f32, String)> = ticks.iter().map(|t| (at(t.pos), if t.major { t.label.clone() } else { String::new() })).collect();
            let keep = super::graph::declutter(p, &labels, &font, across, ticks.iter().position(|t| t.major && t.label == "0"), if across { 6.0 } else { 2.0 });
            for (i, t) in ticks.iter().enumerate() {
                let v = labels[i].0;
                let len = if t.major { 5.0 } else { 2.5 };
                if across {
                    if t.major {
                        p.line_segment([Pos2::new(v, r.top()), Pos2::new(v, r.bottom())], grid);
                    }
                    p.line_segment([Pos2::new(v, r.bottom()), Pos2::new(v, r.bottom() + len)], axis);
                    if keep[i] {
                        p.text(Pos2::new(v, r.bottom() + 7.0), Align2::CENTER_TOP, &labels[i].1, font.clone(), text);
                    }
                } else {
                    if t.major {
                        p.line_segment([Pos2::new(r.left(), v), Pos2::new(r.right(), v)], grid);
                    }
                    p.line_segment([Pos2::new(r.left() - len, v), Pos2::new(r.left(), v)], axis);
                    if keep[i] {
                        p.text(Pos2::new(r.left() - 8.0, v), Align2::RIGHT_CENTER, &labels[i].1, font.clone(), text);
                    }
                }
            }
        }
        p.rect_stroke(r, 0.0, axis);
        p.text(Pos2::new(r.center().x, r.bottom() + 22.0), Align2::CENTER_TOP, &self.titles.0, FontId::proportional(11.5), text);
        p.text(Pos2::new(r.left() + 4.0, r.top() + 3.0), Align2::LEFT_TOP, &self.titles.1, FontId::proportional(11.5), Color32::from_gray(60));
    }
    /// Counts per bin, drawn as the graphs draw a histogram.
    pub(super) fn histogram(&self, ui: &egui::Ui, x: &[f64], y: &[f64]) {
        if x.len() < 2 {
            return;
        }
        let st = PlotStyle::default();
        let p = ui.painter_at(self.rect);
        let half = (x[1] - x[0]) / 2.0;
        let fill = Color32::from_rgba_unmultiplied(st.hist_fill[0], st.hist_fill[1], st.hist_fill[2], st.hist_fill_alpha);
        // one mesh for all bins: side by side as rectangles, their soft edges show as bright lines
        let mut bars = egui::Mesh::default();
        for (xv, yv) in x.iter().zip(y) {
            bars.add_colored_rect(Rect::from_min_max(self.to_screen(xv - half, *yv), self.to_screen(xv + half, self.y0)), fill);
        }
        p.add(Shape::mesh(bars));
        let top = self.y1 - self.y0;
        let c = HistCurve { heights: y.iter().map(|v| v / top).collect(), scale: 1.0, axis_max: top, y_label: HistY::Count.label(), percent: false, total: 0.0 };
        let (lo, wide) = (x[0] - half, x[x.len() - 1] - x[0] + 2.0 * half);
        let path: Vec<Pos2> = hist_path(&c, HistStyle::Bars).into_iter().map(|(f, h)| self.to_screen(lo + f * wide, self.y0 + h * top)).collect();
        p.add(Shape::line(path, Stroke::new(1.2_f32, Color32::from_rgb(st.hist_line[0], st.hist_line[1], st.hist_line[2]))));
    }
    pub(super) fn line(&self, ui: &egui::Ui, x: &[f64], y: &[f64], colour: Color32, width: f32) {
        let pts: Vec<Pos2> = x.iter().zip(y).map(|(a, b)| self.to_screen(*a, *b)).collect();
        ui.painter_at(self.rect).add(Shape::line(pts, Stroke::new(width, colour)));
    }
    pub(super) fn vline(&self, ui: &egui::Ui, x: f64, colour: Color32, label: &str) {
        if x < self.x0 || x > self.x1 {
            return;
        }
        let (a, b) = (self.to_screen(x, self.y0), self.to_screen(x, self.y1));
        let p = ui.painter_at(self.rect);
        p.line_segment([a, b], Stroke::new(1.0_f32, colour));
        if !label.is_empty() {
            // on the side of the line that has room for it
            let g = p.layout_no_wrap(label.to_string(), FontId::proportional(10.5), colour);
            let left = if a.x + 3.0 + g.size().x > self.rect.right() { a.x - 3.0 - g.size().x } else { a.x + 3.0 };
            p.galley(Pos2::new(left, self.rect.top() + 2.0), g, colour);
        }
    }
    pub(super) fn hline(&self, ui: &egui::Ui, y: f64, colour: Color32) {
        if y < self.y0 || y > self.y1 {
            return;
        }
        let (a, b) = (self.to_screen(self.x0, y), self.to_screen(self.x1, y));
        ui.painter_at(self.rect).line_segment([a, b], Stroke::new(1.0_f32, colour));
    }
    /// A part of the plot named as the graphs name a gate: its name and its share, inside `a..b` at the top. Left out
    /// where it would run into its neighbour (the table under the plot has every number).
    pub(super) fn part(&self, ui: &egui::Ui, a: f64, b: f64, name: &str, pct: f64) {
        let (a, b) = (self.to_screen(a.max(self.x0), 0.0).x, self.to_screen(b.min(self.x1), 0.0).x);
        let p = ui.painter_at(self.rect);
        for text in [format!("{name}\n{pct:.1}%"), format!("{pct:.1}%")] {
            let g = p.layout_job({
                let mut j = egui::text::LayoutJob::simple(text, FontId::proportional(12.0), INK, f32::INFINITY);
                j.halign = Align::Center;
                j
            });
            if b - a > g.size().x + 6.0 {
                let at = Pos2::new((a + b) / 2.0, self.rect.top() + 18.0);
                p.rect_filled(Rect::from_center_size(Pos2::new(at.x, at.y + g.size().y / 2.0), g.size() + Vec2::new(6.0, 2.0)), 2.0, Color32::from_rgba_unmultiplied(255, 255, 255, 200));
                p.galley(at, g, INK);
                return;
            }
        }
    }
}
