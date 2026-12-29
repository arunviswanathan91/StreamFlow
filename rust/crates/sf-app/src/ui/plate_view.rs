//! Layout ▸ Plate: the samples laid out as their 96-well (or 384-well) plate, each well coloured by one value of one
//! population (`crate::plate`). Drawn with the painter (circles, text and the colour scale are vectors, so they are
//! sharp at any size and scale factor), never as a picture. Hovering a well names its sample and value; a click
//! selects the sample, a double-click opens the population in a graph. Wells claimed twice and samples with no well
//! are listed under the plate.

use super::{theme, App, Module};
use crate::plate::{fmt_tick, ink_on, nice_ticks, plate_map_sized, plate_title, viridis, well_name, PlateMap, PlateMetric};
use crate::stats_table::pop_label;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use sf_gating::GateTree;

/// What colours the wells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColourBy {
    Count,
    PercentParent,
    PercentTotal,
    Median,
    Mean,
}

impl ColourBy {
    const ALL: [ColourBy; 5] = [ColourBy::Count, ColourBy::PercentParent, ColourBy::PercentTotal, ColourBy::Median, ColourBy::Mean];

    fn label(self) -> &'static str {
        match self {
            ColourBy::Count => "Event count",
            ColourBy::PercentParent => "% of parent",
            ColourBy::PercentTotal => "% of all events",
            ColourBy::Median => "Median of a channel",
            ColourBy::Mean => "Mean of a channel",
        }
    }
}

/// The key a computed plate was made for: recomputed when any of it changes (a gate edit bumps a sample's version).
#[derive(Debug, Clone, PartialEq)]
struct Key {
    population: Vec<String>,
    by: ColourBy,
    channel: String,
    big: bool,
    samples: Vec<(String, u64)>,
}

pub struct State {
    pub population: Vec<String>,
    pub by: ColourBy,
    /// The channel for a median or mean.
    pub channel: String,
    /// A 384-well plate even when every well fits on 96.
    pub plate384: bool,
    /// Print each well's value inside it (where the well is wide enough to hold it legibly).
    pub values: bool,
    map: Option<(Key, PlateMap)>,
    /// The well under the pointer (index into the plate's wells).
    pub hovered: Option<usize>,
    /// Where each occupied or empty well was drawn last frame: `(well index, centre, radius)`.
    pub drawn: Vec<(usize, Pos2, f32)>,
    /// The colour scale's bar and its tick labels, as drawn last frame.
    pub scale: Option<(Rect, Vec<String>)>,
    /// Values printed inside wells last frame, and wells whose value did not fit.
    pub labels: (usize, usize),
    /// The placement problems listed under the plate last frame.
    pub problems: Vec<String>,
}

impl Default for State {
    fn default() -> Self {
        State { population: vec![], by: ColourBy::Count, channel: String::new(), plate384: false, values: false, map: None, hovered: None, drawn: vec![], scale: None, labels: (0, 0), problems: vec![] }
    }
}

/// Width of `s` set in `f`.
fn text_w(ui: &egui::Ui, s: &str, f: &FontId) -> f32 {
    ui.fonts(|fo| fo.layout_no_wrap(s.to_string(), f.clone(), Color32::WHITE).size().x)
}

impl App {
    fn plate_metric(&self) -> PlateMetric {
        match self.lay.plate.by {
            ColourBy::Count => PlateMetric::Count,
            ColourBy::PercentParent => PlateMetric::PercentParent,
            ColourBy::PercentTotal => PlateMetric::PercentTotal,
            ColourBy::Median => PlateMetric::Median(self.lay.plate.channel.clone()),
            ColourBy::Mean => PlateMetric::Mean(self.lay.plate.channel.clone()),
        }
    }

