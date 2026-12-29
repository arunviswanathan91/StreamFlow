//! The Panel Builder's result (the approved demo-panel-builder-v2): the panel drawn as the instrument, one column per
//! laser and one cell per detector; the spread each detector receives; panel quality; the selected row with why its
//! fluorochrome was chosen, what spreads where and its alternatives; and trying a row in another detector by dragging
//! its cell. Every number is the engine's (`sf_core::panelbuild`): the suggestion, its alternatives and `spread`.

use super::icons::{self, Icon};
use super::panel_builder::{cell, colour, pct, products_for, sub, swatch, text_w, Act};
use super::{theme, App};
use eframe::egui::{self, Align, Color32, FontId, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use sf_core::antibodies::Products;
use sf_core::dyelib::DyeLibrary;
use sf_core::panelbuild::{self as pb, Alternative, DetRef, Kind};

/// A row being tried in another detector: the fluorochrome it would take there, or none on offer reads best there.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TryMove {
    pub row: usize,
    pub det: DetRef,
    pub alt: Option<Alternative>,
}

/// The narrowest laser column that still shows a detector and a fluorochrome's name.
const COL_MIN: f32 = 150.0;
const GAP: f32 = 8.0;

/// A titled panel with controls at the right of its title.
pub(super) fn card(ui: &mut egui::Ui, title: &str, right: impl FnOnce(&mut egui::Ui), body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none().fill(theme::panel()).stroke(Stroke::new(1.0_f32, theme::line())).rounding(6.0_f32).inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                right(ui);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(RichText::new(title).strong()).truncate()));
            });
        });
        ui.add_space(6.0);
        body(ui);
    });
    ui.add_space(GAP);
}

/// The width [`seg`] takes.
pub(super) fn seg_width(ui: &egui::Ui, labels: &[&str]) -> f32 {
    labels.iter().map(|t| (text_w(ui, t, 12.0) + 2.0 * ui.spacing().button_padding.x).max(44.0)).sum::<f32>().ceil()
}

/// One choice of a few, as a segmented control: (label, hover text). Returns the one clicked.
pub(super) fn seg(ui: &mut egui::Ui, items: &[(&str, &str)], on: usize) -> Option<usize> {
    let mut out = None;
    let w = seg_width(ui, &items.iter().map(|i| i.0).collect::<Vec<_>>());
    ui.allocate_ui_with_layout(Vec2::new(w, 22.0), Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        // one track under all of them, and the chosen one's outline last: no neighbour paints over another's edge
        let v = ui.visuals_mut();
        (v.widgets.inactive.expansion, v.widgets.hovered.expansion, v.widgets.active.expansion) = (0.0, 0.0, 0.0);
        let track = ui.painter().add(egui::Shape::Noop);
        let (mut all, mut chosen) = (egui::Rect::NOTHING, None);
        for (k, (t, tip)) in items.iter().enumerate() {
            let sel = k == on;
            let b = egui::Button::new(RichText::new(*t).size(12.0).color(if sel { theme::text() } else { theme::muted() })).fill(if sel { theme::raised() } else { Color32::TRANSPARENT }).stroke(Stroke::NONE).rounding(4.0).min_size(Vec2::new(44.0, 22.0));
            let r = ui.add(b);
            all = all.union(r.rect);
            if sel {
                chosen = Some(r.rect);
            }
            let r = if tip.is_empty() { r } else { r.on_hover_text(*tip) };
            if r.clicked() && !sel {
                out = Some(k);
            }
        }
        ui.painter().set(track, egui::Shape::rect_filled(all, 4.0, theme::input()));
        if let Some(r) = chosen {
            ui.painter().rect_stroke(r.shrink(0.5), 4.0, Stroke::new(1.0_f32, theme::accent()));
        }
    });
    out
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// One line of text cut with "…" at `w` points.
fn fit(ui: &egui::Ui, text: &str, size: f32, color: Color32, w: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), FontId::proportional(size), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(w.max(8.0));
    ui.fonts(|f| f.layout_job(job))
}

/// The same, in the strong text colour (the interface has one font weight: strength is colour, as in `strong()`).
fn strong(ui: &egui::Ui) -> Color32 {
    ui.visuals().strong_text_color()
}

/// How a received spread is shown: 0 none, then under 0.3, 0.6, 1, 1.5, and more.
pub(super) fn spread_step(v: f64) -> usize {
    [0.05, 0.3, 0.6, 1.0, 1.5].iter().filter(|t| v >= **t).count()
}

fn step_fill(step: usize) -> Color32 {
    match step {
        0 => theme::raised(),
        1 => mix(theme::raised(), theme::warn_bg(), 0.3),
        2 => mix(theme::raised(), theme::warn_bg(), 0.6),
        _ => theme::warn_bg(),
    }
}

/// A label at the left (wrapping) and a value at the right, with a hairline below.
pub(super) fn kv(ui: &mut egui::Ui, label: &str, value: &str, warn: bool, tip: &str) {
    let w = ui.available_width();
    let vw = (text_w(ui, value, 12.0) + 2.0).min(w * 0.6);
    let r = ui
        .horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            cell(ui, w - vw - 8.0, |ui| ui.add(egui::Label::new(RichText::new(label).size(12.0).color(theme::muted())).wrap()));
            cell(ui, vw, |ui| ui.add(egui::Label::new(RichText::new(value).size(12.0).strong().color(if warn { theme::warn() } else { strong(ui) })).truncate()));
        })
        .response;
    if !tip.is_empty() {
        r.on_hover_text(tip);
    }
}

fn small_head(ui: &mut egui::Ui, t: &str) {
    ui.add_space(8.0);
    ui.add(egui::Label::new(RichText::new(t).size(11.0).color(theme::muted())).truncate());
    ui.add_space(1.0);
}

