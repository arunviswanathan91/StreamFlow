//! Clustering, shown as a figure: the picture of [`crate::cluster_figure`] on the screen, where pointing at a cluster
//! shows it alone, a click keeps it, and a click on a marker colours the map by it.

use super::discover_panels::clus_key;
use super::layout_view::{figure_textures, paint_figure};
use super::picture::{self, Ask, What};
use super::shell::thousands;
use super::{theme, App};
use crate::cluster_figure::{ramp, ClusterFigure, Look, Part, Source, SHAPES};
use crate::figure::Figure;
use eframe::egui::{self, Align, Color32, Layout, Pos2, Rect, RichText, Sense, TextureHandle, Vec2};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

type Key = (u64, u32, u32, Look);

#[derive(Default)]
pub struct State {
    /// The figure is shown instead of the list.
    pub on: bool,
    /// The marker the large map is coloured by.
    pub marker: Option<usize>,
    hot: Option<usize>,
    data: Option<(u64, Arc<ClusterFigure>)>,
    drawn: HashMap<Part, (Key, Rc<Figure>, Vec<TextureHandle>)>,
}

impl App {
    pub fn show_cluster_figure(&mut self, on: bool) {
        self.disc.figure.on = on;
    }

    /// The clusters there are now as a figure; made once for a clustering and its names.
    pub(crate) fn cluster_figure(&mut self) -> Option<Arc<ClusterFigure>> {
        use std::hash::{Hash, Hasher};
        let (input, clus) = (self.disc.input.as_ref()?, self.disc.clus.as_ref()?);
        let (n, m) = (input.n(), input.d());
        let xy = self.disc.emb.as_ref().filter(|e| e.input.n() == n && (Arc::ptr_eq(&e.input.rows, &input.rows) || e.input.rows == input.rows)).map(|e| e.xy.clone());
        let names: Vec<String> = (0..clus.n_clusters).map(|c| self.cluster_name(c)).collect();
        let markers: Vec<String> = input.request.features.iter().map(|f| self.session.marker(f).unwrap_or_else(|| crate::session::short_name(f))).collect();
        let mut samples: Vec<usize> = input.rows.iter().map(|r| r.0).collect();
        samples.sort_unstable();
        samples.dedup();
        let titles: Vec<String> = samples.iter().map(|&s| self.short_sample(s)).collect();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (clus_key(clus), Arc::as_ptr(&clus.labels) as usize, xy.as_ref().map(|x| Arc::as_ptr(x) as usize), &names, &markers, &titles).hash(&mut h);
        let key = h.finish();
        if let Some((k, f)) = &self.disc.figure.data {
            if *k == key {
                return Some(f.clone());
            }
        }
        let place: HashMap<usize, usize> = samples.iter().enumerate().map(|(i, s)| (*s, i)).collect();
        let sample = input.rows.iter().map(|r| place[&r.0]).collect();
        let f = Arc::new(ClusterFigure::new(Source { names, markers, samples: titles, values: &input.feats, xy: xy.as_ref().map(|x| &x[..]), labels: &clus.labels, sample, medians: &clus.medians })?);
        debug_assert_eq!(f.markers.len(), m);
        let st = &mut self.disc.figure;
        st.data = Some((key, f.clone()));
        st.drawn.clear();
        st.hot = None;
        st.marker = st.marker.filter(|j| *j < m);
        Some(f)
    }

    /// The order the arrow keys go through the clusters: the tree's when the figure is shown.
    pub(super) fn cluster_order(&mut self, k: usize) -> Vec<usize> {
        let on = self.disc.figure.on && self.module == super::Module::Clustering;
        on.then(|| self.cluster_figure()).flatten().map_or_else(|| (0..k).collect(), |f| f.order.clone())
    }