    /// The plate for the current choices, computed again only when they or a sample's gates changed.
    pub fn plate(&mut self) -> Option<&PlateMap> {
        let n = self.session.samples().len();
        if n == 0 {
            return None;
        }
        let chans = self.session.sample(0).channels.clone();
        if !chans.contains(&self.lay.plate.channel) {
            self.lay.plate.channel = chans.iter().find(|c| sf_core::paramclass::is_channel(c, "FSC-A")).or(chans.first()).cloned().unwrap_or_default();
        }
        let p = &self.lay.plate;
        let key = Key { population: p.population.clone(), by: p.by, channel: p.channel.clone(), big: p.plate384, samples: (0..n).map(|i| (self.session.sample(i).name.clone(), self.session.version(i))).collect() };
        if self.lay.plate.map.as_ref().map_or(true, |(k, _)| *k != key) {
            let metric = self.plate_metric();
            let all: Vec<usize> = (0..n).collect();
            let m = plate_map_sized(&mut self.session, &all, &key.population, &metric, key.big);
            self.lay.plate.map = Some((key, m));
        }
        self.lay.plate.map.as_ref().map(|(_, m)| m)
    }

    /// The plate's title: "Event count · All Events".
    pub fn plate_title(&self) -> String {
        plate_title(&self.plate_metric().heading(&self.session), &self.lay.plate.population)
    }

    /// Select the sample in well `k` (the Workstation's current sample).
    pub fn plate_select_well(&mut self, k: usize) -> Option<usize> {
        let (si, cols) = {
            let m = self.lay.plate.map.as_ref().map(|(_, m)| m)?;
            (m.wells.get(k).copied().flatten()?.0, m.cols)
        };
        self.ws.tree_sample = si;
        self.status = format!("Selected {} (well {}).", self.session.sample(si).name, well_name((k / cols, k % cols)));
        Some(si)
    }