/// How widely a fluorochrome is sold, in words.
fn sold_word(a: f64) -> &'static str {
    if a >= 0.7 {
        "widely sold"
    } else if a >= super::panel_builder::RARELY_SOLD {
        "some vendors"
    } else {
        "rarely sold"
    }
}

impl App {
    /// What the rest of the panel spreads into row `i`'s detector, as the objective counts it.
    pub(crate) fn pb_received(&self, i: usize) -> f64 {
        self.pb.spread.as_ref().map_or(0.0, |s| s.cost.iter().enumerate().filter(|(k, _)| *k != i).map(|(_, r)| r.get(i).copied().unwrap_or(0.0)).sum())
    }

    /// The rows reading in a detector, a dump channel before the viability dye that shares it.
    pub(super) fn pb_occupants(&self, det: DetRef) -> Vec<usize> {
        let Some(r) = self.pb_current() else { return Vec::new() };
        let mut v: Vec<usize> = (0..r.assign.len()).filter(|&i| r.why[i].as_ref().is_some_and(|w| w.detector == det)).collect();
        v.sort_by_key(|&i| !matches!(self.pb.markers[i].kind, Kind::Dump(_)));
        v
    }

    pub(super) fn pb_det_text(&self, d: DetRef) -> String {
        let x = self.pb.cyt.detector(d);
        format!("{} {}", x.name, x.filter.label())
    }

    /// Try row `row` in detector `det`: the best fluorochrome on offer for it that reads there.
    pub(crate) fn pb_try_on(&mut self, row: usize, det: DetRef) {
        let Some(r) = self.pb_current() else { return };
        if r.why.get(row).and_then(|w| w.as_ref()).is_some_and(|w| w.detector == det) {
            return;
        }
        let Some(alts) = r.alternatives.get(row) else { return };
        let here: Vec<&Alternative> = alts.iter().filter(|a| a.detector == det).collect();
        let alt = here.iter().find(|a| a.delta.is_some()).or(here.first()).map(|a| (*a).clone());
        let (name, at) = (self.pb.markers[row].name.clone(), self.pb.cyt.detector(det).name.clone());
        self.status = if alt.is_some() { format!("Trying {name} on {at}.") } else { format!("Nothing on offer for {name} reads best in {at}.") };
        self.pb.sel = Some(row);
        self.pb.try_move = Some(TryMove { row, det, alt });
    }

    // ---------------------------------------------------------------- the bar over the result

