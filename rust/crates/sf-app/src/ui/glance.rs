//! What a choice looks like before it is made: every marker's own histogram beside its name, each gate's share in
//! every sample beside the graph it is drawn on, and what an analysis still needs. The pictures are cytometry's own
//! (a histogram per marker, a % per gate), so they need no legend beyond one line of text.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use sf_core::scale::ScaleSpec;
use sf_gating::{GateTree, NodeId};

use super::linked::odd_samples;
use super::{theme, App};

/// A marker's curve is a picture, not a number: this many events (an even stride) draw it well enough.
const DRAWN: usize = 20_000;
const BINS: usize = 48;
/// The work one frame may do; what is left follows in the next ones.
const PER_FRAME: Duration = Duration::from_millis(10);

/// One sample's histogram of one channel, scaled to its own peak (as overlaid histograms usually are).
pub struct Shape {
    lo: f64,
    hi: f64,
    heights: Vec<f32>,
}

impl Shape {
    /// The two ends of its axis, on the channel's scale.
    pub(super) fn ends(&self) -> (f64, f64) {
        (self.lo, self.hi)
    }
}

struct Kept<T> {
    /// The sample's version, its events and the scale: a change of any of them voids the picture.
    of: (u64, usize, usize),
    scale: Option<ScaleSpec>,
    it: Option<T>,
}

#[derive(Default)]
pub struct State {
    shapes: HashMap<(usize, Vec<String>, String), Kept<Rc<Shape>>>,
    shares: HashMap<(usize, Vec<String>), Kept<f64>>,
    pass: u64,
    spent: Duration,
}

pub(super) fn shape_of(values: &mut dyn Iterator<Item = f64>) -> Option<Shape> {
    let v: Vec<f64> = values.filter(|v| v.is_finite()).collect();
    if v.len() < 20 {
        return None;
    }
    let (mut lo, mut hi) = (sf_core::stats::percentile(&v, 0.5), sf_core::stats::percentile(&v, 99.5));
    if !(hi > lo) {
        (lo, hi) = (lo - 0.5, hi + 0.5);
    }
    let mut h = vec![0.0f32; BINS];
    for x in v.iter().filter(|x| **x >= lo && **x <= hi) {
        h[(((x - lo) / (hi - lo) * BINS as f64) as usize).min(BINS - 1)] += 1.0;
    }
    for _ in 0..2 {
        let was = h.clone();
        for i in 0..BINS {
            h[i] = 0.25 * was[i.saturating_sub(1)] + 0.5 * was[i] + 0.25 * was[(i + 1).min(BINS - 1)];
        }
    }
    let top = h.iter().copied().fold(0.0, f32::max).max(f32::MIN_POSITIVE);
    h.iter_mut().for_each(|x| *x /= top);
    Some(Shape { lo, hi, heights: h })
}

/// One line per sample on one shared axis. Nothing is drawn for a sample that is not worked out yet.
pub(super) fn draw_shapes(p: &egui::Painter, rect: Rect, shapes: &[Rc<Shape>], ink: Color32) {
    p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0_f32, theme::line()));
    let lo = shapes.iter().map(|s| s.lo).fold(f64::INFINITY, f64::min);
    let hi = shapes.iter().map(|s| s.hi).fold(f64::NEG_INFINITY, f64::max);
    if !(hi > lo) {
        return;
    }
    // many samples: thinner ink, so that where they agree stays readable
    let ink = if shapes.len() > 6 { ink.gamma_multiply(0.45) } else { ink };
    let at = |x: f64| rect.left() + ((x - lo) / (hi - lo)) as f32 * rect.width();
    for s in shapes {
        let step = (s.hi - s.lo) / BINS as f64;
        let mut pts = vec![Pos2::new(at(s.lo), rect.bottom())];
        pts.extend(s.heights.iter().enumerate().map(|(i, h)| Pos2::new(at(s.lo + (i as f64 + 0.5) * step), rect.bottom() - h * (rect.height() - 1.0))));
        pts.push(Pos2::new(at(s.hi), rect.bottom()));
        p.add(egui::Shape::line(pts, Stroke::new(1.0_f32, ink)));
    }
}

