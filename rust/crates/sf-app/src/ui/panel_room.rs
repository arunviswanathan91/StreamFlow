//! The Panel Builder when the panel is full (the approved demo of 2026-12-24): two markers read in one colour, what
//! would still fit in an empty detector, the control tubes to stain with the advice on Fc receptors, and dye
//! brightness from the user's own tubes. The maths is `sf_core::panelroom`; the instrument, the table and the
//! selected row it adds to are `panel_result` and `panel_builder`.

use super::panel_builder::{short_dye, sub, swatch, text_w, Act, Tab};
use super::panel_result::{card, seg, TryMove};
use super::{theme, App};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use sf_core::dyelib::DyeLibrary;
use sf_core::panelbuild::{self as pb, DetRef, Kind};
use sf_core::panelroom::{self as pr, FcAdvice, MyBrightness, Room, Share};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Fluorochromes sold for less than this are not offered for an empty detector.
const COMMON: f64 = 0.15;

/// What the screen keeps about a full panel.
#[derive(Default)]
pub struct Full {
    /// Two markers in one colour and the marker that tells them apart, by name.
    pub shares: Vec<[String; 3]>,
    pub fc_block: bool,
    /// Without a block: isotype tubes too, as a check for sticking.
    pub isotypes: bool,
    /// The markers whose FMO tubes were picked; `None`: the dim ones.
    pub fmo: Option<BTreeSet<String>>,
    /// The user's tubes (dye, stain index), and whether their brightness is used.
    pub tubes: Vec<(String, f64)>,
    pub own: bool,
    pub(super) mine: Option<(String, Result<(MyBrightness, Arc<DyeLibrary>), String>)>,
    /// Of the current suggestion: what fits in the empty detectors, and each row's spread factor in the panel.
    pub room: Vec<Room>,
    pub sif: Vec<f64>,
    /// The empty detector shown in Selected row.
    pub sel_room: Option<DetRef>,
    /// A row without a detector, picked up by a click.
    pub hold: Option<usize>,
    /// The marker chosen to tell the pair being tried apart.
    pub by: Option<String>,
}

/// A spread factor as it is written: "2.1×".
pub(super) fn times(x: f64) -> String {
    if x.is_finite() {
        format!("{x:.1}×")
    } else {
        "∞".into()
    }
}

fn warn_box(ui: &mut egui::Ui, text: &str) {
    egui::Frame::none().fill(theme::warn_bg()).rounding(4.0_f32).inner_margin(egui::Margin::symmetric(8.0, 5.0)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(text).size(12.0).color(theme::warn())).wrap());
    });
    ui.add_space(4.0);
}

fn note(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(theme::muted())).wrap());
}

fn plain(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(theme::text())).wrap());
}

impl App {
    // ---------------------------------------------------------------- two markers in one colour

    fn pb_row(&self, name: &str) -> Option<usize> {
        self.pb.markers.iter().position(|m| m.name == name)
    }

    /// The shared colours as rows of the panel (those whose three markers are all in it).
    pub(super) fn pb_shares(&self) -> Vec<Share> {
        self.pb.full.shares.iter().filter_map(|[a, b, by]| Some(Share { a: self.pb_row(a)?, b: self.pb_row(b)?, by: self.pb_row(by)? })).collect()
    }

    pub(super) fn pb_share_of(&self, i: usize) -> Option<Share> {
        self.pb_shares().into_iter().find(|s| s.a == i || s.b == i)
    }

    /// The row whose settings a shared colour follows: the first of the pair, else the row itself.
    pub(super) fn pb_lead(&self, i: usize) -> usize {
        self.pb_share_of(i).map_or(i, |s| s.a)
    }

    /// "CD8 or IgD" for a shared colour, else the row's name.
    pub(super) fn pb_label(&self, i: usize) -> String {
        let n = |k: usize| self.pb.markers[k].name.as_str();
        self.pb_share_of(i).map_or_else(|| n(i).to_string(), |s| format!("{} or {}", n(s.a), n(s.b)))
    }

    /// Let go of shared colours the panel no longer allows; says which and why.
    pub(super) fn pb_prune_shares(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        while let Some((k, why)) = self.pb.full.shares.iter().enumerate().find_map(|(k, [a, b, by])| {
            let why = match (self.pb_row(a), self.pb_row(b), self.pb_row(by)) {
                (Some(a), Some(b), Some(by)) => pr::share_problem(&self.pb.markers, &self.pb.pairs, &self.pb_shares(), Share { a, b, by })?,
                _ => "a marker of the pair is no longer in the panel".into(),
            };
            Some((k, why))
        }) {
            let [a, b, _] = self.pb.full.shares.remove(k);
            out.push(format!("{a} and {b} no longer share a colour: {why}."));
        }
        out
    }

