//! Panel Builder ▸ Rehearse two colours (the approved demo of 2026-12-24): a double stain nobody has to make, from the
//! single-stain tubes of the workspace. The grid says how many times higher each cut-off must be beside each other
//! colour; the plot shows the pair, and a stained cloud is taken hold of and dimmed to the brightness of the real
//! marker. The band along each axis runs down to the dimmest marker that is still seen. The maths is
//! `sf_core::rehearse`; `rehearse_double_stain` gives an AI agent the same numbers on the same screen.

use super::panel_builder::{short_dye, text_w, Act};
use super::panel_result::card;
use super::{theme, App};
use crate::spectral_app::{guess_role, looks_unstained, spectral_detectors, Role};
use eframe::egui::{self, Align2, Color32, FontId, Key, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use sf_core::json::Json;
use sf_core::rehearse::{Pair, Seen, Set, Tube, DIMMEST, SEEN};
use std::collections::BTreeMap;

/// The two colours of the plot; it is white in both themes.
const INK: [Color32; 2] = [Color32::from_rgb(42, 111, 214), Color32::from_rgb(208, 112, 26)];
const GREY: Color32 = Color32::from_rgb(138, 138, 153);
const BLACK: Color32 = Color32::from_gray(34);
/// Cells drawn per cloud.
const DRAWN: usize = 420;
/// Lifts from here on are tinted, and named to an agent.
const NOTED: f64 = 1.5;

#[derive(Default)]
pub struct Rehearsal {
    /// The clean cells in every tube; empty: all events.
    pub population: Vec<String>,
    /// The single-stain tubes of the workspace: sample, dye. Read again when the samples change.
    tubes: (String, Vec<(usize, String)>),
    /// What was read, from which tubes and cells.
    read: Option<(String, Result<Set, String>)>,
    /// How many times higher the row's cut-off must be beside the column's colour, at the column's brightness.
    lift: Vec<Vec<Option<f64>>>,
    pub pick: Option<(usize, usize)>,
    pair: Option<((usize, usize), Option<Pair>)>,
    /// Of the pair at the brightness shown: the double stain, and the dimmest marker seen of each colour.
    seen: Option<([f64; 2], Seen, [Option<f64>; 2])>,
    /// Brightness of each dye's marker as a share of its tube's signal. It stays with the dye from pair to pair.
    pub bright: BTreeMap<String, f64>,
    hide_both: bool,
    grab: Option<usize>,
}

fn share(f: f64) -> String {
    if f >= 0.995 {
        "as bright as the tube".into()
    } else if f >= 0.1 {
        format!("{:.0}% of the tube", 100.0 * f)
    } else {
        format!("{:.1}% of the tube", 100.0 * f)
    }
}

fn pct(v: f64) -> String {
    format!("{:.0}%", 100.0 * v)
}

fn times(v: f64) -> String {
    if v < 1.05 {
        "1".into()
    } else if v < 9.95 {
        format!("{v:.1}")
    } else {
        format!("{v:.0}")
    }
}

/// Values on an asinh axis three background widths fine, as cytometrists see them.
struct Axis {
    unit: f64,
    lo: f64,
    hi: f64,
}

impl Axis {
    fn new(blank: impl Iterator<Item = f64>, top: f64) -> Axis {
        let v: Vec<f64> = blank.collect();
        let sd = ((sf_core::stats::percentile(&v, 84.13) - sf_core::stats::percentile(&v, 15.87)) / 2.0).max(1e-9);
        let unit = 3.0 * sd;
        Axis { unit, lo: -2.6, hi: (top / unit).asinh() + 0.3 }
    }
    fn at(&self, v: f64) -> f32 {
        (((v / self.unit).asinh() - self.lo) / (self.hi - self.lo)) as f32
    }
    fn value(&self, t: f32) -> f64 {
        (self.lo + t as f64 * (self.hi - self.lo)).sinh() * self.unit
    }
}

impl App {
    // ---------------------------------------------------------------- the tubes

    /// The workspace's single-stain tubes and their dyes, found again when the samples or their roles change.
    pub(super) fn rh_refresh(&mut self) {
        let mut key: String = self.session.samples().iter().map(|s| format!("{}|", s.name)).collect();
        key.push_str(&format!("{:?}", self.spec.roles));
        if self.pb.reh.tubes.0 == key {
            return;
        }
        let lib = crate::dye_library::get();
        let mut out: Vec<(usize, String)> = Vec::new();
        for (i, s) in self.session.samples().iter().enumerate() {
            let base = s.name.trim_end_matches(".fcs");
            let low = base.to_ascii_lowercase();
            let spectral = sf_core::paramclass::spectral_instrument(&s.cytometer());
            let named = match self.spec.roles.get(i) {
                Some(super::spectral_view::Assign::Single(l)) => Some(l.clone()),
                Some(super::spectral_view::Assign::Unstained) => continue,
                _ if looks_unstained(&s.name) => continue,
                _ => match guess_role(&s.name) {
                    Role::Single(l) => Some(l),
                    // a reference tube of a spectral cytometer: "CD4 BV421 (Cells)"
                    _ if low.contains("(cells)") || low.contains("(beads)") => Some(base.to_string()),
                    _ if !spectral => crate::comp_auto::detector_from_name(&s.name, &super::comp_view::fluor_detectors(s.base_channels())),
                    _ => None,
                },
            };
            let Some(l) = named else { continue };
            let dye = lib.match_label(&l).map_or_else(|| l.trim_end_matches("-A").to_string(), |d| d.name.clone());
            match out.iter_mut().find(|o| o.1 == dye) {
                // cells before beads: beads do not carry the cells' background
                Some(o) if self.session.sample(o.0).name.to_ascii_lowercase().contains("bead") && !low.contains("bead") => o.0 = i,
                Some(_) => {}
                None => out.push((i, dye)),
            }
        }
        self.pb.reh.tubes = (key, out);
    }

    pub(super) fn rh_has(&self, dye: &str) -> bool {
        self.pb.reh.tubes.1.iter().any(|t| t.1 == dye)
    }

    fn rh_set(&self) -> Option<&Set> {
        self.pb.reh.read.as_ref().and_then(|r| r.1.as_ref().ok())
    }

    fn rh_key(&self) -> String {
        format!("{}|{:?}|{:?}", self.pb.reh.tubes.0, self.pb.reh.population, self.assays.b_unstained)
    }

    /// Read the tubes when they were not read yet; keeps the pair and the brightnesses by name.
    pub(super) fn rh_read(&mut self) {
        self.rh_refresh();
        let key = self.rh_key();
        if self.pb.reh.read.as_ref().is_some_and(|r| r.0 == key) {
            return;
        }
        let was = self.rh_picked();
        let set = self.rh_build();
        let r = &mut self.pb.reh;
        (r.pair, r.seen, r.pick, r.grab) = (None, None, None, None);
        r.lift = Vec::new();
        r.read = Some((key, set));
        let n = self.rh_set().map_or(0, |s| s.stains.len());
        self.pb.reh.lift = vec![vec![None; n]; n];
        (0..n).for_each(|b| self.rh_lift(b));
        self.pb.reh.pick = was.and_then(|(a, b)| self.rh_index(&a).zip(self.rh_index(&b))).or_else(|| self.rh_worst());
    }

    fn rh_build(&mut self) -> Result<Set, String> {
        let tubes = self.pb.reh.tubes.1.clone();
        if tubes.len() < 2 {
            return Err("Load the single stains of two or more dyes, named after them".into());
        }
        let first = self.session.sample(tubes[0].0);
        let all = sf_core::paramclass::spectral_instrument(&first.cytometer());
        let of = |s: &crate::sample::LoadedSample| if all { spectral_detectors(s) } else { super::comp_view::fluor_detectors(s.base_channels()) };
        let dets = of(first);
        let top: Vec<f64> = dets.iter().map(|d| first.range_of(d)).collect();
        let n = self.session.samples().len();
        let blank = self.assays.b_unstained.filter(|&i| i < n).or_else(|| (0..n).find(|&i| { let s = self.session.sample(i); looks_unstained(&s.name) && of(s) == dets }));
        let path = self.pb.reh.population.clone();
        let read = |app: &mut App, i: usize| -> Result<Vec<f64>, String> {
            let gated = if path.is_empty() { None } else { app.population_copy(i, &path)? };
            crate::spectral_app::detector_matrix(gated.as_ref().unwrap_or_else(|| app.session.sample(i)), &dets)
        };
        let unstained = blank.map(|i| read(self, i)).transpose()?;
        let (mut list, mut left) = (Vec::new(), Vec::new());
        for (i, dye) in tubes {
            let name = self.session.sample(i).name.clone();
            let detector = if all { None } else { crate::comp_auto::detector_from_name(&name, &dets).and_then(|d| dets.iter().position(|x| *x == d)) };
            match read(self, i) {
                Ok(events) => list.push(Tube { name: dye, events, detector }),
                Err(e) => left.push(format!("{dye}: {e}")),
            }
        }
        let mut s = Set::build(&list, unstained.as_deref(), dets.len(), &top, all)?;
        s.left.extend(left);
        if s.stains.len() < 2 {
            return Err(format!("Two stains are needed; {}", s.left.join("; ")));
        }
        Ok(s)
    }

    fn rh_index(&self, dye: &str) -> Option<usize> {
        self.rh_set()?.stains.iter().position(|s| s.name == dye)
    }

    fn rh_name(&self, i: usize) -> &str {
        self.rh_set().map_or("", |s| s.stains[i].name.as_str())
    }

    fn rh_picked(&self) -> Option<(String, String)> {
        let (a, b) = self.pb.reh.pick?;
        self.rh_set()?;
        Some((self.rh_name(a).to_string(), self.rh_name(b).to_string()))
    }

    fn rh_bright(&self, i: usize) -> f64 {
        self.pb.reh.bright.get(self.rh_name(i)).copied().unwrap_or(1.0)
    }

    /// The column of colour `b` in the grid, at the brightness it has now.
    fn rh_lift(&mut self, b: usize) {
        let f = self.rh_bright(b);
        let Some(set) = self.rh_set() else { return };
        let v: Vec<Option<f64>> = (0..set.stains.len()).map(|a| set.lift(a, b, f)).collect();
        v.into_iter().enumerate().for_each(|(a, x)| self.pb.reh.lift[a][b] = x);
    }

    /// The row of the panel a dye is suggested for.
    fn rh_marker(&self, i: usize) -> Option<usize> {
        let name = self.rh_name(i);
        self.pb_current()?.assign.iter().position(|d| d.as_deref() == Some(name))
    }

    /// The panel puts these two dyes on markers of the same cells.
    fn rh_same_cells(&self, a: usize, b: usize) -> bool {
        let (Some(x), Some(y)) = (self.rh_marker(a), self.rh_marker(b)) else { return false };
        let (x, y) = (&self.pb.markers[x].name, &self.pb.markers[y].name);
        self.pb.pairs.iter().any(|(p, q)| (p == x && q == y) || (p == y && q == x))
    }

    /// The pair to look at first: the worst one of markers on the same cells, else the worst one.
    fn rh_worst(&self) -> Option<(usize, usize)> {
        let n = self.pb.reh.lift.len();
        let all = (0..n).flat_map(|a| (0..n).map(move |b| (a, b))).filter_map(|(a, b)| Some(((a, b), self.pb.reh.lift[a][b]?)));
        all.max_by(|x, y| {
            let k = |v: &((usize, usize), f64)| v.1 >= NOTED && self.rh_same_cells(v.0 .0, v.0 .1);
            k(x).cmp(&k(y)).then(x.1.total_cmp(&y.1))
        })
        .map(|v| v.0)
    }

    pub(super) fn rh_pick(&mut self, a: &str, b: &str) {
        self.rh_read();
        if let Some(p) = self.rh_index(a).zip(self.rh_index(b)).filter(|p| p.0 != p.1) {
            self.pb.reh.pick = Some(p);
        }
    }

    pub(super) fn rh_dim(&mut self, dye: &str, f: f64) {
        self.pb.reh.bright.insert(dye.to_string(), if f > 0.97 { 1.0 } else { f.max(DIMMEST) });
        if let Some(b) = self.rh_index(dye) {
            self.rh_lift(b);
        }
    }

    /// The pair at the brightness it has now, worked out once.
    fn rh_look(&mut self) -> Option<()> {
        let (a, b) = self.pb.reh.pick?;
        if self.pb.reh.pair.as_ref().is_none_or(|p| p.0 != (a, b)) {
            let p = self.rh_set()?.pair(a, b);
            self.pb.reh.pair = Some(((a, b), p));
            self.pb.reh.seen = None;
        }
        let f = [self.rh_bright(a), self.rh_bright(b)];
        let r = &mut self.pb.reh;
        let p = r.pair.as_ref()?.1.as_ref()?;
        if r.seen.as_ref().is_none_or(|s| s.0 != f) {
            // the band of a colour moves with the other colour only
            let old = r.seen.as_ref().map(|s| (s.0, s.2));
            let band = |k: usize| match old {
                Some((g, v)) if g[1 - k] == f[1 - k] => v[k],
                _ => p.dimmest(k, f[1 - k]),
            };
            r.seen = Some((f, p.seen(f), [band(0), band(1)]));
        }
        Some(())
    }

    // ---------------------------------------------------------------- the screen

    pub(super) fn rh_view(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        self.rh_refresh();
        if self.pb.reh.tubes.1.len() < 2 {
            card(ui, "Two single stains make a double stain", |_| {}, |ui| {
                theme::caption(ui, "Load the single-stain tubes of your cytometer, named after their dye (\"BV421 single.fcs\", \"CD4 PE (Cells).fcs\"), and an unstained tube if you have one. Then every pair can be looked at together before anyone stains it.");
            });
            return;
        }
        if self.pb.reh.read.as_ref().is_none_or(|r| r.0 != self.rh_key()) {
            theme::caption(ui, "Reading the single stains…");
            if !self.is_busy() {
                self.run_busy("Reading the single stains…", |app| app.rh_read());
            }
            return;
        }
        let head = match &self.pb.reh.read {
            Some((_, Ok(s))) => {
                let n = s.stains.len();
                Ok((format!("{n} single stains"), format!("{} double stains to look at before any is made · {}{}", n * (n - 1) / 2, if s.all_detectors { "unmixed over all detectors" } else { "compensated between the two detectors" }, if s.unstained { "" } else { " · no unstained tube: the tubes' own negatives serve" }), s.left.clone()))
            }
            Some((_, Err(e))) => Err(e.clone()),
            None => return,
        };
        ui.horizontal_wrapped(|ui| {
            // the picker before the sentence: the sentence can wrap, the picker cannot
            if let Ok((n, _, _)) = &head {
                ui.label(RichText::new(n).strong());
            }
            let mut pop = self.pb.reh.population.clone();
            self.pop_combo(ui, "rh_pop", "Cells", &mut pop);
            self.pb.reh.population = pop;
            if let Ok((_, t, _)) = &head {
                ui.label(RichText::new(t).size(12.0).color(theme::muted()));
            }
        });
        ui.add_space(6.0);
        let left = match head {
            Ok(h) => h.2,
            Err(e) => {
                ui.add(egui::Label::new(RichText::new(format!("{e}.")).color(theme::warn())).wrap());
                return;
            }
        };
        self.rh_look();
        let w = ui.available_width();
        if w >= 860.0 {
            let half = (w - 8.0) / 2.0;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for k in 0..2 {
                    ui.allocate_ui_with_layout(Vec2::new(half, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.set_width(half);
                        if k == 0 { self.rh_grid(ui, &left, acts) } else { self.rh_plot_card(ui, acts) }
                    });
                }
            });
        } else {
            self.rh_plot_card(ui, acts);
            self.rh_grid(ui, &left, acts);
        }
    }

    fn rh_grid(&self, ui: &mut egui::Ui, left: &[String], acts: &mut Vec<Act>) {
        let n = self.pb.reh.lift.len();
        let font = FontId::proportional(12.0);
        card(ui, "How far each cut-off moves up", |_| {}, |ui| {
            let w = ui.available_width();
            let row_h = 28.0;
            // a row carries the marker the panel gives the dye
            let label = |i: usize| (short_dye(self.rh_name(i)).to_string(), self.rh_marker(i).map(|m| self.pb_label(m)));
            let lw = (0..n).map(|i| { let (d, m) = label(i); text_w(ui, &d, 12.0).max(m.map_or(0.0, |m| text_w(ui, &m, 10.5))) }).fold(0.0, f32::max).min(w * 0.3) + 8.0;
            let hh = (0..n).map(|i| text_w(ui, &label(i).0, 12.0)).fold(0.0, f32::max).min(110.0) + 6.0;
            let cw = ((w - lw) / n.max(1) as f32).clamp(30.0, 58.0);
            let mut dots = false;
            let mut table = |ui: &mut egui::Ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(lw + cw * n as f32, hh + row_h * n as f32), Sense::hover());
                super::picture::here(ui, "cut-offs", "How far each cut-off moves up", rect);
                let p = ui.painter_at(rect);
                for j in 0..n {
                    let t = theme::elide_middle(ui, &label(j).0, &font, hh - 4.0);
                    let on = self.pb.reh.pick.is_some_and(|x| x.1 == j);
                    let g = ui.fonts(|f| f.layout_no_wrap(t, font.clone(), if on { theme::text() } else { theme::muted() }));
                    let at = Pos2::new(rect.left() + lw + cw * (j as f32 + 0.5) - g.size().y / 2.0, rect.top() + hh - 4.0);
                    p.add(egui::epaint::TextShape::new(at, g, theme::muted()).with_angle(-std::f32::consts::FRAC_PI_2));
                }
                for i in 0..n {
                    let y = rect.top() + hh + row_h * i as f32;
                    let on = self.pb.reh.pick.is_some_and(|x| x.0 == i);
                    let (d, m) = label(i);
                    let ink = if on { theme::text() } else { theme::muted() };
                    let d = theme::elide_middle(ui, &d, &font, lw - 6.0);
                    match m {
                        Some(m) => {
                            let small = FontId::proportional(10.5);
                            let m = theme::elide_middle(ui, &m, &small, lw - 6.0);
                            p.text(Pos2::new(rect.left(), y + row_h / 2.0 + 1.0), Align2::LEFT_BOTTOM, d, font.clone(), ink);
                            p.text(Pos2::new(rect.left(), y + row_h / 2.0 + 1.0), Align2::LEFT_TOP, m, small, theme::faint());
                        }
                        None => {
                            p.text(Pos2::new(rect.left(), y + row_h / 2.0), Align2::LEFT_CENTER, d, font.clone(), ink);
                        }
                    }
                    for j in (0..n).filter(|&j| j != i) {
                        let r = Rect::from_min_size(Pos2::new(rect.left() + lw + cw * j as f32, y), Vec2::new(cw, row_h)).shrink(1.0);
                        let (a, b) = (self.rh_name(i), self.rh_name(j));
                        let Some(v) = self.pb.reh.lift[i][j] else {
                            p.text(r.center(), Align2::CENTER_CENTER, "–", font.clone(), theme::faint());
                            ui.interact(r, ui.id().with(("rh", i, j)), Sense::hover()).on_hover_text(format!("{a} and {b} are read in the same detector or look the same: they cannot be told apart here."));
                            continue;
                        };
                        let resp = ui.interact(r, ui.id().with(("rh", i, j)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                        let tint = if v < NOTED { 0.0 } else if v < 3.0 { 0.16 } else if v < 6.0 { 0.32 } else { 0.5 };
                        p.rect_filled(r, 3.0_f32, theme::warn().gamma_multiply(tint));
                        let sel = self.pb.reh.pick == Some((i, j));
                        if sel || resp.hovered() || resp.has_focus() {
                            p.rect_stroke(r.shrink(0.5), 3.0_f32, Stroke::new(if sel { 2.0_f32 } else { 1.0 }, if sel || resp.has_focus() { theme::accent() } else { theme::line() }));
                        }
                        p.text(r.center(), Align2::CENTER_CENTER, times(v), font.clone(), if v < 1.05 { theme::faint() } else { theme::text() });
                        let same = self.rh_same_cells(i, j);
                        if same {
                            dots = true;
                            p.circle_filled(r.right_top() + Vec2::new(-5.0, 5.0), 2.0, theme::accent());
                        }
                        resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, sel, format!("{a} beside {b}: cut-off {} times higher", times(v))));
                        let f = self.rh_bright(j);
                        let resp = resp.on_hover_text(format!("{a} on cells carrying {b}, {}: its cut-off is {}× as high{}", share(f), times(v), if same { ". Your panel puts these two on the same cells." } else { "." }));
                        if resp.clicked() {
                            acts.push(Act::Rehearse(a.to_string(), b.to_string()));
                        }
                    }
                }
            };
            if lw + cw * n as f32 > w + 0.5 {
                egui::ScrollArea::horizontal().id_salt("rh_grid").show(ui, table);
            } else {
                table(ui);
            }
            ui.add_space(4.0);
            theme::caption(ui, "Read along a row: how many times higher that dye's cut-off must be on cells carrying the dye of the column, at the brightness you gave it.");
            if dots {
                theme::caption(ui, "A dot: your panel puts the two on the same cells.");
            }
            if !left.is_empty() {
                theme::caption(ui, format!("Left out: {}.", left.join("; ")));
            }
        });
    }

    fn rh_plot_card(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let Some((a, b)) = self.pb.reh.pick else { return };
        let names = [self.rh_name(a).to_string(), self.rh_name(b).to_string()];
        let title = format!("{} beside {}", names[0], names[1]);
        card(ui, &title, |_| {}, |ui| {
            if self.pb.reh.seen.is_none() || self.pb.reh.pair.as_ref().is_none_or(|p| p.1.is_none()) {
                theme::caption(ui, "These two cannot be told apart on this cytometer.");
                return;
            }
            self.rh_plot(ui, &names);
            let Some((f, seen, dimmest)) = self.pb.reh.seen.clone() else { return };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                for (c, t) in [(GREY, "unstained".to_string()), (INK[0], format!("{} only", short_dye(&names[0]))), (INK[1], format!("{} only", short_dye(&names[1])))] {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(8.0, 16.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, c);
                    ui.label(RichText::new(t).size(12.0).color(theme::muted()));
                    ui.add_space(6.0);
                }
                let mut on = !self.pb.reh.hide_both;
                if ui.checkbox(&mut on, RichText::new("both").size(12.0)).on_hover_text("One stained cell of each tube added together; not a measured tube").changed() {
                    self.pb.reh.hide_both = !on;
                }
                if f != [1.0, 1.0] && ui.small_button("Back to the tubes").on_hover_text("Both colours as bright as their tubes").clicked() {
                    names.iter().for_each(|n| acts.push(Act::Dim(n.clone(), 1.0)));
                }
            });
            ui.add_space(4.0);
            let (text, bad) = verdict(&names, &seen);
            ui.add(egui::Label::new(RichText::new(text).strong().color(if bad { theme::warn() } else { theme::text() })).wrap());
            ui.add_space(4.0);
            let lw = (ui.available_width() - 210.0).max(110.0);
            egui::Grid::new("rh_read").num_columns(4).spacing([10.0, 4.0]).show(ui, |ui| {
                for (k, h) in ["Positive cells seen", "alone", "beside", "cut-off"].iter().enumerate() {
                    let r = ui.label(RichText::new(*h).size(11.0).color(theme::muted()));
                    match k {
                        1 => { r.on_hover_text("Over the cut-off, on cells without the other colour"); }
                        2 => { r.on_hover_text("Over the cut-off, on cells that carry the other colour too"); }
                        3 => { r.on_hover_text("How many times higher it must be beside the other colour"); }
                        _ => {}
                    }
                }
                ui.end_row();
                for k in 0..2 {
                    ui.scope(|ui| {
                        ui.set_max_width(lw);
                        ui.add(egui::Label::new(RichText::new(format!("{}, {}", short_dye(&names[k]), share(f[k]))).size(12.0)).truncate());
                    });
                    ui.label(RichText::new(pct(seen.alone[k])).size(12.0));
                    ui.label(RichText::new(pct(seen.next[k])).size(12.0).strong());
                    ui.label(RichText::new(format!("{}×", times(seen.beside[k] / seen.cut[k]))).size(12.0));
                    ui.end_row();
                }
            });
            ui.add_space(4.0);
            for k in 0..2 {
                let (me, other) = (&names[k], &names[1 - k]);
                theme::caption(
                    ui,
                    match dimmest[k] {
                        Some(d) if d <= DIMMEST * 1.01 => format!("{me} is seen beside {other} even at {}.", share(d)),
                        Some(d) => format!("{me} is seen beside {other} down to {} (the band on its axis).", share(d)),
                        None => format!("{me} is not seen beside {other} at any brightness up to its tube's."),
                    },
                );
            }
            theme::caption(ui, "Take hold of a coloured cloud, or the mark on its axis, and dim it to the brightness your marker will have. Grey, blue and orange are your cells; the black ones are two of them added, not a measured tube.");
            if self.rh_set().is_some_and(|s| s.all_detectors) {
                theme::caption(ui, "Unmixed as a tube of these two colours only. In a larger panel both spread more: in the 36-colour panel we tested, cut-offs were typically 1.6 times higher.");
            }
        });
    }

    fn rh_plot(&mut self, ui: &mut egui::Ui, names: &[String; 2]) {
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, (w * 0.78).min(440.0)), Sense::hover());
        super::picture::here(ui, "rehearsal", format!("{} and {}", names[0], names[1]), rect);
        let f = Rect::from_min_max(rect.min + Vec2::new(58.0, 12.0), rect.max - Vec2::new(12.0, 44.0));
        let (Some((_, Some(pair))), Some((bright, seen, dimmest))) = (&self.pb.reh.pair, &self.pb.reh.seen) else { return };
        let mids = pair.mids;
        // the scale is the tubes', so that it stands still while a colour is dimmed
        let y = Axis::new(pair.blank.iter().map(|e| e[0]), 4.0 * mids[0]);
        let x = Axis::new(pair.blank.iter().map(|e| e[1]), 4.0 * mids[1]);
        let at = |e: &[f64; 2]| Pos2::new(f.left() + x.at(e[1]) * f.width(), f.bottom() - y.at(e[0]) * f.height());
        let p = ui.painter_at(rect);
        p.rect(rect, 4.0_f32, Color32::WHITE, Stroke::new(1.0_f32, theme::line()));
        let q = ui.painter_at(f);
        let cloud = |v: &[[f64; 2]], c: Color32| v.iter().step_by(v.len().div_ceil(DRAWN).max(1)).for_each(|e| { q.circle_filled(at(e), 1.7, c.gamma_multiply(0.55)); });
        cloud(&pair.blank, GREY);
        cloud(&seen.only[1], INK[1]);
        cloud(&seen.only[0], INK[0]);
        if !self.pb.reh.hide_both {
            cloud(&seen.both, BLACK);
        }
        // each cut-off stands where it is alone, and steps up on the cells that carry the other colour
        let mb = [bright[0] * mids[0], bright[1] * mids[1]];
        let line = Stroke::new(1.2_f32, BLACK);
        let step = f.left() + x.at(seen.cut[1].max(0.15 * mb[1])) * f.width();
        for (v, a, b) in [(seen.cut[0], f.left(), step), (seen.beside[0], step, f.right())] {
            let h = f.bottom() - y.at(v) * f.height();
            q.line_segment([Pos2::new(a, h), Pos2::new(b, h)], line);
        }
        p.line_segment([f.left_top(), f.left_bottom()], Stroke::new(1.0_f32, BLACK));
        p.line_segment([f.left_bottom(), f.right_bottom()], Stroke::new(1.0_f32, BLACK));
        let small = FontId::proportional(10.5);
        for e in [-1i32, 2, 3, 4, 5, 6, 7] {
            let v = if e < 0 { 0.0 } else { 10f64.powi(e) };
            let t = if e < 0 { "0".to_string() } else { format!("10{}", ["²", "³", "⁴", "⁵", "⁶", "⁷"][e as usize - 2]) };
            for (k, ax) in [(0, &y), (1, &x)] {
                // decades close to zero are crowded on this scale
                if (e > 0 && v < 1.5 * ax.unit) || ax.at(v) > 1.0 {
                    continue;
                }
                if k == 0 {
                    let h = f.bottom() - ax.at(v) * f.height();
                    p.line_segment([Pos2::new(f.left() - 4.0, h), Pos2::new(f.left(), h)], Stroke::new(1.0_f32, BLACK));
                    p.text(Pos2::new(f.left() - 14.0, h), Align2::RIGHT_CENTER, &t, small.clone(), BLACK);
                } else {
                    let c = f.left() + ax.at(v) * f.width();
                    p.line_segment([Pos2::new(c, f.bottom()), Pos2::new(c, f.bottom() + 4.0)], Stroke::new(1.0_f32, BLACK));
                    p.text(Pos2::new(c, f.bottom() + 12.0), Align2::CENTER_TOP, &t, small.clone(), BLACK);
                }
            }
        }
        let font = FontId::proportional(12.0);
        p.text(Pos2::new(f.center().x, rect.bottom() - 3.0), Align2::CENTER_BOTTOM, theme::elide_middle(ui, &names[1], &font, f.width()), font.clone(), BLACK);
        // measured before the fonts are locked: elide_middle locks them itself
        let side = theme::elide_middle(ui, &names[0], &font, f.height());
        let g = ui.fonts(|t| t.layout_no_wrap(side, font.clone(), BLACK));
        p.add(egui::epaint::TextShape::new(Pos2::new(rect.left() + 4.0, f.center().y + g.size().x / 2.0), g, BLACK).with_angle(-std::f32::consts::FRAC_PI_2));
        // along each axis: from the dimmest marker still seen to the tube, and the mark at the brightness it has now
        let along = |k: usize, v: f64| if k == 0 { Pos2::new(f.left(), f.bottom() - y.at(v) * f.height()) } else { Pos2::new(f.left() + x.at(v) * f.width(), f.bottom()) };
        for k in 0..2 {
            if let Some(d) = dimmest[k] {
                p.line_segment([along(k, d * mids[k]), along(k, mids[k])], Stroke::new(5.0_f32, INK[k].gamma_multiply(0.45)));
            }
        }
        // take hold of a cloud: up and down for the first colour, left and right for the second
        let centre = [at(&[mb[0], 0.0]), at(&[0.0, mb[1]])];
        let field = ui.interact(f, ui.id().with("rh_field"), Sense::drag());
        let near = |pt: Pos2| (0..2).map(|k| (k, centre[k].distance(pt))).filter(|v| v.1 < 0.2 * f.width()).min_by(|a, b| a.1.total_cmp(&b.1)).map(|v| v.0);
        let mut grab = self.pb.reh.grab;
        if field.drag_started() {
            grab = ui.input(|i| i.pointer.press_origin()).and_then(near);
        }
        let mut hint = grab.or_else(|| field.hover_pos().and_then(near));
        let mut to: Option<(usize, f64)> = None;
        let mut done = field.drag_stopped();
        for k in 0..2 {
            let c = along(k, mb[k]);
            let mark = Rect::from_center_size(c, Vec2::splat(22.0));
            let r = ui.interact(mark, ui.id().with(("rh_mark", k)), Sense::click_and_drag());
            r.widget_info(|| egui::WidgetInfo::slider(true, 100.0 * bright[k], format!("Brightness of {}, percent of its tube", names[k])));
            if r.drag_started() || r.clicked() {
                r.request_focus();
            }
            if r.drag_started() {
                grab = Some(k);
            }
            if r.hovered() {
                hint = Some(k);
            }
            done |= r.drag_stopped();
            if r.double_clicked() {
                to = Some((k, 1.0));
            }
            if r.has_focus() {
                ui.memory_mut(|m| m.set_focus_lock_filter(r.id, egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() }));
                let step = ui.input(|i| i.num_presses(Key::ArrowUp) as i32 + i.num_presses(Key::ArrowRight) as i32 - i.num_presses(Key::ArrowDown) as i32 - i.num_presses(Key::ArrowLeft) as i32);
                if step != 0 {
                    to = Some((k, bright[k] * 1.15f64.powi(step)));
                    done = true;
                }
            }
            let bar = Rect::from_center_size(c, if k == 0 { Vec2::new(16.0, 8.0) } else { Vec2::new(8.0, 16.0) });
            p.rect(bar, 2.0_f32, INK[k], Stroke::new(if r.has_focus() || hint == Some(k) { 2.5_f32 } else { 1.5 }, if r.has_focus() { BLACK } else { Color32::WHITE }));
            r.on_hover_text(format!("{}: {}. Drag it, or use the arrow keys; double-click for the tube's own brightness.", names[k], share(bright[k])));
        }
        if let Some(k) = hint {
            ui.ctx().set_cursor_icon(if k == 0 { egui::CursorIcon::ResizeVertical } else { egui::CursorIcon::ResizeHorizontal });
        }
        if let (Some(k), Some(pt)) = (grab, ui.input(|i| i.pointer.interact_pos()).filter(|_| ui.input(|i| i.pointer.primary_down()))) {
            let v = if k == 0 { y.value((f.bottom() - pt.y) / f.height()) } else { x.value((pt.x - f.left()) / f.width()) };
            to = Some((k, v / mids[k]));
        }
        self.pb.reh.grab = if done { None } else { grab };
        if let Some((k, v)) = to {
            self.pb.reh.bright.insert(names[k].clone(), if v > 0.97 { 1.0 } else { v.clamp(DIMMEST, 1.0) });
            ui.ctx().request_repaint();
        }
        if done {
            // the column of a dimmed colour follows when it is let go
            for n in names {
                if let Some(b) = self.rh_index(n) {
                    self.rh_lift(b);
                }
            }
        }
    }

    // ---------------------------------------------------------------- for an agent

    pub(super) fn rh_tool(&mut self, input: &Json) -> Result<String, String> {
        if let Some(p) = input.get("population").and_then(Json::as_arr) {
            self.pb.reh.population = p.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
        }
        self.rh_read();
        let set = match &self.pb.reh.read {
            Some((_, Ok(s))) => s,
            Some((_, Err(e))) => return Err(e.clone()),
            None => return Err("nothing was read".into()),
        };
        let names: Vec<String> = set.stains.iter().map(|s| s.name.clone()).collect();
        let lib = crate::dye_library::get();
        let find = |k: &str| -> Result<Option<usize>, String> {
            let Some(t) = input.get(k).and_then(Json::as_str) else { return Ok(None) };
            let full = lib.match_label(t).map(|d| d.name.clone());
            names.iter().position(|n| n.eq_ignore_ascii_case(t.trim()) || Some(n) == full.as_ref()).map(Some).ok_or(format!("no single stain of '{t}'; there are: {}", names.join(", ")))
        };
        let (a, b) = (find("dye")?, find("beside")?);
        let mut f = [1.0; 2];
        for (k, key) in ["dye_brightness_pct", "beside_brightness_pct"].iter().enumerate() {
            if let Some(v) = input.get(key).and_then(Json::as_f64) {
                if !(100.0 * DIMMEST..=100.0).contains(&v) {
                    return Err(format!("{key} is {} to 100: percent of that tube's signal", 100.0 * DIMMEST));
                }
                f[k] = v / 100.0;
            }
        }
        let how = format!("{} {}", if set.all_detectors { "Unmixed for each pair over all detectors" } else { "Compensated between the two dyes' detectors" }, if set.unstained { "against the unstained tube." } else { "against the tubes' own negatives (no unstained tube)." });
        let left = if set.left.is_empty() { String::new() } else { format!("\nLeft out: {}.", set.left.join("; ")) };
        let tail = "Added from single stains, not a measured double stain, and read as a tube of two colours: a larger panel spreads both more. A guide where a colour widens much.";
        self.pb.tab = super::panel_builder::Tab::Rehearse;
        let (Some(a), Some(b)) = (a, b) else {
            if a.is_some() || b.is_some() {
                return Err("give both 'dye' and 'beside', or neither for every pair".into());
            }
            let mut v: Vec<(f64, usize, usize)> = (0..names.len()).flat_map(|i| (0..names.len()).map(move |j| (i, j))).filter_map(|(i, j)| self.pb.reh.lift[i][j].map(|l| (l, i, j))).filter(|x| x.0 >= NOTED).collect();
            v.sort_by(|x, y| y.0.total_cmp(&x.0));
            let list = if v.is_empty() { format!("No cut-off has to move up {NOTED} times or more.") } else { v.iter().map(|(l, i, j)| format!("  {} beside {}: {}x{}", names[*i], names[*j], times(*l), if self.rh_same_cells(*i, *j) { " (on the same cells in the panel)" } else { "" })).collect::<Vec<_>>().join("\n") };
            return Ok(format!("{} single stains: {}.\n{how}\nHow many times higher a cut-off must be on cells carrying the other colour, {NOTED} and over:\n{list}{left}\n{tail}", names.len(), names.join(", ")));
        };
        if a == b {
            return Err("'dye' and 'beside' are the same".into());
        }
        self.rh_pick(&names[a], &names[b]);
        self.rh_dim(&names[a], f[0]);
        self.rh_dim(&names[b], f[1]);
        self.rh_look();
        let Some((f, s, dim)) = &self.pb.reh.seen else { return Err(format!("{} and {} cannot be told apart on this cytometer", names[a], names[b])) };
        let n = [&names[a], &names[b]];
        let mut t = format!("{} beside {}. {how}\n{}\n", n[0], n[1], verdict(&[n[0].clone(), n[1].clone()], s).0);
        for k in 0..2 {
            t.push_str(&format!("  {}, {}: {} of its positive cells over the cut-off alone, {} beside {}; the cut-off moves up {}x; {}\n", n[k], share(f[k]), pct(s.alone[k]), pct(s.next[k]), n[1 - k], times(s.beside[k] / s.cut[k]), dim[k].map_or("not seen there at any brightness up to the tube's".into(), |d| format!("seen there ({} of cells) down to {}", pct(SEEN), share(d)))));
        }
        Ok(format!("{t}{tail}{left}"))
    }
}

/// What the numbers mean for the first colour, and whether it is bad news.
fn verdict(n: &[String; 2], s: &Seen) -> (String, bool) {
    let lost = s.alone[0] - s.next[0];
    if s.next[0] >= SEEN {
        (format!("{} stays clear of {} at this brightness.", n[0], n[1]), false)
    } else if s.alone[0] < SEEN && lost < 0.1 {
        (format!("{} is too dim here even without {}: give the marker a brighter dye.", n[0], n[1]), true)
    } else if lost < 0.1 {
        (format!("{} costs {} little here.", n[1], n[0]), false)
    } else {
        (format!("{} hides {} here: use another pair, or keep these two for markers of different cells.", n[1], n[0]), true)
    }
}