/// The end of a % axis that starts at 0: 1, 2 or 5 times a power of ten, never beyond 100.
pub(super) fn axis_end(most: f64) -> f64 {
    if !(most > 0.0) {
        return 1.0;
    }
    let p = 10f64.powf(most.log10().floor());
    [1.0, 2.0, 5.0, 10.0].iter().map(|k| k * p).find(|e| *e >= most * 0.999).unwrap_or(100.0).min(100.0)
}

/// What an analysis makes, and what it has and still needs, in place of an empty screen.
pub(super) fn ready(ui: &mut egui::Ui, makes: &str, has: &[(bool, String)], press: &str) {
    ui.scope(|ui| ready_rows(ui, makes, has, press));
}

fn ready_rows(ui: &mut egui::Ui, makes: &str, has: &[(bool, String)], press: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(makes).size(15.0));
    ui.add_space(6.0);
    ui.spacing_mut().interact_size.y = 18.0;
    for (ok, text) in has {
        ui.horizontal(|ui| {
            ui.set_min_height(18.0);
            let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 16.0), Sense::hover());
            if *ok {
                ui.painter().circle_filled(r.center(), 3.5, theme::accent());
            } else {
                ui.painter().circle_stroke(r.center(), 3.5, Stroke::new(1.5_f32, theme::warn()));
            }
            ui.add(egui::Label::new(RichText::new(text).color(if *ok { theme::muted() } else { theme::text() })).wrap());
        });
    }
    ui.add_space(4.0);
    if has.iter().all(|h| h.0) {
        ui.label(RichText::new(format!("Ready: press {press}.")).color(theme::text()));
    }
}

pub(super) fn count_of(k: usize, one: &str, many: &str) -> String {
    super::shared::plural(k, one, many)
}

impl App {
    pub(super) fn sample_stamp(&self, s: usize) -> (u64, usize, usize) {
        let e = &self.session.sample(s).events;
        (self.session.version(s), e.as_ptr() as usize, e.len())
    }

    /// Whether this frame may still work something out; if not, another frame is asked for.
    pub(super) fn may_look(&mut self, ctx: &egui::Context) -> bool {
        let pass = ctx.cumulative_pass_nr();
        if self.ws.glance.pass != pass {
            (self.ws.glance.pass, self.ws.glance.spent) = (pass, Duration::ZERO);
        }
        let free = self.ws.glance.spent < PER_FRAME;
        if !free {
            ctx.request_repaint();
        }
        free
    }

    /// Time spent on a picture counts against this frame.
    pub(super) fn looked(&mut self, started: Instant) {
        self.ws.glance.spent += started.elapsed();
    }