    /// Why row `i` cannot share the colour of row `k`, whatever tells them apart.
    fn pb_refuse(&self, i: usize, k: usize) -> Option<String> {
        // a colour both can have: something must be sold on the same fluorochrome for both
        let offers = &self.pb.derived.offers;
        if let (Some(a), Some(b)) = (offers.get(i), offers.get(k)) {
            if !a.iter().any(|d| b.contains(d)) {
                return Some(format!("no fluorochrome is on offer for both {} and {}", self.pb.markers[i].name, self.pb.markers[k].name));
            }
        }
        let shares = self.pb_shares();
        let mut first = None;
        for by in (0..self.pb.markers.len()).filter(|&by| by != i && by != k && self.pb.markers[by].kind == Kind::Antigen) {
            match pr::share_problem(&self.pb.markers, &self.pb.pairs, &shares, Share { a: k, b: i, by }) {
                None => return None,
                Some(p) => first = first.or(Some(p)),
            }
        }
        Some(first.unwrap_or_else(|| "it takes a third marker to tell the two apart".into()))
    }

    /// Whether the row being dragged or held could share the colour read in the cell of `who`.
    pub(super) fn pb_could_share(&self, who: &[usize]) -> bool {
        self.pb.drag.or(self.pb.full.hold).is_some_and(|i| who.first().is_some_and(|&k| k != i && self.pb_refuse(i, k).is_none()))
    }

    /// The marker of the panel that would tell row `i` and the row read in `det` apart, when one is known.
    pub(super) fn pb_teller(&self, i: usize, det: DetRef) -> Option<String> {
        let k = self.pb_occupants(det).first().copied()?;
        pr::best_teller(&self.pb.markers, &self.pb.pairs, &self.pb_shares(), k, i).map(|b| self.pb.markers[b].name.clone())
    }

    /// Under a row being tried on another's detector: they can share its colour instead, or why not.
    pub(super) fn pb_share_line(&self, ui: &mut egui::Ui, t: &TryMove, acts: &mut Vec<Act>) {
        let Some(k) = self.pb_occupants(t.det).into_iter().find(|&k| k != t.row) else { return };
        let (i, name) = (t.row, |r: usize| self.pb.markers[r].name.as_str());
        ui.end_row();
        if let Some(why) = self.pb_refuse(i, k) {
            ui.label(RichText::new(format!("They cannot share one colour: {why}.")).size(12.0).color(theme::muted()));
            return;
        }
        ui.label(RichText::new(format!("Or is {} never on the same cell as {}? Then both can be read in one colour, told apart by", name(i), name(k))).color(theme::text()));
        let shares = self.pb_shares();
        let by = self.pb.full.by.as_deref();
        theme::combo("pb_share_by").width(96.0).selected_text(by.unwrap_or("choose")).show_ui(ui, |ui| {
            for (b, m) in self.pb.markers.iter().enumerate() {
                if m.kind == Kind::Antigen && pr::share_problem(&self.pb.markers, &self.pb.pairs, &shares, Share { a: k, b: i, by: b }).is_none() && ui.selectable_label(by == Some(m.name.as_str()), m.name.as_str()).clicked() {
                    acts.push(Act::ShareBy(m.name.clone()));
                }
            }
        });
        let ok = by.and_then(|b| self.pb_row(b)).filter(|&b| pr::share_problem(&self.pb.markers, &self.pb.pairs, &shares, Share { a: k, b: i, by: b }).is_none());
        if ui.add_enabled(ok.is_some(), egui::Button::new(RichText::new("Share the colour").strong())).on_disabled_hover_text("Choose a marker found on one of the two cell types only").clicked() {
            acts.push(Act::Share(k, i, ok.unwrap_or(k)));
        }
    }

    pub(super) fn pb_do_share(&mut self, a: usize, b: usize, by: usize) {
        let n = |k: usize| self.pb.markers[k].name.clone();
        let trio = [n(a), n(b), n(by)];
        let was = self.pb.result.as_ref().map_or(0, |r| r.1.placed());
        // one colour, one choice: the pair follows its first row
        let lock = self.pb.markers[b].lock.take();
        if self.pb.markers[a].lock.is_none() {
            self.pb.markers[a].lock = lock;
        }
        let said = format!("{} and {} share a colour", trio[0], trio[1]);
        self.pb.full.shares.push(trio);
        self.pb.sel = Some(a);
        self.pb.full.sel_room = None;
        self.pb_suggest();
        let now = self.pb.result.as_ref().map_or(0, |r| r.1.placed()).saturating_sub(was);
        self.status = match now {
            0 => format!("{said}. The panel was fitted again; no more rows could be placed."),
            _ => format!("{said}. The panel was fitted again: {now} more row{} placed.", if now == 1 { "" } else { "s" }),
        };
    }