    /// Open the plate's population of sample `si` in a graph on the Workstation.
    fn plate_open(&mut self, si: usize) {
        let refs: Vec<&str> = self.lay.plate.population.iter().map(String::as_str).collect();
        let node = if refs.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(si).find(&refs) };
        match node.map(|n| self.open_tab(si, n)) {
            Some(Ok(_)) => {
                self.ws.tree_sample = si;
                self.set_module(Module::Workstation);
            }
            Some(Err(e)) => self.fail(e),
            None => self.status = format!("{} has no population {}.", self.session.sample(si).name, pop_label(&self.lay.plate.population)),
        }
    }

    /// The plate as a figure for saving (the same title, numbers and scale as on screen).
    pub fn plate_figure(&mut self) -> Result<crate::figure::Figure, String> {
        let metric = self.plate_metric();
        let title = self.plate_title();
        let values = self.lay.plate.values;
        let m = self.plate().ok_or("load samples first")?;
        if m.placed() == 0 {
            return Err("no sample has a well".into());
        }
        Ok(m.figure(&title, |v| metric.format(v), values))
    }

    fn plate_save(&mut self, svg: bool) {
        let (ext, name) = if svg { ("svg", "plate.svg") } else { ("png", "plate.png") };
        let Some(path) = rfd::FileDialog::new().add_filter(ext.to_uppercase(), &[ext]).set_file_name(name).save_file() else { return };
        let r = self.plate_figure().and_then(|fig| {
            let bytes = if svg { crate::figure::to_svg(&fig).into_bytes() } else { crate::raster::to_png(&crate::raster::rasterize(&fig, 200.0, false)?, 200.0)? };
            std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))
        });
        self.status = match r {
            Ok(()) => format!("Saved the plate to {}.", path.display()),
            Err(e) => format!("Could not save the plate: {e}"),
        };
    }

    pub(super) fn plate_screen(&mut self, ui: &mut egui::Ui) {
        self.dock(ui, super::docks::Side::Left, 330.0, |app, ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
                super::theme::panel_scroll(ui, |ui| app.plate_panel(ui));
            });
        });
        egui::CentralPanel::default().frame(egui::Frame::none().inner_margin(egui::Margin::same(14.0))).show_inside(ui, |ui| self.plate_canvas(ui));
    }

    fn plate_panel(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Plate").strong().size(16.0));
        theme::caption(ui, "The samples as their plate, each well coloured by one value. A well comes from the $WELLID keyword, or from a well such as A01 in the file name.");
        theme::section(ui, "Colour by");
        let paths: Vec<Vec<String>> = self.session.tree(0).self_and_descendants(GateTree::ROOT).unwrap_or_default().into_iter().skip(1).filter_map(|n| self.session.tree(0).path(n).ok()).collect();
        let cur = pop_label(&self.lay.plate.population);
        theme::combo("plate_pop").width(290.0).selected_text(format!("Population: {cur}")).show_ui(ui, |ui| {
            if ui.selectable_label(self.lay.plate.population.is_empty(), "All Events").clicked() {
                self.lay.plate.population.clear();
            }
            for p in paths {
                if ui.selectable_label(self.lay.plate.population == p, p.join(" ▸ ")).clicked() {
                    self.lay.plate.population = p;
                }
            }
        });
        theme::combo("plate_by").width(290.0).selected_text(format!("Value: {}", self.lay.plate.by.label())).show_ui(ui, |ui| {
            for b in ColourBy::ALL {
                ui.selectable_value(&mut self.lay.plate.by, b, b.label());
            }
        });
        if matches!(self.lay.plate.by, ColourBy::Median | ColourBy::Mean) {
            let chans = self.session.sample(0).channels.clone();
            let cur = self.lay.plate.channel.clone();
            theme::combo("plate_chan").width(290.0).selected_text(format!("Channel: {}", self.session.channel_label(&cur))).show_ui(ui, |ui| {
                let q = theme::param_search(ui, "plate_chan", chans.len(), true);
                for c in &chans {
                    let label = self.session.channel_label(c);
                    if theme::param_matches(&q, &[c.as_str(), label.as_str()]) && ui.selectable_label(*c == cur, label).clicked() {
                        self.lay.plate.channel = c.clone();
                    }
                }
            });
        }
        theme::section(ui, "Plate");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.lay.plate.plate384, false, "96 wells (auto)");
            ui.selectable_value(&mut self.lay.plate.plate384, true, "384 wells");
        });
        ui.checkbox(&mut self.lay.plate.values, "Print the value in each well").on_hover_text("Only where the well is wide enough to hold the number legibly");
        ui.horizontal(|ui| {
            if ui.button("Save PNG…").clicked() {
                self.plate_save(false);
            }
            if ui.button("Save SVG…").clicked() {
                self.plate_save(true);
            }
        });
        let si = self.ws.tree_sample;
        self.sheet_button(ui, super::sheet::Work::Wells, si, &[]);
        let metric = self.plate_metric();
        let Some(m) = self.plate().cloned() else { return };
        theme::section(ui, "Wells");
        let mut placed: Vec<(usize, usize, Option<f64>)> = m.wells.iter().enumerate().filter_map(|(k, w)| w.map(|(si, v)| (k, si, v))).collect();
        placed.sort_by_key(|(k, _, _)| *k);
        if placed.is_empty() {
            theme::caption(ui, "No sample has a well.");
        }
        let names: Vec<String> = placed.iter().map(|(_, si, _)| self.session.sample(*si).name.clone()).collect();
        let short = theme::distinct_names(&names);
        let cur = self.ws.tree_sample;
        let mut pick = None;
        egui::Grid::new("plate_wells").num_columns(3).striped(true).spacing([10.0, 3.0]).show(ui, |ui| {
            ui.label(RichText::new("Well").size(11.5).color(theme::muted()));
            ui.label(RichText::new("Sample").size(11.5).color(theme::muted()));
            ui.label(RichText::new(metric.heading(&self.session)).size(11.5).color(theme::muted()));
            ui.end_row();
            for (((k, si, v), s), full) in placed.iter().zip(&short).zip(&names) {
                let on = *si == cur;
                let well = RichText::new(well_name((k / m.cols, k % m.cols))).monospace().size(12.0);
                if ui.selectable_label(on, well).clicked() {
                    pick = Some(*k);
                }
                let name = theme::elide_middle(ui, s, &FontId::proportional(12.5), 150.0);
                if ui.selectable_label(on, RichText::new(name).size(12.5)).on_hover_text(full.as_str()).clicked() {
                    pick = Some(*k);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(v.map_or("n/a".into(), |v| metric.format(v))).monospace().size(12.0));
                });
                ui.end_row();
            }
        });
        if let Some(k) = pick {
            self.plate_select_well(k);
        }
    }

    fn plate_canvas(&mut self, ui: &mut egui::Ui) {
        let metric = self.plate_metric();
        let title = self.plate_title();
        let Some(m) = self.plate().cloned() else {
            ui.label(RichText::new("Load samples first.").color(theme::muted()));
            return;
        };
        let st = &mut self.lay.plate;
        st.drawn.clear();
        st.scale = None;
        st.labels = (0, 0);
        st.problems = m.problems();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&title).strong().size(15.0));
            ui.label(RichText::new(m.header()).size(12.5).color(theme::muted()));
        });
        ui.add_space(6.0);
        let fmt = |v: f64| metric.format(v);
        let range = m.range();
        let (ticks, step) = range.map_or((vec![], 1.0), |(a, b)| nice_ticks(a, b, 5));
        let tick_txt: Vec<String> = ticks.iter().map(|t| fmt_tick(*t, step)).collect();
        let tick_font = FontId::proportional(12.0);
        let tick_w = tick_txt.iter().map(|t| text_w(ui, t, &tick_font)).fold(0.0f32, f32::max);
        let range_txt = range.map(|(a, b)| if b > a { format!("{} – {}", fmt(a), fmt(b)) } else { fmt(a) });
        let range_w = range_txt.as_ref().map_or(0.0, |t| text_w(ui, t, &FontId::proportional(11.5)));
        let (bar_w, gap) = (14.0, 26.0);
        let scale_w = gap + (bar_w + 8.0 + tick_w).max(range_w).max(86.0) + 8.0;
        // room under the plate: the readout line and the placement problems
        let problem_rows = if st.problems.is_empty() { 1 } else { st.problems.len().min(10) + 1 + usize::from(st.problems.len() > 10) + usize::from(!m.unplaced.is_empty()) };
        let below = 30.0 + 19.0 * problem_rows as f32 + 10.0;
        let avail = ui.available_rect_before_wrap();
        let (gut_l, gut_t, pad) = (26.0, 22.0, 12.0);
        let max_cell = if m.cols > 12 { 40.0 } else { 74.0 };
        let cell = ((avail.width() - scale_w - gut_l - 2.0 * pad) / m.cols as f32).min((avail.height() - below - gut_t - 2.0 * pad) / m.rows as f32).clamp(9.0, max_cell);
        let (pw, ph) = (cell * m.cols as f32, cell * m.rows as f32);
        let body_w = gut_l + pw + 2.0 * pad;
        let total_w = body_w + scale_w;
        let origin = Pos2::new(avail.left() + ((avail.width() - total_w) / 2.0).max(0.0), avail.top());
        let body = Rect::from_min_size(origin, Vec2::new(body_w, gut_t + ph + 2.0 * pad));
        super::picture::here(ui, "plate", "Plate", Rect::from_min_size(origin, Vec2::new(total_w, body.height())));
        let (alloc, _) = ui.allocate_exact_size(Vec2::new(avail.width(), body.height()), Sense::hover());
        let painter = ui.painter_at(alloc.expand(2.0));
        let dark = theme::is_dark();
        // the plate itself: a raised body with the A1 corner cut, as on a real plate
        let corner = 14.0_f32.min(cell * 0.4);
        let outline = vec![
            Pos2::new(body.left() + corner, body.top()),
            body.right_top(),
            body.right_bottom(),
            body.left_bottom(),
            Pos2::new(body.left(), body.top() + corner),
        ];
        painter.add(egui::Shape::convex_polygon(outline, theme::panel(), Stroke::new(1.0_f32, theme::line())));
        let grid0 = Pos2::new(body.left() + pad + gut_l, body.top() + pad + gut_t);
        let lab_font = FontId::proportional(if m.cols > 12 { 10.0 } else { 12.0 });
        for c in 0..m.cols {
            if m.cols > 12 && c % 2 == 1 && cell < 22.0 {
                continue;
            }
            painter.text(Pos2::new(grid0.x + cell * (c as f32 + 0.5), grid0.y - 11.0), Align2::CENTER_CENTER, (c + 1).to_string(), lab_font.clone(), theme::muted());
        }
        for r in 0..m.rows {
            painter.text(Pos2::new(grid0.x - 14.0, grid0.y + cell * (r as f32 + 0.5)), Align2::CENTER_CENTER, ((b'A' + r as u8) as char).to_string(), lab_font.clone(), theme::muted());
        }
        let rad = cell * 0.42;
        let hover_pos = ui.input(|i| i.pointer.hover_pos());
        let shared: Vec<usize> = m.shared.iter().map(|(k, _)| *k).collect();
        let no_value = if dark { Color32::from_gray(92) } else { Color32::from_gray(196) };
        let val_font = FontId::proportional((rad * 0.5).clamp(9.0, 14.0));
        let mut hovered = None;
        let cur = self.ws.tree_sample;
        for k in 0..m.rows * m.cols {
            let (r, c) = (k / m.cols, k % m.cols);
            let centre = Pos2::new(grid0.x + cell * (c as f32 + 0.5), grid0.y + cell * (r as f32 + 0.5));
            st.drawn.push((k, centre, rad));
            if hover_pos.is_some_and(|p| p.distance(centre) <= rad + 1.0) && ui.rect_contains_pointer(alloc) {
                hovered = Some(k);
            }
            match m.wells[k] {
                None => {
                    painter.circle_stroke(centre, rad - 0.5, Stroke::new(1.0_f32, theme::line()));
                }
                Some((si, v)) => {
                    let fill = v.map(|v| viridis(m.t(v)));
                    painter.circle_filled(centre, rad, fill.map_or(no_value, |[a, b, c]| Color32::from_rgb(a, b, c)));
                    if let (true, Some(v), Some(rgb)) = (st.values, v, fill) {
                        let t = fmt(v);
                        let room = rad * 1.76;
                        let mut font = val_font.clone();
                        let mut w = text_w(ui, &t, &font);
                        // a long value gets a smaller size before it is given up on, down to the 9 pt floor
                        if w > room && font.size > 9.0 {
                            font.size = (font.size * room / w).floor().max(9.0);
                            w = text_w(ui, &t, &font);
                        }
                        if w <= room {
                            let [a, b, c] = ink_on(rgb);
                            painter.text(centre, Align2::CENTER_CENTER, t, font, Color32::from_rgb(a, b, c));
                            st.labels.0 += 1;
                        } else {
                            st.labels.1 += 1;
                        }
                    }
                    if si == cur {
                        painter.circle_stroke(centre, rad + 3.0, Stroke::new(2.0_f32, theme::text()));
                    }
                }
            }
            if shared.contains(&k) {
                painter.circle_stroke(centre, rad + 1.5, Stroke::new(2.5_f32, theme::warn()));
            }
        }
        if let Some(k) = hovered {
            painter.circle_stroke(st.drawn[k].1, rad + 3.0, Stroke::new(2.0_f32, theme::accent()));
        }
        st.hovered = hovered;
        // the colour scale beside the plate: a viridis bar, high at the top, with round ticks and the range under it
        if let Some((a, b)) = range {
            let bar = Rect::from_min_size(Pos2::new(body.right() + gap, grid0.y), Vec2::new(bar_w, ph));
            let mut mesh = egui::epaint::Mesh::default();
            let n = 64;
            for i in 0..=n {
                let f = i as f32 / n as f32;
                let [r8, g8, b8] = viridis(f as f64);
                let col = Color32::from_rgb(r8, g8, b8);
                let y = bar.bottom() - f * bar.height();
                mesh.colored_vertex(Pos2::new(bar.left(), y), col);
                mesh.colored_vertex(Pos2::new(bar.right(), y), col);
                if i > 0 {
                    let j = 2 * i as u32;
                    mesh.add_triangle(j - 2, j - 1, j);
                    mesh.add_triangle(j - 1, j + 1, j);
                }
            }
            painter.add(egui::Shape::mesh(mesh));
            painter.rect_stroke(bar, 0.0, Stroke::new(1.0_f32, theme::line()));
            for (tv, txt) in ticks.iter().zip(&tick_txt) {
                let f = if b > a { ((tv - a) / (b - a)) as f32 } else { 0.5 };
                let y = bar.bottom() - f * bar.height();
                painter.line_segment([Pos2::new(bar.right(), y), Pos2::new(bar.right() + 4.0, y)], Stroke::new(1.0_f32, theme::muted()));
                painter.text(Pos2::new(bar.right() + 8.0, y), Align2::LEFT_CENTER, txt, tick_font.clone(), theme::text());
            }
            if let Some(t) = &range_txt {
                painter.text(Pos2::new(bar.left(), bar.bottom() + 14.0), Align2::LEFT_CENTER, t, FontId::proportional(11.5), theme::muted());
            }
            // keys for the wells the scale does not colour
            let mut y = bar.bottom() + 36.0;
            let key_r = 6.0;
            painter.circle_stroke(Pos2::new(bar.left() + key_r, y), key_r - 0.5, Stroke::new(1.0_f32, theme::line()));
            painter.text(Pos2::new(bar.left() + 2.0 * key_r + 6.0, y), Align2::LEFT_CENTER, "No sample", FontId::proportional(11.5), theme::muted());
            if !m.missing.is_empty() {
                y += 18.0;
                painter.circle_filled(Pos2::new(bar.left() + key_r, y), key_r, no_value);
                painter.text(Pos2::new(bar.left() + 2.0 * key_r + 6.0, y), Align2::LEFT_CENTER, "No population", FontId::proportional(11.5), theme::muted());
            }
            st.scale = Some((bar, tick_txt.clone()));
        }
        // hover: the sample and its value; a click selects it, a double-click opens the population
        let resp = ui.interact(alloc, ui.id().with("plate_wells"), Sense::click());
        let mut select = None;
        let mut open = None;
        if let Some(k) = hovered {
            if let Some((si, v)) = m.wells[k] {
                let name = self.session.sample(si).name.clone();
                let val = v.map_or("no population".into(), |v| fmt(v));
                let heading = metric.heading(&self.session);
                egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), egui::Id::new("plate_tip"), |ui| {
                    ui.label(RichText::new(format!("{} · {name}", well_name((k / m.cols, k % m.cols)))).strong());
                    ui.label(format!("{heading}: {val}"));
                    theme::caption(ui, "Click to select · double-click to open the population");
                });
                if resp.double_clicked() {
                    open = Some(si);
                } else if resp.clicked() {
                    select = Some(k);
                }
            } else {
                egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), egui::Id::new("plate_tip"), |ui| {
                    ui.label(format!("{}: no sample", well_name((k / m.cols, k % m.cols))));
                });
            }
        }
        // under the plate: the selected well's readout, then what could not be placed
        ui.add_space(6.0);
        let shown = hovered.and_then(|k| m.wells[k].map(|w| (k, w))).or_else(|| m.wells.iter().enumerate().find_map(|(k, w)| w.filter(|w| w.0 == cur).map(|w| (k, w))));
        let left = body.left() - avail.left();
        ui.horizontal(|ui| {
            ui.add_space(left);
            match shown {
                Some((k, (si, v))) => {
                    ui.label(RichText::new(well_name((k / m.cols, k % m.cols))).monospace().strong());
                    ui.label(RichText::new(format!("· {} · {}", self.session.sample(si).name, metric.heading(&self.session))).color(theme::muted()));
                    ui.label(RichText::new(v.map_or("no population".into(), |v| fmt(v))).strong());
                }
                None => theme::caption(ui, "Rest the pointer on a well to see its sample and value; click selects the sample, double-click opens the population."),
            }
        });
        let labels = self.lay.plate.labels;
        if self.lay.plate.values && labels.1 > 0 {
            ui.horizontal(|ui| {
                ui.add_space(left);
                theme::caption(ui, format!("{} value{} did not fit in {} well{}: widen the window, or hover a well.", labels.1, if labels.1 == 1 { "" } else { "s" }, if labels.1 == 1 { "its" } else { "their" }, if labels.1 == 1 { "" } else { "s" }));
            });
        }
        ui.add_space(4.0);
        let mut pick_sample = None;
        ui.horizontal(|ui| {
            ui.add_space(left);
            ui.vertical(|ui| {
                if m.shared.is_empty() && m.unplaced.is_empty() {
                    theme::caption(ui, "Every sample has its own well.");
                    return;
                }
                ui.label(RichText::new("Placement problems").strong().color(theme::warn()));
                // the engine's sentences (the saved picture lists the same), each selecting the sample it hides
                let targets = m.shared.iter().map(|(_, v)| v[1]).chain(m.unplaced.iter().copied());
                let rows: Vec<(String, usize)> = m.problems().into_iter().zip(targets).collect();
                for (txt, si) in rows.iter().take(10) {
                    if ui.add(egui::Label::new(RichText::new(txt).size(12.5)).sense(Sense::click())).on_hover_text("Click to select this sample").clicked() {
                        pick_sample = Some(*si);
                    }
                }
                if rows.len() > 10 {
                    theme::caption(ui, format!("and {} more", rows.len() - 10));
                }
                if !m.unplaced.is_empty() {
                    theme::caption(ui, "A well comes from the $WELLID keyword, or from a zero-padded well such as A01 in the file name.");
                }
            });
        });
        if let Some(si) = pick_sample {
            self.ws.tree_sample = si;
            self.status = format!("Selected {}.", self.session.sample(si).name);
        }
        if let Some(k) = select {
            self.plate_select_well(k);
        }
        if let Some(si) = open {
            self.plate_open(si);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::layout_view::LayTab;
    use super::super::{workstation::Tab, App, Module};
    use crate::sample::LoadedSample;
    use eframe::egui::{self, Pos2, Rect};

    /// Five tubes: three on their own wells (92,550 / 400,407 / 170,652 events), one more claiming C02, one with no well.
    fn plate_app() -> App {
        let mut app = App::new();
        for (name, n) in [("run_A01.fcs", 92_550usize), ("run_C02.fcs", 400_407), ("run_D04.fcs", 170_652), ("again_C02.fcs", 5_000), ("beads.fcs", 1_000)] {
            let ev: Vec<f32> = (0..n).flat_map(|i| [(i % 5000) as f32, 1.0]).collect();
            app.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A"], vec![262_144.0; 2], ev));
        }
        app.set_module(Module::Layout);
        app.lay.tab = LayTab::Plate;
        app
    }

    struct Clock(f64);

    impl Clock {
        fn frame(&mut self, app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) {
            self.0 += 0.05;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1500.0, 900.0))), time: Some(self.0), events, ..Default::default() };
            let _ = ctx.run(input, |c| app.show(c));
        }
        fn click(&mut self, app: &mut App, ctx: &egui::Context, at: Pos2) {
            let b = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            self.frame(app, ctx, vec![egui::Event::PointerMoved(at)]);
            self.frame(app, ctx, vec![b(true)]);
            self.frame(app, ctx, vec![b(false)]);
            self.0 += 1.0; // the next click is not a double-click
        }
    }

    fn centre(app: &App, k: usize) -> Pos2 {
        app.lay.plate.drawn.iter().find(|d| d.0 == k).expect("the well is drawn").1
    }

    #[test]
    fn the_plate_tab_draws_every_well_and_a_viridis_scale_with_separated_ticks() {
        let ctx = egui::Context::default();
        let mut app = plate_app();
        let mut clock = Clock(1.0);
        for _ in 0..3 {
            clock.frame(&mut app, &ctx, vec![]);
        }
        let st = &app.lay.plate;
        assert_eq!(st.drawn.len(), 96, "a 96-well plate: every well is drawn, empty ones as outlines");
        let (bar, ticks) = st.scale.clone().expect("the colour scale is drawn beside the plate");
        assert_eq!(ticks, vec!["100,000", "200,000", "300,000", "400,000"]);
        let right_of_plate = st.drawn.iter().map(|d| d.1.x + d.2).fold(0.0f32, f32::max);
        assert!(bar.left() > right_of_plate && bar.height() > 200.0, "{bar:?}");
        // wells are circles on a grid, large enough to read at 1500 x 900
        let (a1, a2) = (centre(&app, 0), centre(&app, 1));
        assert!((a2.x - a1.x) > 40.0 && (a2.y - a1.y).abs() < 0.01, "{a1:?} {a2:?}");
        assert_eq!(app.plate_title(), "Event count · All Events");
        assert_eq!(app.plate().unwrap().header(), "96 wells · 3 samples placed · 1 with no well · 1 well claimed twice");
        // values in the wells when they fit
        app.lay.plate.values = true;
        clock.frame(&mut app, &ctx, vec![]);
        assert_eq!(app.lay.plate.labels, (3, 0), "all three values fit in wells of this size");
        // 384 wells on request
        app.lay.plate.plate384 = true;
        clock.frame(&mut app, &ctx, vec![]);
        assert_eq!(app.lay.plate.drawn.len(), 384);
        // the saved picture says the same
        let fig = app.plate_figure().unwrap();
        assert_eq!(fig.texts()[0], "Event count · All Events");
    }

    #[test]
    fn hovering_a_well_names_it_a_click_selects_its_sample_and_a_double_click_opens_it() {
        let ctx = egui::Context::default();
        let mut app = plate_app();
        let mut clock = Clock(1.0);
        for _ in 0..3 {
            clock.frame(&mut app, &ctx, vec![]);
        }
        assert_eq!(app.ws.tree_sample, 0);
        let c02 = 2 * 12 + 1;
        let at = centre(&app, c02);
        clock.frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
        clock.frame(&mut app, &ctx, vec![]);
        assert_eq!(app.lay.plate.hovered, Some(c02));
        clock.click(&mut app, &ctx, at);
        assert_eq!(app.ws.tree_sample, 1, "C02 holds run_C02.fcs (the first to claim it)");
        assert!(app.status.contains("run_C02.fcs (well C02)"), "{}", app.status);
        // an empty well selects nothing, nor does the gap between wells
        let h12 = centre(&app, 7 * 12 + 11);
        clock.click(&mut app, &ctx, h12);
        assert_eq!(app.ws.tree_sample, 1);
        let d04 = centre(&app, 3 * 12 + 3);
        let step = centre(&app, 1).x - centre(&app, 0).x;
        clock.click(&mut app, &ctx, Pos2::new(d04.x + step / 2.0, d04.y + step / 2.0));
        assert_eq!(app.ws.tree_sample, 1);
        // a double-click opens All Events of D04's sample in a graph on the Workstation
        let b = |pressed| egui::Event::PointerButton { pos: d04, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        clock.frame(&mut app, &ctx, vec![egui::Event::PointerMoved(d04)]);
        clock.frame(&mut app, &ctx, vec![b(true), b(false), b(true), b(false)]);
        assert_eq!(app.module(), Module::Workstation);
        let Tab::Graph(id) = app.ws.tab else { panic!("a graph opened") };
        assert_eq!(app.session.window(id).unwrap().sample, 2);
    }

    #[test]
    fn a_well_claimed_twice_and_a_sample_with_no_well_are_listed_under_the_plate() {
        let ctx = egui::Context::default();
        let mut app = plate_app();
        let mut clock = Clock(1.0);
        for _ in 0..3 {
            clock.frame(&mut app, &ctx, vec![]);
        }
        assert_eq!(app.lay.plate.problems, vec!["C02: claimed by run_C02.fcs and again_C02.fcs; run_C02.fcs is shown".to_string(), "No well: beads.fcs".to_string()]);
        let m = app.plate().unwrap().clone();
        assert_eq!((m.shared.clone(), m.unplaced.clone()), (vec![(25, vec![1, 3])], vec![4]));
        // every sample is accounted for: placed, hidden behind a shared well, or without a well
        assert_eq!(m.placed() + m.shared.iter().map(|(_, v)| v.len() - 1).sum::<usize>() + m.unplaced.len(), 5);
        // with every sample on its own well nothing is listed
        let mut app2 = App::new();
        app2.session.add_sample(LoadedSample::synthetic("x_B03.fcs", &["FSC-A", "SSC-A"], vec![1024.0; 2], vec![1.0, 2.0]));
        app2.set_module(Module::Layout);
        app2.lay.tab = LayTab::Plate;
        for _ in 0..3 {
            clock.frame(&mut app2, &ctx, vec![]);
        }
        assert!(app2.lay.plate.problems.is_empty());
        assert_eq!(app2.plate().unwrap().header(), "96 wells · 1 sample placed");
    }
}