    /// A channel's curve in each of these samples, inside a population. Those not ready yet are left out.
    pub(super) fn shapes(&mut self, ctx: &egui::Context, samples: &[usize], path: &[String], chan: &str) -> Vec<Rc<Shape>> {
        let mut out = Vec::new();
        for &s in samples {
            let (of, scale) = (self.sample_stamp(s), self.session.default_scale_of(s, chan));
            let key = (s, path.to_vec(), chan.to_string());
            if let Some(k) = self.ws.glance.shapes.get(&key).filter(|k| k.of == of && k.scale.as_ref() == Some(&scale)) {
                out.extend(k.it.clone());
                continue;
            }
            if !self.may_look(ctx) {
                continue;
            }
            let started = Instant::now();
            let refs: Vec<&str> = path.iter().map(String::as_str).collect();
            let node = if refs.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(s).find(&refs) };
            let rows = node.and_then(|n| self.session.population_rows(s, n).ok()).unwrap_or_default();
            let it = {
                let x = self.session.sample(s);
                match (x.channel_index(chan), scale.build()) {
                    (Some(c), Ok(t)) => {
                        let d = x.channels.len();
                        shape_of(&mut rows.iter().step_by(rows.len().div_ceil(DRAWN).max(1)).map(|r| t.forward(x.events[r * d + c] as f64))).map(Rc::new)
                    }
                    _ => None,
                }
            };
            out.extend(it.clone());
            self.ws.glance.shapes.insert(key, Kept { of, scale: Some(scale), it });
            self.ws.glance.spent += started.elapsed();
        }
        out
    }

    // ---- markers ---------------------------------------------------------------------------------------

    pub(super) fn ticked_samples(&self) -> Vec<usize> {
        (0..self.session.samples().len()).filter(|&i| self.disc.sel.get(i).copied().unwrap_or(false)).collect()
    }

    /// The marker checklist of Dim. Reduction and Clustering, each marker with its curves.
    pub(super) fn marker_checks(&mut self, ui: &mut egui::Ui, query: &str) {
        let (samples, path) = (self.ticked_samples(), self.disc.restrict.clone());
        let ctx = ui.ctx().clone();
        for i in 0..self.disc.features.len() {
            let name = self.disc.features[i].0.clone();
            let label = self.session.channel_label(&name);
            if !theme::param_matches(query, &[name.as_str(), &label]) {
                continue;
            }
            let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
            let curve = Rect::from_min_max(Pos2::new((row.right() - 88.0).max(row.left()), row.top() + 2.0), Pos2::new(row.right() - 10.0, row.bottom() - 3.0));
            let mut left = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(row.min, Pos2::new(curve.left() - 6.0, row.bottom()))).layout(egui::Layout::left_to_right(egui::Align::Center)).id_salt(("marker", i)));
            left.set_clip_rect(left.max_rect().intersect(ui.clip_rect()));
            left.checkbox(&mut self.disc.features[i].1, label.as_str()).on_hover_text(&name);
            if ui.is_rect_visible(row) {
                let on = self.disc.features[i].1;
                let s = self.shapes(&ctx, &samples, &path, &name);
                draw_shapes(ui.painter(), curve, &s, if on { theme::text() } else { theme::muted().gamma_multiply(0.6) });
                ui.interact(curve, ui.id().with(("marker_curve", i)), Sense::hover()).on_hover_text("One line per ticked sample, each to its own peak");
            }
        }
    }

    /// The middle of Dim. Reduction and Clustering before a run: the markers as they will go in, to choose from.
    pub(super) fn marker_sheet(&mut self, ui: &mut egui::Ui, makes: &str, press: &str) {
        let (samples, path) = (self.ticked_samples(), self.disc.restrict.clone());
        let on = self.disc.features.iter().filter(|f| f.1).count();
        let has = [
            (!samples.is_empty(), if samples.is_empty() { "Tick at least one sample".to_string() } else { format!("{}, up to {} events of {} from each", count_of(samples.len(), "sample", "samples"), super::shell::thousands(self.disc.per_sample), if path.is_empty() { "All Events" } else { path.last().unwrap() }) }),
            (on >= 2, if on >= 2 { format!("{on} of {} markers", self.disc.features.len()) } else { "Tick at least two markers".into() }),
        ];
        ready(ui, makes, &has, press);
        if samples.is_empty() || self.disc.features.is_empty() {
            return;
        }
        ui.add_space(10.0);
        ui.label(RichText::new("Each marker in the ticked samples, one line per sample, each to its own peak. A line apart from the others is a sample that differs. Rare positive cells are too few to show as a peak here, so a single peak does not mean that a marker is useless. Click to leave a marker in or out.").size(12.0).color(theme::muted()));
        ui.add_space(6.0);
        let ctx = ui.ctx().clone();
        theme::panel_scroll(ui, |ui| {
            let (gap, wide) = (18.0, 170.0);
            let cols = (((ui.available_width() + gap) / (wide + gap)) as usize).max(1);
            let w = ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).min(240.0);
            let all: Vec<usize> = (0..self.disc.features.len()).collect();
            for line in all.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for &i in line {
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 84.0), Sense::click());
                        if !ui.is_rect_visible(r) {
                            continue;
                        }
                        let (name, on) = self.disc.features[i].clone();
                        let label = self.session.channel_label(&name);
                        let s = self.shapes(&ctx, &samples, &path, &name);
                        let ink = if on { theme::text() } else { theme::muted().gamma_multiply(0.55) };
                        if resp.hovered() {
                            ui.painter().rect_filled(r.expand(4.0), 4.0, theme::raised());
                        }
                        let font = FontId::proportional(12.5);
                        let shown = theme::elide_middle(ui, &label, &font, if on { w } else { w - 52.0 });
                        ui.painter().text(r.left_top(), egui::Align2::LEFT_TOP, shown, font, ink);
                        if !on {
                            ui.painter().text(r.right_top(), egui::Align2::RIGHT_TOP, "left out", FontId::proportional(11.0), theme::muted());
                        }
                        draw_shapes(ui.painter(), Rect::from_min_max(r.min + egui::vec2(0.0, 22.0), r.max - egui::vec2(0.0, 6.0)), &s, ink);
                        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            self.disc.features[i].1 = !on;
                        }
                    }
                });
                ui.add_space(6.0);
            }
        });
    }

    // ---- each gate in every sample, beside its graph ------------------------------------------------------

    /// A population's % of its parent in one sample: the number, and whether it is the one of now (the last known is
    /// shown fainter until the new one is ready). `None`: not worked out yet, or this sample has no such population.
    pub(super) fn share_in(&mut self, ctx: &egui::Context, s: usize, path: &[String]) -> Option<(f64, bool)> {
        let of = self.sample_stamp(s);
        let key = (s, path.to_vec());
        let old = self.ws.glance.shares.get(&key).map(|k| (k.of == of, k.it));
        if let Some((true, v)) = old {
            return v.map(|v| (v, true));
        }
        if !self.may_look(ctx) {
            return old.and_then(|o| o.1).map(|v| (v, false));
        }
        let started = Instant::now();
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let it = self.session.tree(s).find(&refs).and_then(|n| {
            let up = self.session.tree(s).parent(n).ok().flatten()?;
            let whole = self.session.count(s, up);
            // a share of nothing is not 0 %
            (whole > 0).then(|| 100.0 * self.session.count(s, n) as f64 / whole as f64)
        });
        self.ws.glance.shares.insert(key, Kept { of, scale: None, it });
        self.ws.glance.spent += started.elapsed();
        it.map(|v| (v, true))
    }

    /// Where the lines go: the room a square plot leaves under it, else beside it. `None` when there is too little.
    pub(super) fn beside_plot(plot: Rect, avail: Rect) -> Option<Rect> {
        let under = Rect::from_min_max(Pos2::new(plot.left(), plot.bottom() + 46.0), Pos2::new(plot.right(), avail.bottom() - 6.0));
        let right = Rect::from_min_max(Pos2::new(plot.right() + 28.0, plot.top()), Pos2::new((avail.right() - 14.0).min(plot.right() + 348.0), plot.bottom()));
        [under, right].into_iter().find(|r| r.width() >= 170.0 && r.height() >= 62.0)
    }

    /// Every gate of a graph with its % in every sample, on one line from 0: the odd sample shows without reading a
    /// number, and a click goes to it.
    pub(super) fn gate_lines(&mut self, ui: &mut egui::Ui, id: u64, w: &crate::session::GraphWindow, room: Rect) -> bool {
        let n = self.session.samples().len();
        let kids: Vec<NodeId> = self.session.tree(w.sample).children(w.node).map(|c| c.to_vec()).unwrap_or_default();
        let kids: Vec<NodeId> = kids.into_iter().filter(|&k| self.session.gate_of(w.sample, k).is_some_and(|g| super::graph::gate_on_axes(&g, w))).collect();
        if n < 2 || kids.is_empty() {
            return false;
        }
        let ctx = ui.ctx().clone();
        let names = theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>());
        let p = ui.painter().with_clip_rect(room.expand(8.0).intersect(ui.clip_rect()));
        p.text(room.left_top(), egui::Align2::LEFT_TOP, format!("% of {} in {n} samples", self.pop_name(w.sample, w.node)), FontId::proportional(11.5), theme::muted());
        let (row, top) = (42.0, room.top() + 20.0);
        let fit = ((room.bottom() - top) / row).floor().max(1.0) as usize;
        let shown = if kids.len() > fit { fit.saturating_sub(1).max(1) } else { kids.len() };
        let mut go = None;
        for (r, &k) in kids.iter().take(shown).enumerate() {
            let Ok(path) = self.session.tree(w.sample).path(k) else { continue };
            let v: Vec<(usize, f64, bool)> = (0..n).filter_map(|s| self.share_in(&ctx, s, &path).map(|(v, now)| (s, v, now))).collect();
            let y0 = top + r as f32 * row;
            let mine = v.iter().find(|x| x.0 == w.sample);
            let hope = self.session.expected(&path);
            let end = axis_end(v.iter().map(|x| x.1).chain(hope.map(|h| h.1)).fold(0.0, f64::max));
            let odd = if v.len() == n && v.iter().all(|x| x.2) { odd_samples(&v.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>()) } else { Vec::new() };
            let font = FontId::proportional(12.5);
            let now = mine.map_or(String::new(), |m| format!("{:.1} %", m.1));
            let num = p.text(Pos2::new(room.right(), y0), egui::Align2::RIGHT_TOP, now, font.clone(), if mine.is_some_and(|m| m.2) { theme::text() } else { theme::muted() });
            let name = theme::elide_middle(ui, path.last().unwrap(), &font, num.left() - room.left() - 10.0);
            p.text(Pos2::new(room.left(), y0), egui::Align2::LEFT_TOP, name, font, theme::text());
            // the line, its two ends, the range the user expects
            let small = FontId::proportional(10.5);
            let a = p.text(Pos2::new(room.left(), y0 + 26.0), egui::Align2::LEFT_CENTER, "0", small.clone(), theme::muted());
            let b = p.text(Pos2::new(room.right(), y0 + 26.0), egui::Align2::RIGHT_CENTER, format!("{end}"), small, theme::muted());
            let (x0, x1, y) = (a.right() + 9.0, b.left() - 9.0, y0 + 26.0);
            let at = |v: f64| x0 + (v / end) as f32 * (x1 - x0);
            if let Some((lo, hi)) = hope {
                p.rect_filled(Rect::from_min_max(Pos2::new(at(lo), y - 6.0), Pos2::new(at(hi), y + 6.0)), 2.0, theme::raised());
            }
            p.line_segment([Pos2::new(x0, y), Pos2::new(x1, y)], Stroke::new(1.0_f32, theme::muted().gamma_multiply(0.6)));
            // this graph's sample last, so that it lies on top
            let mut order = v.clone();
            order.sort_by_key(|x| (x.0 == w.sample, odd.contains(&x.0)));
            for &(s, v, now) in &order {
                let c = Pos2::new(at(v), y);
                let ink = if odd.contains(&s) { theme::warn() } else if s == w.sample { theme::accent() } else { theme::muted() };
                let ink = if now { ink } else { ink.gamma_multiply(0.5) };
                if s == w.sample {
                    p.circle_filled(c, 5.0, ink);
                } else {
                    p.circle(c, 4.0, theme::panel_2(), Stroke::new(1.5_f32, ink));
                }
            }
            // one target for the whole line: the nearest sample answers, so dots that lie close can still be told apart
            let line = Rect::from_min_max(Pos2::new(x0 - 6.0, y - 9.0), Pos2::new(x1 + 6.0, y + 9.0));
            let resp = ui.interact(line, egui::Id::new(("gate_line", id, r)), Sense::click());
            let near = resp.hover_pos().and_then(|h| order.iter().rev().min_by(|a, b| (at(a.1) - h.x).abs().total_cmp(&(at(b.1) - h.x).abs())).copied()).filter(|x| resp.hover_pos().is_some_and(|h| (at(x.1) - h.x).abs() < 14.0));
            if let Some((s, v, _)) = near {
                p.circle_stroke(Pos2::new(at(v), y), 7.0, Stroke::new(1.0_f32, theme::text()));
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text_at_pointer(format!("{}: {v:.1} %{}", names[s], if odd.contains(&s) { "\nStands out from the other samples" } else { "" }));
                if resp.clicked() && s != w.sample {
                    go = Some(s);
                }
            }
        }
        if shown < kids.len() {
            p.text(Pos2::new(room.left(), top + shown as f32 * row), egui::Align2::LEFT_TOP, format!("{} more in the Statistics table", kids.len() - shown), FontId::proportional(11.0), theme::muted());
        }
        if let Some(s) = go {
            if self.ws.tree_sample == w.sample {
                self.show_sample(s);
            } else {
                self.hop_sample(id, s);
            }
        }
        true
    }

    /// Under a graph with no gate of its own: what each channel looks like in this very population, to choose the next
    /// axes by. A click puts a channel on X, the small Y puts it on Y.
    pub(super) fn channel_sheet(&mut self, ui: &mut egui::Ui, id: u64, w: &crate::session::GraphWindow, room: Rect) -> bool {
        if self.session.count(w.sample, w.node) < 20 || self.ws.shared.across.is_some() {
            return false;
        }
        let menu = self.param_menu(w.sample);
        // each marker once, compensated or unmixed where that exists; the stains before scatter
        let all = &menu.channels;
        let better = |c: &String| !c.contains('-') || !all.iter().any(|x| *x == format!("{}{c}", crate::sample::COMP_PREFIX));
        let mut list: Vec<&String> = all.iter().filter(|c| !c.to_ascii_uppercase().contains("TIME") && !c.ends_with("Residual") && better(c)).collect();
        list.sort_by_key(|c| c.starts_with("FSC") || c.starts_with("SSC"));
        let hist = w.kind == crate::density::PlotKind::Histogram;
        let (gap, row) = (16.0, 48.0);
        let cols = (((room.width() + gap) / (112.0 + gap)) as usize).max(1);
        let rows = (((room.height() - 20.0) / row) as usize).max(1);
        let cw = (room.width() - gap * (cols as f32 - 1.0)) / cols as f32;
        let fits = (cols * rows).min(list.len());
        let ctx = ui.ctx().clone();
        let path = self.session.tree(w.sample).path(w.node).unwrap_or_default();
        let p = ui.painter().with_clip_rect(room.expand(6.0).intersect(ui.clip_rect()));
        let more = if fits < list.len() { format!(" · {} more under the axis names", list.len() - fits) } else { String::new() };
        let font = FontId::proportional(11.5);
        let head = theme::elide_middle(ui, &format!("{} in each channel{more}", self.pop_name(w.sample, w.node)), &font, room.width());
        p.text(room.left_top(), egui::Align2::LEFT_TOP, head, font, theme::muted());
        let mut pick: Option<(String, bool)> = None;
        for (k, c) in list.iter().take(fits).enumerate() {
            let at = Pos2::new(room.left() + (k % cols) as f32 * (cw + gap), room.top() + 20.0 + (k / cols) as f32 * row);
            let r = Rect::from_min_size(at, Vec2::new(cw, row - 8.0));
            let label = self.session.channel_label(c);
            let resp = ui.interact(r, egui::Id::new(("sheet_chan", id, k)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let yr = Rect::from_min_size(r.right_top() - Vec2::new(16.0, 1.0), Vec2::new(16.0, 16.0));
            let xr = yr.translate(Vec2::new(-16.0, 0.0));
            let y_resp = (!hist).then(|| ui.interact(yr, egui::Id::new(("sheet_y", id, k)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("{label} on Y")));
            let over_y = y_resp.as_ref().is_some_and(|r| r.hovered());
            let over = resp.hovered() || over_y;
            if over {
                p.rect_filled(r.expand2(Vec2::new(5.0, 3.0)), 4.0, theme::raised());
            }
            let ink = if over { theme::text() } else { theme::muted() };
            let font = FontId::proportional(11.5);
            p.text(r.left_top(), egui::Align2::LEFT_TOP, theme::elide_middle(ui, &label, &font, cw - 36.0), font.clone(), if over { theme::text() } else { theme::muted() });
            // which axis it is on now; both offered while it is pointed at
            for (rect, name, on, lit) in [(xr, "X", w.x_chan == **c, over && !over_y), (yr, "Y", !hist && w.y_chan == **c, over_y)] {
                if on || (over && !(hist && name == "Y")) {
                    p.text(rect.center(), egui::Align2::CENTER_CENTER, name, font.clone(), if on || lit { theme::accent() } else { theme::muted() });
                }
            }
            let s = self.shapes(&ctx, &[w.sample], &path, c);
            draw_shapes(&p, Rect::from_min_max(r.min + Vec2::new(0.0, 16.0), r.max), &s, ink);
            if y_resp.is_some_and(|r| r.clicked()) {
                pick = Some(((*c).clone(), false));
            } else if resp.on_hover_text(format!("{label} on X")).clicked() {
                pick = Some(((*c).clone(), true));
            }
        }
        if let Some((c, on_x)) = pick {
            let same = if on_x { c == w.x_chan } else { c == w.y_chan };
            if !same {
                // a channel already on the other axis changes places with this one
                let swap = !hist && (if on_x { c == w.y_chan } else { c == w.x_chan });
                let axes = if swap {
                    (w.y_chan.clone(), w.x_chan.clone(), w.y_scale.clone(), w.x_scale.clone())
                } else if on_x {
                    (c.clone(), w.y_chan.clone(), menu.default_scale(&c), w.y_scale.clone())
                } else {
                    (w.x_chan.clone(), c.clone(), w.x_scale.clone(), menu.default_scale(&c))
                };
                self.show_axes(id, axes);
                self.status = format!("{} axis: {}", if on_x { "X" } else { "Y" }, self.session.channel_label(&c));
            }
        }
        true
    }

    // ---- what the other analyses need -----------------------------------------------------------------------

    /// Samples with a gated population.
    pub(super) fn gated_samples(&self) -> usize {
        (0..self.session.samples().len()).filter(|&s| self.session.tree(s).children(GateTree::ROOT).is_ok_and(|c| !c.is_empty())).count()
    }

    /// The population an analysis runs on. All Events always exists; a gated one may be missing from every sample.
    pub(super) fn has_population(&self, path: &[String]) -> (bool, String) {
        let Some(name) = path.last() else { return (true, "Population: All Events".into()) };
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let n = self.session.samples().len();
        let k = (0..n).filter(|&s| self.session.tree(s).find(&refs).is_some()).count();
        (k > 0, format!("Population: {name}, in {k} of {}", count_of(n, "sample", "samples")))
    }

    pub(super) fn needs_gates(&self) -> (bool, String) {
        let (k, n) = (self.gated_samples(), self.session.samples().len());
        (k > 0, if k == 0 { "No populations yet: draw gates in the Workstation first".into() } else { format!("Populations are gated in {k} of {}", count_of(n, "sample", "samples")) })
    }

    pub(super) fn needs_groups(&self) -> (bool, String) {
        let n = self.session.samples().len();
        let named: Vec<&str> = self.cmp.groups.iter().take(n).map(|g| g.trim()).filter(|g| !g.is_empty()).collect();
        let groups: std::collections::BTreeSet<&str> = named.iter().copied().collect();
        match groups.len() {
            0 => (false, "No sample has a group yet: type a name beside each, such as Control and Treated".into()),
            1 => (false, format!("Only one group so far ({}): name a second one", named[0])),
            k => (true, format!("{k} groups over {} of {}", named.len(), count_of(n, "sample", "samples"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_is_drawn_to_its_own_peak_and_an_axis_ends_on_a_round_number() {
        let s = shape_of(&mut (0..1000).map(|i| if i < 700 { 1.0 + (i % 10) as f64 * 0.01 } else { 5.0 + (i % 10) as f64 * 0.01 })).unwrap();
        let (a, b) = (s.heights[..BINS / 2].iter().copied().fold(0.0, f32::max), s.heights[BINS / 2..].iter().copied().fold(0.0, f32::max));
        assert!((a - 1.0).abs() < 1e-6 && b > 0.3 && b < 0.6, "{a} {b}");
        assert!(shape_of(&mut (0..5).map(f64::from)).is_none(), "too few events for a shape");
        assert!(shape_of(&mut (0..100).map(|_| 3.0)).is_some(), "one value everywhere is a peak, not a crash");
        assert_eq!([0.0, 0.3, 0.5, 7.0, 48.9, 51.0, 100.0].map(axis_end), [1.0, 0.5, 0.5, 10.0, 50.0, 100.0, 100.0]);
    }

    #[test]
    fn the_lines_take_the_room_the_plot_leaves_and_none_when_there_is_none() {
        let r = |a: f32, b: f32, c: f32, d: f32| Rect::from_min_max(Pos2::new(a, b), Pos2::new(c, d));
        let tall = App::beside_plot(r(50.0, 10.0, 350.0, 310.0), r(0.0, 0.0, 360.0, 700.0)).unwrap();
        assert!(tall.top() > 340.0, "below the axis name");
        let wide = App::beside_plot(r(50.0, 10.0, 650.0, 610.0), r(0.0, 0.0, 1000.0, 645.0)).unwrap();
        assert!(wide.left() > 650.0 && wide.right() <= 1000.0);
        assert!(App::beside_plot(r(50.0, 10.0, 350.0, 310.0), r(0.0, 0.0, 362.0, 345.0)).is_none());
    }
}