    /// In the selected row: how a colour read for two markers is told apart, drawn as the plot that does it.
    pub(super) fn pb_reading(&self, ui: &mut egui::Ui, lib: &DyeLibrary, s: Share, acts: &mut Vec<Act>) {
        let n = |k: usize| self.pb.markers[k].name.as_str();
        let dye = self.pb_current().and_then(|r| r.assign[s.a].clone()).unwrap_or_default();
        ui.add_space(6.0);
        if let Some(on_a) = pr::told_by_a(&self.pb.markers, &self.pb.pairs, s) {
            let (hi, lo) = if on_a { (n(s.a), n(s.b)) } else { (n(s.b), n(s.a)) };
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 168.0), Sense::hover());
            super::picture::here(ui, "room", "Panel", rect);
            let p = ui.painter_at(rect);
            let ink = Color32::from_gray(34);
            p.rect(rect, 4.0_f32, Color32::WHITE, Stroke::new(1.0_f32, theme::line()));
            let f = Rect::from_min_max(rect.min + Vec2::new(30.0, 10.0), rect.max - Vec2::new(10.0, 28.0));
            let at = |x: f32, y: f32| Pos2::new(f.left() + x * f.width(), f.bottom() - y * f.height());
            let grey = Color32::from_rgb(102, 102, 119);
            let c = self.pb.colour(lib, &dye);
            for (x, y, col) in [(0.24, 0.25, grey), (0.24, 0.75, grey), (0.74, 0.75, c), (0.74, 0.25, c)] {
                for (k, a) in [(1.0, 0.3), (0.6, 0.45)] {
                    p.add(egui::Shape::ellipse_filled(at(x, y), Vec2::new(f.width() * 0.12, f.height() * 0.13) * k, col.gamma_multiply(a)));
                }
            }
            p.extend(egui::Shape::dashed_line(&[at(0.49, 0.0), at(0.49, 1.0)], Stroke::new(1.0_f32, Color32::from_gray(150)), 3.0, 3.0));
            p.extend(egui::Shape::dashed_line(&[at(0.0, 0.5), at(1.0, 0.5)], Stroke::new(1.0_f32, Color32::from_gray(150)), 3.0, 3.0));
            p.add(egui::Shape::line(vec![f.left_top(), f.left_bottom(), f.right_bottom()], Stroke::new(1.0_f32, ink)));
            let font = FontId::proportional(11.5);
            for (y, t) in [(0.75, hi), (0.25, lo)] {
                p.text(at(0.74, y), Align2::CENTER_CENTER, theme::elide_middle(ui, t, &font, f.width() * 0.48), font.clone(), ink);
            }
            let x = theme::elide_middle(ui, &format!("{}: {} or {}", short_dye(&dye), n(s.a), n(s.b)), &font, f.width());
            p.text(Pos2::new(f.center().x, rect.bottom() - 6.0), Align2::CENTER_BOTTOM, x, font.clone(), ink);
            let y = theme::elide_middle(ui, n(s.by), &font, f.height());
            let g = ui.fonts(|q| q.layout_no_wrap(y, font.clone(), ink));
            p.add(egui::epaint::TextShape::new(Pos2::new(rect.left() + 8.0, f.center().y + g.size().x / 2.0), g, ink).with_angle(-std::f32::consts::FRAC_PI_2));
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, format!("{hi} cells are high in {}, {lo} cells low", n(s.by))));
        }
        note(ui, &format!("How you will read it: {} says which of the two a bright cell carries. A sketch, not data. Doublets of the two cell types look like both, so gate single cells first.", n(s.by)));
        if let Some(t) = pr::share_stray(&self.pb.markers, &self.pb.pairs, s).filter(|_| self.pb.species == "human") {
            ui.add_space(3.0);
            warn_box(ui, &t);
        }
        if ui.button("Give each its own colour").clicked() {
            acts.push(Act::Unshare(s.a));
        }
    }

    // ---------------------------------------------------------------- under the instrument, and an empty detector

    /// The rows no detector was left for, to drop on a marker that can share its colour.
    pub(super) fn pb_left_over(&self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let Some(r) = self.pb_current().filter(|r| !r.unplaced.is_empty()) else { return };
        let left: Vec<usize> = r.unplaced.iter().map(|u| u.0).filter(|&i| self.pb.markers[i].kind == Kind::Antigen).collect();
        if left.is_empty() {
            return;
        }
        theme::rule(ui);
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("No detector left for").size(12.0).color(theme::muted()));
            for i in left {
                let m = &self.pb.markers[i];
                let on = self.pb.full.hold == Some(i);
                let w = text_w(ui, &m.name, 12.0) + 20.0;
                if ui.available_size_before_wrap().x < w {
                    ui.end_row();
                }
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click_and_drag());
                let p = ui.painter();
                p.rect_filled(rect, 4.0_f32, theme::warn_bg());
                let q = rect.shrink(0.5);
                let line = Stroke::new(if on || resp.has_focus() { 2.0_f32 } else { 1.0 }, theme::warn());
                if on {
                    p.rect_stroke(q, 4.0_f32, line);
                } else {
                    p.extend(egui::Shape::dashed_line(&[q.left_top(), q.right_top(), q.right_bottom(), q.left_bottom(), q.left_top()], line, 3.0, 3.0));
                }
                p.text(rect.center(), Align2::CENTER_CENTER, &m.name, FontId::proportional(12.0), theme::warn());
                resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, on, format!("{}: no detector left", m.name)));
                if resp.drag_started() {
                    acts.push(Act::Drag(Some(i)));
                } else if resp.clicked() {
                    acts.push(Act::Hold(if on { None } else { Some(i) }));
                }
                resp.on_hover_cursor(egui::CursorIcon::Grab);
            }
            let t = match self.pb.full.hold {
                Some(i) => format!("Now click the marker {} can share a colour with.", self.pb.markers[i].name),
                None => "Drop one on a marker that is never on the same cell: they share its colour.".into(),
            };
            ui.add(egui::Label::new(RichText::new(t).size(12.0).color(theme::muted())).wrap());
        });
    }

    pub(super) fn pb_room_at(&self, det: DetRef) -> Option<&Room> {
        self.pb.full.room.iter().find(|r| r.detector == det).filter(|_| self.pb_current().is_some())
    }

    /// The widest negatives of the panel, against each dye alone.
    pub(super) fn pb_widest(&self) -> f64 {
        self.pb.full.sif.iter().copied().fold(1.0, f64::max)
    }

    /// The empty detector picked on the instrument: what would fit there and what it costs.
    pub(super) fn pb_room_card(&self, ui: &mut egui::Ui, lib: &DyeLibrary, r: &Room, acts: &mut Vec<Act>) {
        let mut close = false;
        card(ui, &format!("Room in {}", self.pb_det_text(r.detector)), |ui| close = super::icons::close_button(ui, "Clear the selection").clicked(), |ui| {
            super::panel_result::kv(ui, "Calmest fluorochrome here", &r.dye, false, "Of the fluorochromes antibodies are commonly sold on, the one that widens this panel least");
            super::panel_result::kv(ui, "Its own negatives", &format!("{} as wide", times(r.own)), false, "Against the same fluorochrome alone");
            super::panel_result::kv(ui, "Widest negatives of the panel", &format!("{} → {}", times(self.pb_widest()), times(r.worst)), r.worst >= sf_core::panel::SIF_MODERATE, "Now, and with it added");
            super::panel_result::kv(ui, "Most disturbed", &format!("{}, {} → {}", self.pb_label(r.hurts.0), times(self.pb.full.sif.get(r.hurts.0).copied().unwrap_or(1.0)), times(r.hurts.1)), false, "");
            let (e, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::hover());
            self.pb.draw_emission(ui.painter(), e, lib, &r.dye, r.detector);
            ui.add_space(4.0);
            let id = egui::Id::new("pb_room_name");
            let mut t: String = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
            ui.horizontal(|ui| {
                let e = ui.add(egui::TextEdit::singleline(&mut t).desired_width((ui.available_width() - 76.0).max(60.0)).hint_text("Antigen to add here"));
                let enter = e.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.add_enabled(!t.trim().is_empty(), egui::Button::new("Add")).clicked() || enter) && !t.trim().is_empty() {
                    acts.push(Act::AddAt(t.trim().to_string(), r.detector));
                    t.clear();
                }
            });
            ui.data_mut(|d| d.insert_temp(id, t));
        });
        if close {
            acts.push(Act::Room(None));
        }
    }

    /// Add an antigen and keep it in `det`, on the best fluorochrome sold for it that reads there.
    pub(super) fn pb_add_at(&mut self, name: String, det: DetRef) {
        let n = self.pb.markers.len();
        self.pb_apply(vec![Act::AddMarker(name)]);
        if self.pb.markers.len() == n {
            return; // it is in the panel already: the status says so
        }
        self.pb_suggest();
        let there = self.pb.result.as_ref().and_then(|(_, r)| {
            let here = || r.alternatives[n].iter().filter(|a| a.detector == det);
            here().find(|a| a.delta.is_some() && a.clash.is_none()).or(here().find(|a| a.clash.is_none())).map(|a| a.dye.clone())
        });
        let (who, at) = (self.pb.markers[n].name.clone(), self.pb.cyt.detector(det).name.clone());
        self.pb.sel = Some(n);
        self.pb.full.sel_room = None;
        match there {
            Some(d) => {
                self.pb_apply(vec![Act::Lock(n, Some(d.clone()))]);
                self.status = format!("Added {who} on {d} in {at}.");
            }
            None => self.status = format!("Added {who}. Nothing on offer for it reads best in {at}, so the suggester placed it."),
        }
    }

    // ---------------------------------------------------------------- species, Fc block and brightness, in Setup

    pub(super) fn pb_fc_setup(&self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let mouse = self.pb.species == "mouse";
        let mut on = self.pb.full.fc_block;
        ui.add_space(4.0);
        if ui.checkbox(&mut on, if mouse { "CD16/CD32 Fc block" } else { "Human Fc block" }).on_hover_text("Stops antibodies sticking to Fc receptors instead of their antigen").changed() {
            acts.push(Act::FcBlock(on));
        }
        let f = self.pb_fc();
        theme::caption(ui, if on && !f.block.is_empty() { f.block } else if on { "Blocked before the antibodies.".into() } else { "Not chosen. Antibodies can stick to Fc receptors and look like staining: a block is the way to stop it.".into() });
    }

    /// The brightness from the user's tubes and the library that carries it; an error says what is missing.
    pub(super) fn pb_mine(&mut self, lib: &Arc<DyeLibrary>, lib_id: u64) -> Option<Result<(MyBrightness, Arc<DyeLibrary>), String>> {
        let f = &mut self.pb.full;
        if !f.own || f.tubes.is_empty() {
            return None;
        }
        let key = format!("{lib_id}|{:?}", f.tubes);
        if f.mine.as_ref().is_none_or(|(k, _)| *k != key) {
            let r = pr::my_brightness(&f.tubes, lib).map(|m| {
                let l = Arc::new(pr::with_my_brightness(lib, &m));
                (m, l)
            });
            f.mine = Some((key, r));
        }
        f.mine.as_ref().map(|m| m.1.clone())
    }

    /// The tubes last measured in Assays, one line per dye: only when all of them stain one marker.
    pub(super) fn pb_assay_tubes(&self, lib: &DyeLibrary) -> Vec<(String, f64)> {
        let mut out: Vec<(String, f64)> = Vec::new();
        for r in self.assays.bright.iter().filter(|b| b.same).flat_map(|b| &b.rows).filter(|r| !r.unclean() && r.sep.stain_index > 0.0) {
            let tube = r.name.strip_suffix(".fcs").unwrap_or(&r.name);
            if let Some(d) = lib.match_label(tube).or_else(|| lib.match_label(&r.channel)) {
                if !out.iter().any(|o| o.0 == d.name) {
                    out.push((d.name.clone(), r.sep.stain_index));
                }
            }
        }
        out
    }

    pub(super) fn pb_brightness_setup(&mut self, ui: &mut egui::Ui, lib: &Arc<DyeLibrary>, lib_id: u64, acts: &mut Vec<Act>) {
        theme::section(ui, "Dye brightness from");
        let own = self.pb.full.own;
        if let Some(k) = seg(ui, &[("Database", "General ratings, 1 to 5"), ("My tubes", "Single stains of one marker, measured on your cytometer")], usize::from(own)) {
            acts.push(Act::Own(k == 1));
        }
        if !own {
            theme::caption(ui, "General ratings, 1 to 5. Tubes measured in Assays ▸ Brightness can take their place.");
            return;
        }
        let measured = self.pb_assay_tubes(lib);
        if !measured.is_empty() && measured != self.pb.full.tubes && ui.button(format!("Use the {} tubes in Assays ▸ Brightness", measured.len())).clicked() {
            acts.push(Act::OwnTubes(measured.clone()));
        }
        match self.pb_mine(lib, lib_id) {
            None => {
                theme::caption(ui, "No tubes yet. Measure single stains of one marker in Assays ▸ Brightness, with \"Every tube stains the same marker\" ticked. Until then the database's ratings count.");
                if ui.button("Open Assays").clicked() {
                    acts.push(Act::OpenAssays);
                }
            }
            Some(Err(e)) => warn_box(ui, &format!("Not used: {e}. The database's ratings count.")),
            Some(Ok((m, _))) => {
                theme::caption(ui, format!("{} single stains, put on the database's scale by the {} dyes both have. Dyes you have not measured keep the database's rating.", m.dyes.len(), m.shared));
                if m.shared < 5 {
                    // tested on public stain indices, other labs as the database: with 3 dyes, one that is 3 times off moves
                    // the scale by over half a rating in 25 % of draws; with 5, in 8 %
                    theme::caption(ui, format!("With only {} dyes in common, one odd tube can shift every rating. Five or more is safer.", m.shared));
                }
                let changed: Vec<_> = m.dyes.iter().filter(|d| d.3 != Some(d.2)).collect();
                if changed.is_empty() {
                    theme::caption(ui, "Every rating is the same as the database's.");
                    return;
                }
                egui::Grid::new("pb_own").num_columns(3).spacing([12.0, 2.0]).show(ui, |ui| {
                    for h in ["Changed", "Database", "Yours"] {
                        ui.label(RichText::new(h).size(11.0).color(theme::muted()));
                    }
                    ui.end_row();
                    for d in changed {
                        ui.label(RichText::new(short_dye(&d.0)).size(12.0));
                        ui.label(RichText::new(d.3.map_or("—".into(), |b| b.to_string())).size(12.0).color(theme::muted()));
                        ui.label(RichText::new(d.2.to_string()).size(12.0).strong()).on_hover_text(format!("Stain index {:.1}", d.1));
                        ui.end_row();
                    }
                });
            }
        }
    }

    // ---------------------------------------------------------------- after a fit

    /// What the current suggestion leaves room for, and how wide each row's negatives get in it.
    pub(super) fn pb_measure(&mut self, r: &pb::Suggestion, lib: &DyeLibrary, common: &pb::Sold) {
        let mut sif = vec![1.0; self.pb.markers.len()];
        let (rows, m, d) = pb::signature_matrix(&r.assign, lib, &self.pb.cyt);
        if let Ok(h) = sf_core::panel::hotspots(&m, d, rows.len()) {
            rows.iter().zip(&h.sif).for_each(|(i, v)| sif[*i] = *v);
        }
        for s in self.pb_shares() {
            let v = sif[s.a].max(sif[s.b]);
            (sif[s.a], sif[s.b]) = (v, v);
        }
        let mut dyes: Vec<String> = common.iter().filter(|x| *x.1 >= COMMON).map(|x| x.0.clone()).collect();
        if dyes.is_empty() {
            dyes = pb::database_offers(&self.pb.cyt, lib, 3);
        }
        self.pb.full.room = if r.placed() > 0 { pr::room(&r.assign, &self.pb.markers, &dyes, lib, &self.pb.cyt) } else { Vec::new() };
        self.pb.full.sif = sif;
        self.pb.full.sel_room = None;
        self.pb.full.hold = None;
    }

    // ---------------------------------------------------------------- the tubes to stain

    pub(super) fn pb_fc(&self) -> FcAdvice {
        self.pb_current().map(|r| pr::fc_advice(&self.pb.markers, &r.assign, self.pb.species == "mouse", self.pb.full.fc_block)).unwrap_or_default()
    }

    /// The isotype control tubes when they were asked for: one per fluorochrome, with the rows whose antibodies it stands for.
    pub(crate) fn pb_isotypes(&self) -> Vec<(String, String)> {
        let Some(r) = self.pb_current().filter(|_| self.pb.full.isotypes) else { return Vec::new() };
        let mut out: Vec<(String, String)> = Vec::new();
        for i in self.pb_fc().isotype {
            if let Some(d) = r.assign[i].clone().filter(|d| !out.iter().any(|o| o.0 == *d)) {
                out.push((d, self.pb_label(i)));
            }
        }
        out
    }

    pub(crate) fn pb_fmo(&self) -> Vec<pr::Fmo> {
        match (self.pb_current(), &self.pb.spread) {
            (Some(r), Some(s)) => pr::fmo_order(&self.pb.markers, &r.assign, s),
            _ => Vec::new(),
        }
    }

    /// The FMO rows whose tubes are to be stained: the user's picks, else the dim markers (every one when none is dim).
    fn pb_fmo_picked(&self, f: &[pr::Fmo]) -> Vec<usize> {
        let dim = f.iter().any(|q| q.dim);
        f.iter().filter(|q| match &self.pb.full.fmo { Some(p) => p.contains(&self.pb.markers[q.row].name), None => q.dim || !dim }).map(|q| q.row).collect()
    }

    pub(super) fn pb_fmo_toggle(&mut self, row: usize) {
        let f = self.pb_fmo();
        let mut on: BTreeSet<String> = self.pb_fmo_picked(&f).into_iter().map(|i| self.pb.markers[i].name.clone()).collect();
        let n = self.pb.markers[row].name.clone();
        if !on.remove(&n) {
            on.insert(n);
        }
        self.pb.full.fmo = Some(on);
    }

    /// Every control tube, one per line, as they are written on the rack.
    pub(crate) fn pb_tube_list(&self) -> Vec<String> {
        let Some(r) = self.pb_current() else { return Vec::new() };
        let mut out = vec!["Unstained".to_string()];
        let mut seen: Vec<&String> = Vec::new();
        for (i, d) in r.assign.iter().enumerate() {
            if let Some(d) = d.as_ref().filter(|d| !seen.contains(d)) {
                seen.push(d);
                out.push(format!("Single stain: {d} ({})", self.pb_label(i)));
            }
        }
        let f = self.pb_fmo();
        out.extend(self.pb_fmo_picked(&f).into_iter().map(|i| format!("FMO: all but {} ({})", self.pb_label(i), r.assign[i].as_deref().unwrap_or(""))));
        out.extend(self.pb_isotypes().into_iter().map(|(d, who)| format!("Isotype control, for sticking only: {d}, for {who}")));
        out
    }

    /// The tab Tubes to stain.
    pub(super) fn pb_tubes(&self, ui: &mut egui::Ui, lib: &DyeLibrary, acts: &mut Vec<Act>) {
        if self.pb_current().is_none() {
            theme::caption(ui, if self.pb.result.is_some() { "The inputs changed: suggest again." } else { "Suggest fluorochromes first: the tubes follow from the panel." });
            return;
        }
        let (fmo, iso) = (self.pb_fmo(), self.pb_isotypes());
        let picked = self.pb_fmo_picked(&fmo);
        let list = self.pb_tube_list();
        let single = list.len() - 1 - picked.len() - iso.len();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{} control tubes", list.len())).strong());
            let i = if iso.is_empty() { String::new() } else { format!(", {} isotype", iso.len()) };
            ui.label(RichText::new(format!("· 1 unstained, {single} single stains, {} FMO{i}", picked.len())).size(12.0).color(theme::muted()));
            if ui.small_button("Copy the list").clicked() {
                acts.push(Act::CopyTubes);
            }
        });
        ui.add_space(8.0);
        self.pb_sticking(ui, lib, &iso, acts);
        card(ui, "FMO tubes, dim markers first", |_| {}, |ui| {
            if fmo.is_empty() {
                theme::caption(ui, "No marker of this panel receives light from another: no FMO tube is called for.");
                return;
            }
            let top = fmo.iter().map(|q| q.received).fold(0.0, f64::max);
            for q in &fmo {
                self.pb_fmo_row(ui, q, top, picked.contains(&q.row), acts);
            }
            ui.add_space(6.0);
            let dim = fmo.iter().filter(|q| q.dim).count();
            let first = match dim {
                0 => "No marker here is marked dim, so all are ticked.".to_string(),
                1 => "The dim marker needs its tube: its cutoff cannot be seen without it.".to_string(),
                n => format!("The {n} dim markers need theirs: their cutoff cannot be seen without it."),
            };
            note(ui, &format!("{first} Add the tube of every marker whose cutoff decides your result: click its row. The bars show which markers send light there; they do not tell which tube you can skip."));
        });
    }

    fn pb_sticking(&self, ui: &mut egui::Ui, lib: &DyeLibrary, iso: &[(String, String)], acts: &mut Vec<Act>) {
        let f = self.pb_fc();
        if f.block.is_empty() {
            return;
        }
        let on = self.pb.full.fc_block;
        card(ui, if on { "Fc receptors: blocked" } else { "Fc receptors: not blocked" }, |_| {}, |ui| {
            if on {
                plain(ui, &f.block);
            } else {
                warn_box(ui, "Antibodies can stick to Fc receptors, most of all on monocytes and macrophages, and look like staining.");
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("Block them: {}", f.block)).size(12.0).strong());
                    if ui.button("Use the block").clicked() {
                        acts.push(Act::FcBlock(true));
                    }
                });
                ui.add_space(4.0);
                let mut check = self.pb.full.isotypes;
                if ui.checkbox(&mut check, RichText::new("No block at hand: check for sticking with isotype controls").size(12.0)).on_hover_text("Optional. One tube per fluorochrome of the dim antigens").changed() {
                    acts.push(Act::Isotypes(check));
                }
                for (d, who) in iso {
                    ui.horizontal(|ui| {
                        swatch(ui, self.pb.colour(lib, d));
                        ui.label(RichText::new(short_dye(d)).size(12.0).strong());
                        ui.add(egui::Label::new(RichText::new(format!("isotype of the {who} antibod{}", if who.contains(" or ") { "ies" } else { "y" })).size(12.0).color(theme::muted())).truncate());
                    });
                }
                if !iso.is_empty() {
                    note(ui, pr::ISOTYPE_NOTE);
                }
            }
            for n in &f.notes {
                ui.add_space(3.0);
                note(ui, n);
            }
        });
    }

    fn pb_fmo_row(&self, ui: &mut egui::Ui, q: &pr::Fmo, top: f64, on: bool, acts: &mut Vec<Act>) {
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
        let p = ui.painter_at(rect);
        if resp.hovered() || resp.has_focus() {
            p.rect_filled(rect, 3.0_f32, theme::hover());
        }
        p.line_segment([rect.left_top(), rect.right_top()], Stroke::new(1.0_f32, theme::raised()));
        let y = rect.center().y;
        let b = Rect::from_center_size(Pos2::new(rect.left() + 12.0, y), Vec2::splat(14.0));
        p.rect(b, 3.0_f32, if on { theme::accent_dim() } else { theme::input() }, Stroke::new(1.0_f32, if on { theme::accent() } else { theme::line() }));
        if on {
            super::icons::paint(&p, b.shrink(1.0), super::icons::Icon::Check, theme::text());
        }
        let label = self.pb_label(q.row);
        let font = FontId::proportional(12.0);
        let (nw, fw) = ((w * 0.2).clamp(96.0, 170.0), (w * 0.3).clamp(110.0, 260.0));
        let ink = if on { theme::text() } else { theme::muted() };
        p.text(Pos2::new(rect.left() + 28.0, y), Align2::LEFT_CENTER, theme::elide_middle(ui, &label, &font, nw - 6.0), font.clone(), ink);
        // who sends light here: one block each, as long as its share
        let sum: f64 = q.from.iter().map(|g| g.1).sum();
        let (x0, bw) = (rect.left() + 28.0 + nw, w - 28.0 - nw - fw - 10.0);
        let mut x = x0;
        for (n, g) in q.from.iter().enumerate() {
            let len = if sum > 0.0 && top > 0.0 { bw * (q.received / top * g.1 / sum) as f32 } else { 0.0 };
            let a = if !on { 0.25 } else if n % 2 == 0 { 0.75 } else { 0.5 };
            p.rect_filled(Rect::from_min_max(Pos2::new(x, y - 6.0), Pos2::new((x + len - 1.0).max(x), y + 6.0)), 1.0_f32, theme::muted().gamma_multiply(a));
            x += len;
        }
        let names: Vec<String> = q.from.iter().map(|g| self.pb_label(g.0)).collect();
        let from = format!("from {}", names[..names.len().min(3)].join(", "));
        p.text(Pos2::new(rect.right() - fw, y), Align2::LEFT_CENTER, theme::elide_middle(ui, &from, &font, fw - 4.0), font, theme::muted());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, on, format!("FMO tube for {label}")));
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("Everything but {label}. Light comes from {}.", names.join(", "))).clicked() {
            acts.push(Act::Fmo(q.row));
        }
    }

    /// At the end of the bar over the result: shared colours, the widest negatives, and the Fc block.
    pub(super) fn pb_full_summary(&self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let say = |ui: &mut egui::Ui, t: String| ui.label(RichText::new(t).size(12.0).color(theme::muted()));
        let k = self.pb_shares().len();
        if k > 0 {
            say(ui, format!("· {k} colour{} read for two markers", if k > 1 { "s" } else { "" }));
        }
        say(ui, format!("· widest negatives {}", times(self.pb_widest()))).on_hover_text("How many times wider the most disturbed fluorochrome's negatives get in this panel than alone, predicted");
        if self.pb.full.fc_block {
            say(ui, "· Fc receptors blocked".into());
        } else {
            if !self.pb_fc().block.is_empty() && ui.add(egui::Link::new(RichText::new("· Fc receptors not blocked").size(12.0).color(theme::warn()))).on_hover_text("Opens Tubes to stain").clicked() {
                acts.push(Act::Go(Tab::Tubes));
            }
        }
    }

    /// The second line of an empty detector's cell: how much wider the panel's widest negatives would get.
    pub(super) fn pb_room_text(&self, r: &Room) -> String {
        format!("{} → {} wide", times(self.pb_widest()), times(r.worst))
    }

    /// What the rail says for a shared row in the table.
    pub(super) fn pb_shared_sub(&self, ui: &mut egui::Ui, i: usize) {
        if let Some(s) = self.pb_share_of(i) {
            let mate = if s.a == i { s.b } else { s.a };
            sub(ui, format!("shared with {}", self.pb.markers[mate].name)).on_hover_text(format!("Both are read in this colour; {} tells them apart", self.pb.markers[s.by].name));
        }
    }
}