    pub(super) fn pb_sum_bar(&self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let (fill, line) = match &self.pb.try_move {
            Some(t) if t.alt.is_none() => (theme::warn_bg(), theme::warn()),
            Some(_) => (theme::accent_dim(), theme::accent()),
            None => (theme::panel(), theme::line()),
        };
        egui::Frame::none().fill(fill).stroke(Stroke::new(1.0_f32, line)).rounding(5.0_f32).inner_margin(egui::Margin::symmetric(10.0, 5.0)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                if let Some(t) = &self.pb.try_move {
                    let name = &self.pb.markers[t.row].name;
                    match &t.alt {
                        None => {
                            ui.label(RichText::new(format!("Nothing on offer for {name} reads best in {}.", self.pb_det_text(t.det))).color(theme::warn()));
                            if ui.button("Dismiss").clicked() {
                                acts.push(Act::Untry);
                            }
                        }
                        Some(a) => {
                            let what = if let Some(k) = a.clash {
                                format!("it would take the place of {}, which is fitted again", self.pb.markers[k].name)
                            } else if a.weak {
                                "its signal there is weak".into()
                            } else {
                                match a.delta {
                                    Some(x) if x >= -0.005 => "the panel scores as good".into(),
                                    Some(x) => format!("the panel score changes by −{:.2}", -x),
                                    None => "it breaks a rule there".into(),
                                }
                            };
                            ui.label(RichText::new(format!("Trying {name} on {} with {}: {what}.", self.pb.cyt.detector(t.det).name, a.dye)).color(theme::text()));
                            if ui.add(egui::Button::new(RichText::new("Keep it there").strong())).on_hover_text("Keeps this fluorochrome for the row and fits the rest of the panel around it").clicked() {
                                acts.push(Act::Lock(t.row, Some(a.dye.clone())));
                            }
                            if ui.button("Put it back").on_hover_text("Esc").clicked() {
                                acts.push(Act::Untry);
                            }
                        }
                    }
                    self.pb_share_line(ui, t, acts);
                    return;
                }
                let takes = self.pb.markers.iter().filter(|m| m.kind.takes_dye()).count();
                match self.pb_current() {
                    Some(r) => {
                        let how = match r.method {
                            pb::Method::Exact => "every valid panel was checked",
                            pb::Method::Annealing => "seeded search, checked to a local optimum",
                        };
                        ui.label(RichText::new(format!("{} of {takes} rows have a fluorochrome", r.placed())).strong());
                        ui.label(RichText::new(format!("{how} · {} ms", self.pb.ms)).size(12.0).color(theme::muted()));
                    }
                    None => {
                        ui.label(RichText::new(format!("{takes} rows to fit. Press Suggest fluorochromes.")).color(theme::muted()));
                    }
                }
                let t = if self.pb.any_dye { "Any fluorochrome where the product list has none" } else { "Only fluorochromes sold for each antigen" };
                ui.label(RichText::new(format!("· {t}")).size(12.0).color(theme::muted()));
                if self.pb_current().is_some_and(|r| r.placed() > 0) {
                    self.pb_full_summary(ui, acts);
                }
            });
        });
        ui.add_space(GAP);
    }

    // ---------------------------------------------------------------- the instrument

    pub(super) fn pb_imap(&self, ui: &mut egui::Ui, lib: &DyeLibrary, acts: &mut Vec<Act>) {
        let view = usize::from(self.pb.show_spread);
        let mut pick = None;
        card(
            ui,
            "On the instrument",
            |ui| pick = seg(ui, &[("Panel", "The row each detector reads, and its fluorochrome"), ("Spread", "Where the rest of the panel spreads into each detector")], view),
            |ui| {
                // the row whose detector is pointed at (as of the last frame), else the selected one
                let pointed: Option<usize> = ui.data_mut(|d| d.remove_temp(egui::Id::new("pb_pointed")));
                let focus = pointed.or(self.pb.sel).filter(|&i| !self.pb.show_spread && self.pb.drag.is_none() && self.pb_current().is_some_and(|r| r.assign.get(i).is_some_and(Option::is_some)));
                let w = ui.available_width();
                let lasers = &self.pb.cyt.lasers;
                let cols = (((w + GAP) / (COL_MIN + GAP)) as usize).clamp(1, lasers.len().max(1));
                let cw = ((w - GAP * (cols as f32 - 1.0)) / cols as f32).floor();
                let order: Vec<usize> = (0..lasers.len()).collect();
                for line in order.chunks(cols) {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = GAP;
                        for &li in line {
                            ui.allocate_ui_with_layout(Vec2::new(cw, 0.0), Layout::top_down(Align::Min), |ui| {
                                ui.set_width(cw);
                                ui.spacing_mut().item_spacing.y = 4.0;
                                let l = &lasers[li];
                                let (r, _) = ui.allocate_exact_size(Vec2::new(cw, 22.0), Sense::hover());
                                let p = ui.painter();
                                p.circle_filled(Pos2::new(r.left() + 7.0, r.center().y), 5.0, colour(l.nm));
                                let nm = fit(ui, &format!("{:.0} nm", l.nm), 11.0, theme::faint(), 60.0);
                                let name = fit(ui, &l.name, 12.0, strong(ui), cw - 18.0 - nm.size().x - 8.0);
                                p.galley(Pos2::new(r.left() + 17.0, r.center().y - name.size().y / 2.0), name, theme::text());
                                p.galley(Pos2::new(r.right() - nm.size().x - 2.0, r.center().y - nm.size().y / 2.0), nm, theme::faint());
                                for di in 0..l.detectors.len() {
                                    self.pb_cell(ui, lib, (li, di), cw, focus, acts);
                                }
                            });
                        }
                    });
                    ui.add_space(4.0);
                }
                if self.pb.show_spread {
                    ui.horizontal_wrapped(|ui| {
                        theme::caption(ui, "Spread received:");
                        for (s, t) in [(1, "under 0.3"), (2, "0.6"), (3, "1"), (4, "1.5"), (5, "more")] {
                            let (r, _) = ui.allocate_exact_size(Vec2::new(18.0, 10.0), Sense::hover());
                            ui.painter().rect(r, 2.0_f32, step_fill(s), Stroke::new(if s == 5 { 2.0_f32 } else { 1.0 }, if s >= 4 { theme::warn() } else { theme::line() }));
                            theme::caption(ui, t);
                        }
                        theme::caption(ui, "Select a detector for where it comes from.");
                    });
                }
                if !self.pb.show_spread && self.pb.spread.is_some() {
                    let t = match focus.and_then(|i| self.pb_current().and_then(|r| r.why[i].as_ref()).map(|w| (i, w.detector))) {
                        Some((i, d)) => format!("Light that the others put into {}, where {} is read, as % of their own signal (5% and over).", self.pb.cyt.detector(d).name, self.pb_label(i)),
                        None => "Point at a detector to see which others shine into it.".to_string(),
                    };
                    ui.add(egui::Label::new(RichText::new(t).size(11.5).color(theme::muted())).truncate());
                }
                self.pb_left_over(ui, acts);
                // a drag ends wherever the pointer is let go
                if let Some(row) = self.pb.drag {
                    if ui.input(|i| i.pointer.any_released() || !i.pointer.any_down()) {
                        acts.push(Act::Drag(None));
                    } else if let Some(at) = ui.ctx().pointer_interact_pos() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("pb_drag")));
                        let g = fit(ui, &self.pb.markers[row].name, 12.0, theme::text(), 160.0);
                        let r = Rect::from_min_size(at + Vec2::new(12.0, 8.0), g.size() + Vec2::new(12.0, 6.0));
                        p.rect(r, 4.0_f32, theme::raised(), Stroke::new(1.0_f32, theme::accent()));
                        p.galley(r.min + Vec2::new(6.0, 3.0), g, theme::text());
                    }
                }
            },
        );
        if let Some(k) = pick {
            acts.push(Act::ShowSpread(k == 1));
        }
    }

    /// One detector: its name and filter, who reads there, and (in the spread view) the spread it receives.
    fn pb_cell(&self, ui: &mut egui::Ui, lib: &DyeLibrary, det: DetRef, w: f32, focus: Option<usize>, acts: &mut Vec<Act>) {
        let d = self.pb.cyt.detector(det);
        let who = self.pb_occupants(det);
        let kept = self.pb.markers.iter().position(|m| m.kind == Kind::Reserved(Some(det)));
        let trying = self.pb.try_move.as_ref().filter(|t| t.det == det).and_then(|t| t.alt.as_ref().map(|a| (t.row, a)));
        let shared = who.first().and_then(|&i| self.pb_share_of(i));
        let n = if trying.is_some() || shared.is_some() { 1 } else { who.len().max(1) };
        let room_for = self.pb_room_at(det).filter(|_| who.is_empty() && kept.is_none() && trying.is_none() && !self.pb.show_spread);
        let can_share = trying.is_none() && self.pb_could_share(&who);
        let h = 14.0 + 30.0 * n as f32;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click_and_drag());
        super::picture::here(ui, "panel result", "Panel", rect);
        let sel = self.pb.sel.is_some_and(|s| who.contains(&s) || kept == Some(s)) || (room_for.is_some() && self.pb.full.sel_room == Some(det));
        let rec = who.iter().map(|&i| self.pb_received(i)).fold(0.0, f64::max);
        let step = if self.pb.show_spread && trying.is_none() { spread_step(rec) } else { 0 };
        let over = self.pb.drag.is_some() && ui.ctx().pointer_interact_pos().is_some_and(|p| rect.contains(p) && ui.clip_rect().contains(p));
        let ready = self.pb_current().is_some();
        let free = who.is_empty() && kept.is_none();
        let fill = if sel {
            theme::accent_dim()
        } else if trying.is_some() || free {
            Color32::TRANSPARENT
        } else if kept.is_some() && who.is_empty() {
            theme::panel()
        } else if step > 0 {
            step_fill(step)
        } else if resp.hovered() {
            theme::hover()
        } else {
            theme::raised()
        };
        let line = if sel || over || trying.is_some() || can_share {
            theme::accent()
        } else if step >= 4 {
            theme::warn()
        } else {
            theme::line()
        };
        let p = ui.painter();
        let stroke = Stroke::new(if over || step == 5 || resp.has_focus() { 2.0_f32 } else { 1.0 }, if resp.has_focus() { theme::accent() } else { line });
        let r = rect.shrink(1.0);
        if free || trying.is_some() {
            p.rect_filled(r, 4.0_f32, fill);
            let c = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
            p.extend(egui::Shape::dashed_line(&c, stroke, 4.0, 3.0));
        } else {
            p.rect(r, 4.0_f32, fill, stroke);
        }
        // the detector
        let (x, dw) = (rect.left() + 8.0, 50.0);
        let faint = if free { theme::faint() } else { theme::muted() };
        let g = fit(ui, &d.name, 12.0, if free { theme::muted() } else { strong(ui) }, dw);
        p.galley(Pos2::new(x, rect.center().y - 15.0), g, theme::text());
        let g = fit(ui, &d.filter.label(), 11.0, faint, dw);
        p.galley(Pos2::new(x, rect.center().y + 1.0), g, theme::text());
        // who reads here
        let x = x + dw + 8.0;
        if resp.hovered() {
            if let Some(&i) = who.first() {
                ui.data_mut(|d| d.insert_temp(egui::Id::new("pb_pointed"), i));
                ui.ctx().request_repaint();
            }
        }
        // the most any row read here shines into the detector pointed at
        let gives = focus.filter(|f| !who.contains(f)).and_then(|f| self.pb.spread.as_ref().map(|s| who.iter().map(|&k| s.spill[k][f]).fold(0.0, f64::max))).filter(|v| *v >= 0.05);
        let sp = if step > 0 {
            format!("{rec:.2}")
        } else if let Some(v) = gives {
            pct(v)
        } else {
            String::new()
        };
        let spw = if sp.is_empty() { 0.0 } else { text_w(ui, &sp, 11.0) + 6.0 };
        let room = rect.right() - 8.0 - x;
        let mut lines: Vec<(String, String, Color32)> = Vec::new();
        if let Some((row, a)) = trying {
            lines.push((self.pb.markers[row].name.clone(), format!("{} · trying", a.dye), self.pb.colour(lib, &a.dye)));
        } else if let Some(s) = shared {
            let dye = self.pb_current().and_then(|r| r.assign[s.a].clone()).unwrap_or_default();
            // the marker that tells them apart, where there is room for it
            let short = super::panel_builder::short_dye(&dye).to_string();
            let long = format!("{short} · by {}", self.pb.markers[s.by].name);
            let fits = super::panel_builder::text_w(ui, &long, 11.0) <= rect.width() - 88.0;
            lines.push((self.pb_label(s.a), if fits { long } else { short }, self.pb.colour(lib, &dye)));
        } else if let Some(r) = room_for {
            lines.push((format!("room: {}", super::panel_builder::short_dye(&r.dye)), self.pb_room_text(r), self.pb.colour(lib, &r.dye)));
        } else {
            for &i in &who {
                let dye = self.pb_current().and_then(|r| r.assign[i].clone()).unwrap_or_default();
                let c = self.pb.colour(lib, &dye);
                lines.push((self.pb.markers[i].name.clone(), dye, c));
            }
        }
        let mut y = rect.center().y - 15.0 * lines.len() as f32;
        for (k, (name, dye, c)) in lines.iter().enumerate() {
            let g = fit(ui, name, 12.0, if room_for.is_some() { theme::muted() } else { strong(ui) }, room - if k == 0 { spw } else { 0.0 });
            p.galley(Pos2::new(x, y), g, theme::text());
            p.circle_filled(Pos2::new(x + 4.0, y + 22.0), 4.0, *c);
            let whole = text_w(ui, dye, 11.0) <= room - 13.0;
            let dye = if whole { dye.clone() } else { super::panel_builder::short_dye(dye) };
            let g = fit(ui, &dye, 11.0, if sel { theme::text() } else { theme::muted() }, room - 13.0);
            p.galley(Pos2::new(x + 13.0, y + 15.0), g, theme::text());
            y += 30.0;
        }
        if lines.is_empty() {
            match kept {
                Some(k) => {
                    icons::paint(p, Rect::from_center_size(Pos2::new(x + 6.0, rect.center().y), Vec2::splat(12.0)), Icon::Lock, theme::muted());
                    let g = fit(ui, &self.pb.markers[k].name, 12.0, theme::muted(), room - 18.0);
                    p.galley(Pos2::new(x + 18.0, rect.center().y - g.size().y / 2.0), g, theme::text());
                }
                None => {
                    let g = fit(ui, if ready { "free" } else { "—" }, 11.0, theme::faint(), room);
                    p.galley(Pos2::new(x, rect.center().y - g.size().y / 2.0), g, theme::text());
                }
            }
        }
        if !sp.is_empty() {
            p.text(Pos2::new(rect.right() - 7.0, rect.top() + 5.0), egui::Align2::RIGHT_TOP, &sp, FontId::proportional(11.0), theme::warn());
        }
        let words = format!(
            "{} {}: {}",
            d.name,
            d.filter.label(),
            if lines.is_empty() { kept.map_or("free".to_string(), |k| self.pb.markers[k].name.clone()) } else { lines.iter().map(|l| if room_for.is_some() { format!("{}, {}", l.0, l.1) } else { format!("{} on {}", l.0, l.1) }).collect::<Vec<_>>().join(", ") }
        );
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &words));
        if resp.drag_started() {
            if let Some(&i) = who.first() {
                acts.push(Act::Drag(Some(i)));
            }
        }
        if over && ui.input(|i| i.pointer.any_released()) {
            if let Some(row) = self.pb.drag {
                acts.push(Act::TryOn(row, det));
            }
        } else if resp.clicked() && self.pb.full.hold.is_some() && !who.is_empty() {
            acts.push(Act::TryOn(self.pb.full.hold.unwrap_or_default(), det));
        } else if resp.clicked() && room_for.is_some() {
            acts.push(Act::Room(if self.pb.full.sel_room == Some(det) { None } else { Some(det) }));
        } else if resp.clicked() {
            if let Some(i) = who.first().copied().or(kept) {
                acts.push(Act::Select(if self.pb.sel == Some(i) { None } else { Some(i) }));
            }
        }
        if self.pb.drag.is_none() {
            let resp = if who.is_empty() { resp } else { resp.on_hover_cursor(egui::CursorIcon::Grab) };
            resp.on_hover_text(if who.is_empty() { words } else { format!("{words}\nDrag to another detector to try it there, or onto a marker to share its colour") });
        }
    }

    // ---------------------------------------------------------------- the selected row

    pub(super) fn pb_selected(&self, ui: &mut egui::Ui, lib: &DyeLibrary, prods: &Products, acts: &mut Vec<Act>) {
        if let Some(r) = self.pb.full.sel_room.and_then(|d| self.pb_room_at(d)) {
            self.pb_room_card(ui, lib, r, acts);
            return;
        }
        let Some(i) = self.pb.sel.filter(|&i| i < self.pb.markers.len()) else {
            card(ui, "Selected row", |_| {}, |ui| theme::caption(ui, "Select a detector or a row to see why its fluorochrome was chosen, what spreads into it, and the alternatives. Drag a marker onto another to let both use one colour."));
            return;
        };
        let m = &self.pb.markers[i];
        let res = self.pb_current();
        let why = res.and_then(|r| r.why[i].as_ref());
        let title = match why {
            Some(w) => format!("{} · {}", self.pb_label(i), self.pb_det_text(w.detector)),
            None => m.name.clone(),
        };
        let mut close = false;
        card(
            ui,
            &title,
            |ui| close = icons::close_button(ui, "Clear the selection").clicked(),
            |ui| {
                self.pb_row_settings(ui, i, acts);
                if m.kind == Kind::Antigen {
                    ui.horizontal(|ui| {
                        let r = ui.label(RichText::new("Same cells as").size(12.0).color(theme::muted()));
                        r.on_hover_text("Antigens found on the same cells: spread between those costs most, so they are kept apart");
                        let w = ui.available_width();
                        self.pb_same_cell(ui, i, w, acts);
                    });
                }
                if let Kind::Reserved(at) = m.kind {
                    theme::caption(
                        ui,
                        match at {
                            Some(d) => format!("{} is kept free: no fluorochrome is suggested there, and none whose brightest detector it is.", self.pb.cyt.detector(d).name),
                            None => "Choose the detector to keep free in the panel table.".into(),
                        },
                    );
                    return;
                }
                let Some(r) = res else {
                    theme::caption(ui, "Suggest fluorochromes to see why, the spread and the alternatives.");
                    return;
                };
                let web = |ui: &mut egui::Ui, acts: &mut Vec<Act>, dye: &str| {
                    if matches!(m.kind, Kind::Antigen | Kind::Dump(_)) && ui.button("Search the web").on_hover_text("Opens your default browser's own search").clicked() {
                        acts.push(Act::Search(self.pb_query(i, dye)));
                    }
                };
                let (Some(dye), Some(w)) = (r.assign[i].as_ref(), why) else {
                    let t = r.unplaced.iter().find(|u| u.0 == i).map_or("not placed", |u| u.1.as_str());
                    ui.add(egui::Label::new(RichText::new(format!("Not placed: {t}.")).size(12.0).color(theme::warn())).wrap());
                    ui.add_space(4.0);
                    web(ui, acts, "");
                    self.pb_alternatives(ui, lib, i, acts);
                    return;
                };
                let label = |k: usize| format!("{} ({})", r.assign[k].as_deref().unwrap_or(""), self.pb.markers[k].name);
                if let Some(s) = self.pb_share_of(i) {
                    self.pb_reading(ui, lib, s, acts);
                }
                small_head(ui, &format!("Why {dye}"));
                kv(ui, "Signal on this instrument", &pct(w.signal), w.signal < 0.5, "What this laser and filter collect of it, against a standard set-up; laser power is left out, as the brightness rating already describes it");
                kv(ui, "Brightness", &w.brightness.map_or("not rated".into(), |b| format!("{b} of 5")), false, "Not rated counts as 3 of 5");
                if let Some(v) = self.pb.full.sif.get(i) {
                    kv(ui, "Its negatives in the panel", &format!("{} as wide as alone", super::panel_room::times(*v)), *v >= sf_core::panel::SIF_MODERATE, "Predicted from the signatures of the whole panel");
                }
                if m.kind == Kind::Antigen {
                    let list = self.pb_products(prods, &m.name, dye);
                    let mut v: Vec<&str> = list.iter().map(|p| p.vendor.as_str()).collect();
                    v.sort_unstable();
                    v.dedup();
                    let t = if list.is_empty() { "not in the product list".into() } else { format!("{} product{}, {} vendor{}", list.len(), if list.len() == 1 { "" } else { "s" }, v.len(), if v.len() == 1 { "" } else { "s" }) };
                    kv(ui, "Sold conjugated to it", &t, false, "");
                }
                if let Some(a) = self.pb.derived_common(dye) {
                    kv(ui, "Across all antigens", sold_word(a), false, "How many antigens and vendors this fluorochrome is sold for in the product list");
                }
                if let Some((c, k)) = w.most_alike {
                    kv(ui, &format!("Most alike: {}", label(k)), &format!("{c:.2}"), c >= 0.9, "Similarity of the two signatures on this cytometer; 0.90 and over is hard to separate");
                }
                kv(ui, "Fluorochromes that fit this row", &w.options.to_string(), false, "");
                if let Some(s) = &self.pb.spread {
                    let top = |mut v: Vec<(usize, f64, f64)>, n: usize| {
                        v.retain(|x| x.0 != i && x.1 > 0.005);
                        v.sort_by(|a, b| b.1.total_cmp(&a.1));
                        v.truncate(n);
                        v
                    };
                    let into = top((0..s.cost.len()).map(|k| (k, s.cost[k][i], s.spill[k][i])).collect(), 4);
                    let out = top((0..s.cost.len()).map(|k| (k, s.cost[i][k], s.spill[i][k])).collect(), 3);
                    small_head(ui, &format!("Spreads into {}", self.pb.cyt.detector(w.detector).name));
                    for (k, c, v) in &into {
                        kv(ui, &format!("{} puts {} here", label(*k), pct(*v)), &format!("{c:.2}"), false, "");
                    }
                    if into.is_empty() {
                        theme::caption(ui, "Nothing above 5% of a signal.");
                    }
                    // the doubt can be settled on the user's own cells when both dyes are in the workspace
                    if let Some(other) = into.iter().filter_map(|(k, ..)| r.assign[*k].as_ref()).find(|d| *d != dye && self.rh_has(d) && self.rh_has(dye)) {
                        if ui.add(egui::Link::new(RichText::new(format!("See {} beside {} in your tubes", super::panel_builder::short_dye(dye), super::panel_builder::short_dye(other))).size(12.0))).clicked() {
                            acts.push(Act::Rehearse(dye.clone(), other.clone()));
                        }
                    }
                    small_head(ui, &format!("{dye} spreads into"));
                    for (k, c, v) in &out {
                        kv(ui, &format!("{} gets {}", label(*k), pct(*v)), &format!("{c:.2}"), false, "");
                    }
                    if out.is_empty() {
                        theme::caption(ui, "Nothing above 5% of a signal.");
                    }
                }
                self.pb_alternatives(ui, lib, i, acts);
                if m.kind == Kind::Antigen && !self.pb_products(prods, &m.name, dye).is_empty() {
                    small_head(ui, "Antibody for the order list");
                    let aw = ui.available_width();
                    self.pb_prod_cell(ui, prods, i, aw, acts);
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    web(ui, acts, dye);
                    if self.pb.markers[self.pb_lead(i)].lock.is_some() && ui.button("Let StreamFLOW choose").on_hover_text("This fluorochrome is your choice; let the suggester pick again").clicked() {
                        acts.push(Act::Lock(i, None));
                    }
                });
            },
        );
        if close {
            acts.push(Act::Select(None));
        }
    }

    /// The selected row's name (an antigen, a reporter, what a detector is kept free for) and its Key mark.
    fn pb_row_settings(&self, ui: &mut egui::Ui, i: usize, acts: &mut Vec<Act>) {
        let m = &self.pb.markers[i];
        ui.horizontal(|ui| {
            let key = m.kind.takes_dye();
            let kw = if key { text_w(ui, "Key", 13.0) + ui.spacing().icon_width + ui.spacing().icon_spacing + 14.0 } else { 0.0 };
            if !matches!(m.kind, Kind::Dump(_)) {
                let id = egui::Id::new(("pb_name", i, m.name.as_str()));
                let mut t: String = ui.data_mut(|d| d.get_temp(id)).unwrap_or_else(|| m.name.clone());
                let r = ui.add(egui::TextEdit::singleline(&mut t).desired_width((ui.available_width() - kw - 12.0).max(60.0)));
                if r.lost_focus() {
                    ui.data_mut(|d| d.remove::<String>(id));
                    if t.trim() != m.name && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        acts.push(Act::Rename(i, t));
                    }
                } else if r.has_focus() {
                    ui.data_mut(|d| d.insert_temp(id, t));
                }
                r.on_hover_text("Rename this row: Enter keeps the name");
            }
            if key {
                let mut k = m.key;
                if ui.checkbox(&mut k, "Key").on_hover_text("Its fluorochrome counts twice in the panel score").changed() {
                    acts.push(Act::Key(i, k));
                }
            }
        });
    }

    /// Every fluorochrome on offer for row `i`, best first; a click keeps one and fits the rest around it.
    fn pb_alternatives(&self, ui: &mut egui::Ui, lib: &DyeLibrary, i: usize, acts: &mut Vec<Act>) {
        let Some(r) = self.pb_current() else { return };
        let alts = &r.alternatives[i];
        small_head(ui, &format!("Alternatives, best first ({})", alts.len()));
        if alts.is_empty() {
            theme::caption(ui, "Nothing is on offer for this row.");
            return;
        }
        let shown = if self.pb.all_alts { alts.len() } else { alts.len().min(6) };
        let antibody = matches!(self.pb.markers[i].kind, Kind::Antigen | Kind::Dump(_));
        egui::ScrollArea::vertical().id_salt(("pb_sel_alts", i)).max_height(300.0).min_scrolled_height(160.0).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 0.0);
            let full = ui.available_width() - if shown > 10 { 10.0 } else { 0.0 };
            let w = full - if antibody { 28.0 } else { 0.0 };
            for a in &alts[..shown] {
                let now = r.assign[i].as_deref() == Some(a.dye.as_str());
                let why = if now {
                    "in the panel".to_string()
                } else if let Some(k) = a.clash {
                    format!("moves {}", self.pb.markers[k].name)
                } else if a.weak {
                    "weak signal".into()
                } else {
                    match a.delta {
                        Some(x) if x >= -0.005 => "as good".into(),
                        Some(x) => format!("−{:.2}", -x),
                        None => String::new(),
                    }
                };
                ui.horizontal(|ui| {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::click());
                    let p = ui.painter();
                    if resp.hovered() || resp.has_focus() {
                        p.rect_filled(rect, 3.0_f32, theme::hover());
                    }
                    p.line_segment([rect.left_top(), rect.right_top()], Stroke::new(1.0_f32, theme::raised()));
                    let ink = if now { strong(ui) } else if a.delta.is_none() { theme::faint() } else { theme::text() };
                    let y = |g: &egui::Galley| rect.center().y - g.size().y / 2.0;
                    let g3 = fit(ui, &why, 11.5, if now { strong(ui) } else { theme::muted() }, w * 0.34);
                    let g2 = fit(ui, &self.pb.cyt.detector(a.detector).name, 11.5, theme::muted(), 44.0);
                    let em = 46.0;
                    let last = 82.0_f32.max(g3.size().x);
                    let room = w - 16.0 - 48.0 - last - 10.0 - em - 6.0;
                    let name = if text_w(ui, &a.dye, 12.0) <= room { a.dye.clone() } else { super::panel_builder::short_dye(&a.dye) };
                    let g1 = fit(ui, &name, 12.0, ink, room);
                    p.circle_filled(Pos2::new(rect.left() + 6.0, rect.center().y), 4.0, self.pb.colour(lib, &a.dye));
                    p.galley(Pos2::new(rect.left() + 15.0, y(&g1)), g1, ink);
                    let xr = rect.right() - 2.0 - g3.size().x;
                    let xd = rect.right() - 2.0 - last;
                    let er = Rect::from_min_size(Pos2::new(xd - 50.0 - em - 6.0, rect.top() + 4.0), Vec2::new(em, 17.0));
                    self.pb.draw_emission(p, er, lib, &a.dye, a.detector);
                    p.galley(Pos2::new(xd - 50.0, y(&g2)), g2, ink);
                    p.galley(Pos2::new(xr, y(&g3)), g3, ink);
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{}, {why}", a.dye)));
                    let tip = format!(
                        "{} on {}: signal {}, brightness {}. {}",
                        a.dye,
                        self.pb_det_text(a.detector),
                        pct(a.signal),
                        a.brightness.map_or("not rated".into(), |b| format!("{b} of 5")),
                        if now { "In the panel: click to keep it whatever else changes." } else { "Click to keep it here and fit the rest around it." }
                    );
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked() {
                        acts.push(Act::Lock(i, Some(a.dye.clone())));
                    }
                    if antibody && icons::button(ui, Icon::Search, 16.0, false, &format!("Search the web for {} on {}", self.pb.markers[i].name, a.dye)).clicked() {
                        acts.push(Act::Search(self.pb_query(i, &a.dye)));
                    }
                });
            }
        });
        if alts.len() > 6 && ui.button(if self.pb.all_alts { "Show the best 6".to_string() } else { format!("Show all {}", alts.len()) }).clicked() {
            acts.push(Act::AllAlts(!self.pb.all_alts));
        }
    }

    // ---------------------------------------------------------------- cells of the panel table

    /// The antigens found on the same cells, as chips; a click opens the list to tick.
    pub(super) fn pb_same_cell(&self, ui: &mut egui::Ui, i: usize, w: f32, acts: &mut Vec<Act>) {
        let m = &self.pb.markers[i];
        if m.kind != Kind::Antigen {
            return;
        }
        let with: Vec<&str> = self.pb.pairs.iter().filter_map(|(a, b)| if *a == m.name { Some(b.as_str()) } else if *b == m.name { Some(a.as_str()) } else { None }).filter(|n| self.pb.markers.iter().any(|x| x.name == *n)).collect();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click());
        let p = ui.painter();
        if resp.hovered() || resp.has_focus() {
            p.rect_filled(rect, 4.0_f32, theme::hover());
        }
        let mut x = rect.left() + 1.0;
        let mut drawn = 0;
        for n in &with {
            let g = fit(ui, n, 11.0, theme::text(), 76.0);
            let cw = g.size().x + 14.0;
            // room for this chip, and for "+n" when more follow
            let more = if drawn + 1 < with.len() { 26.0 } else { 0.0 };
            if x + cw + more > rect.right() {
                break;
            }
            let c = Rect::from_min_size(Pos2::new(x, rect.center().y - 9.0), Vec2::new(cw, 18.0));
            p.rect(c, 9.0_f32, theme::accent_dim(), Stroke::new(1.0_f32, theme::accent()));
            p.galley(Pos2::new(x + 7.0, c.center().y - g.size().y / 2.0), g, theme::text());
            x += cw + 4.0;
            drawn += 1;
        }
        let rest = if with.is_empty() { "add…".to_string() } else if drawn < with.len() { format!("+{}", with.len() - drawn) } else { String::new() };
        if !rest.is_empty() {
            p.text(Pos2::new(x + 2.0, rect.center().y), egui::Align2::LEFT_CENTER, rest, FontId::proportional(11.0), theme::muted());
        }
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Antigens on the same cells as {}", m.name)));
        let popup = egui::Id::new(("pb_same", i));
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if with.is_empty() { format!("Antigens found on the same cells as {}: they get fluorochromes with different spectra", m.name) } else { format!("On the same cells as {}: {}. Click to change.", m.name, with.join(", ")) });
        if resp.clicked() {
            ui.memory_mut(|mem| mem.toggle_popup(popup));
        }
        egui::popup_below_widget(ui, popup, &resp, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            ui.set_min_width(200.0);
            theme::caption(ui, format!("On the same cells as {}", m.name));
            egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                for o in self.pb.markers.iter().filter(|o| o.kind == Kind::Antigen && o.name != m.name) {
                    let mut on = with.contains(&o.name.as_str());
                    if ui.checkbox(&mut on, o.name.as_str()).changed() {
                        acts.push(Act::Pair(m.name.clone(), o.name.clone(), on));
                    }
                }
            });
        });
    }

    /// What is sold for row `i` on its fluorochrome, or a web search when the product list has nothing.
    pub(super) fn pb_sold_cell(&self, ui: &mut egui::Ui, prods: &Products, i: usize, acts: &mut Vec<Act>) {
        let m = &self.pb.markers[i];
        let dye = self.pb_current().and_then(|r| r.assign[i].clone());
        let mut link = |ui: &mut egui::Ui, dye: &str, under: &str| {
            if ui.add(egui::Link::new(RichText::new("Search the web").size(11.5))).on_hover_text("Opens your default browser's own search").clicked() {
                acts.push(Act::Search(self.pb_query(i, dye)));
            }
            if !under.is_empty() {
                sub(ui, under);
            }
        };
        match (&m.kind, dye) {
            (Kind::Reserved(_), _) => {}
            (Kind::Viability { .. } | Kind::Reporter, Some(_)) => {
                sub(ui, "not an antibody");
            }
            (Kind::Viability { .. } | Kind::Reporter, None) => {}
            (Kind::Dump(members), Some(d)) => {
                let n = members.iter().filter(|a| !self.pb_products(prods, a, &d).is_empty()).count();
                if members.is_empty() {
                    sub(ui, "add its antigens");
                } else if n == members.len() {
                    sub(ui, format!("all {n} antigens sold on it"));
                } else {
                    link(ui, &d, &format!("{n} of {} in the product list", members.len()));
                }
            }
            (Kind::Dump(_), None) => {}
            (Kind::Antigen, Some(d)) => {
                let list = self.pb_products(prods, &m.name, &d);
                if list.is_empty() {
                    link(ui, &d, "not in the product list");
                    return;
                }
                let mut v: Vec<&str> = list.iter().map(|p| p.vendor.as_str()).collect();
                v.sort_unstable();
                v.dedup();
                let t = format!("{} product{}, {} vendor{}", list.len(), if list.len() == 1 { "" } else { "s" }, v.len(), if v.len() == 1 { "" } else { "s" });
                let rare = self.pb.derived_common(&d).is_some_and(|a| a < super::panel_builder::RARELY_SOLD);
                ui.add(egui::Label::new(RichText::new(t).size(11.5).color(if rare { theme::warn() } else { theme::muted() })).truncate()).on_hover_text(v.join(", "));
                if rare {
                    ui.label(RichText::new("rarely sold").size(11.0).color(theme::warn())).on_hover_text("Sold for few antigens or by one vendor: check you can get it");
                }
            }
            (Kind::Antigen, None) if self.pb_current().is_some() => link(ui, "", if products_for(prods, &m.name).is_empty() { "not in the product list" } else { "" }),
            (Kind::Antigen, None) => {
                ui.label(RichText::new("—").color(theme::faint()));
            }
        }
    }

    /// The lasers of the instrument, read only: what the dock shows until Edit is pressed.
    pub(super) fn pb_laser_list(&self, ui: &mut egui::Ui) {
        egui::Frame::none().fill(theme::panel_2()).stroke(Stroke::new(1.0_f32, theme::line())).rounding(5.0_f32).inner_margin(egui::Margin::symmetric(8.0, 4.0)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for l in &self.pb.cyt.lasers {
                ui.horizontal(|ui| {
                    swatch(ui, colour(l.nm));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(format!("{} detectors", l.detectors.len())).size(11.0).color(theme::faint()));
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let t = format!("{} {:.0} nm{}", l.name, l.nm, l.power_mw.map(|p| format!(" · {p:.0} mW")).unwrap_or_default());
                            ui.add(egui::Label::new(RichText::new(t).size(12.0)).truncate());
                        });
                    });
                });
            }
        });
    }
}