    /// "List | Figure", at the right of the line above the clusters.
    pub(super) fn figure_switch(&mut self, ui: &mut egui::Ui) {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            for (on, name, tip) in [(true, "Figure", "The map, a small histogram for every cluster and marker, and the share in every sample, as one picture"), (false, "List", "One row for each cluster, with its numbers, its name and its tick")] {
                if theme::toggle(ui, self.disc.figure.on == on, name).on_hover_text(tip).clicked() {
                    self.disc.figure.on = on;
                }
            }
            if self.disc.figure.on {
                if ui.button("Export all…").on_hover_text("Every part as one picture or as a file each: PNG, TIFF, WebP, SVG or PDF. Click a part to copy or export it alone.").clicked() {
                    picture::ask(ui.ctx(), Ask::All);
                }
                picture::format_menu(ui);
            }
        });
    }

    pub(super) fn cluster_figure_screen(&mut self, ui: &mut egui::Ui) {
        let Some(f) = self.cluster_figure() else {
            theme::caption(ui, "The markers of these clusters are no longer loaded. Cluster again to see the figure.");
            return;
        };
        let sel = self.disc.look.on();
        let st = &self.disc.figure;
        let look = Look { alone: st.hot.or(if sel.len() == 1 { Some(sel[0]) } else { None }), marker: st.marker };
        // a picture shows the clusters that were clicked, not the one the pointer happens to rest on
        let still = Look { alone: if sel.len() == 1 { Some(sel[0]) } else { None }, marker: st.marker };
        let ppp = ui.ctx().pixels_per_point();
        let (mut hot, mut click, mut marker) = (None, None, None);
        egui::ScrollArea::both().id_salt("cluster figure").auto_shrink([false, false]).show(ui, |ui| {
            let width = (ui.available_width() - 14.0).max(420.0).floor();
            let page = f.page(width);
            let right = page.parts.iter().map(|p| p.1 + p.3).fold(width, f32::max);
            let (all, _) = ui.allocate_exact_size(Vec2::new(right, page.height), Sense::hover());
            for (name, y) in &page.headings {
                ui.painter().text(all.min + Vec2::new(2.0, y + 11.0), egui::Align2::LEFT_CENTER, name, theme::bold(ui.ctx(), 12.5), theme::text());
            }
            for (part, x, y, w, h) in page.parts {
                let rect = Rect::from_min_size(all.min + Vec2::new(x, y), Vec2::new(w, h));
                let wide = if part == Part::Grid { f.grid_width(width) } else { w };
                // the small maps answer to a click, not to every move of the pointer
                let of_part = |l: Look| match part {
                    Part::Map | Part::Grid => l,
                    Part::Sample(_) => Look { marker: None, ..l },
                    Part::Marker(_) => Look { marker: None, ..still },
                };
                let (look, still) = (of_part(look), of_part(still));
                let title = match part {
                    Part::Map => format!("Map {}", look.marker.map_or("clusters", |j| &f.markers[j])),
                    Part::Grid => "Clusters and their markers".into(),
                    Part::Sample(q) => format!("Map {}", f.samples[q]),
                    Part::Marker(j) => format!("Map {}", f.markers[j]),
                };
                let of = f.clone();
                picture::mark(ui, format!("figure {part:?}"), title, rect, 0, What::Made(Arc::new(move |dots| of.part(part, wide, still, dots))), false);
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let key = (self.disc.figure.data.as_ref().map_or(0, |d| d.0), wide.to_bits(), ppp.to_bits(), look);
                if self.disc.figure.drawn.get(&part).is_none_or(|d| d.0 != key) {
                    let fig = f.part(part, wide, look, ppp);
                    let tex = figure_textures(ui.ctx(), &format!("{part:?}"), &fig);
                    self.disc.figure.drawn.insert(part, (key, Rc::new(fig), tex));
                }
                let (_, fig, tex) = &self.disc.figure.drawn[&part];
                paint_figure(ui.painter(), rect, fig, tex);
                let r = ui.interact(rect, egui::Id::new(("cluster figure", part)), Sense::click());
                let at = r.hover_pos().map(|p| (p - rect.min).to_pos2());
                let Some(Pos2 { x, y }) = at else { continue };
                let (c, j) = match part {
                    Part::Map => (f.cluster_near(w, x, y), None),
                    Part::Grid => f.grid_at(wide, x, y),
                    Part::Sample(_) => (None, None),
                    Part::Marker(j) => (None, Some(j)),
                };
                hot = hot.or(c);
                if c.is_some() || j.is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if r.clicked() {
                    marker = marker.or(j);
                    if matches!(part, Part::Map | Part::Grid) && j.is_none() {
                        click = Some(c);
                    }
                }
            }
            let line = Rect::from_min_size(all.min + Vec2::new(2.0, page.words), Vec2::new(width - 4.0, 20.0));
            let mut line = ui.new_child(egui::UiBuilder::new().max_rect(line).layout(Layout::left_to_right(Align::Center)));
            self.figure_words(&mut line, &f, look);
        });
        if self.disc.figure.hot != hot {
            self.disc.figure.hot = hot;
            ui.ctx().request_repaint();
        }
        if let Some(j) = marker {
            let m = &mut self.disc.figure.marker;
            *m = if *m == Some(j) { None } else { Some(j) };
        }
        if let Some(c) = click {
            // a second click on the same cluster lets go of it
            self.disc_look_at(c.filter(|c| sel != [*c]), false);
        }
    }

    /// What is pointed at, in words.
    fn figure_words(&self, ui: &mut egui::Ui, f: &ClusterFigure, look: Look) {
        let say = |ui: &mut egui::Ui, t: String| ui.label(RichText::new(t).size(12.0).color(theme::muted()));
        ui.spacing_mut().item_spacing.x = 6.0;
        let Some(c) = look.alone else {
            match look.marker {
                None => {
                    let how = if f.has_map { "Point at a cluster to see it alone. Click a marker to colour the map by it." } else { "Point at a cluster to see it alone." };
                    let many = if f.samples.len() > SHAPES { " Each circle at the right is one sample." } else { "" };
                    say(ui, format!("{how}{many} Deeper colour: a higher median. Grey: all cells."));
                }
                Some(j) => {
                    say(ui, "Coloured by".into());
                    ui.label(RichText::new(&f.markers[j]).size(12.0).strong());
                    say(ui, "low".into());
                    let (r, _) = ui.allocate_exact_size(Vec2::new(70.0, 7.0), Sense::hover());
                    for q in 0..35 {
                        let [a, b, c] = ramp((q * 255 / 34) as u8);
                        ui.painter().rect_filled(Rect::from_min_size(r.min + Vec2::new(2.0 * q as f32, 0.0), Vec2::new(2.0, 7.0)), 0.0, Color32::from_rgb(a, b, c));
                    }
                    say(ui, "high (0.5th to 99.5th percentile)".into());
                }
            }
            return;
        };
        ui.label(RichText::new(&f.names[c]).size(12.0).strong());
        let shares: Vec<String> = f.samples.iter().zip(&f.share[c]).take(SHAPES).map(|(s, v)| if *v < 10.0 { format!("{s} {v:.1} %") } else { format!("{s} {v:.0} %") }).collect();
        say(ui, format!("{} cells. {}{}.", thousands(f.counts[c]), shares.join(", "), if f.samples.len() > SHAPES { ", …" } else { "" }));
        if let Some(s) = f.one_sample(c) {
            ui.label(RichText::new(format!("Nearly all from {}: check for a staining difference before reading it as biology.", f.samples[s])).size(12.0).color(theme::warn()));
        }
    }
}
