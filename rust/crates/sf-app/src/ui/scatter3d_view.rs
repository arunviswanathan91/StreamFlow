//! 3-D scatter module: three channels of one population as a cloud; drag to turn, scroll to zoom (see `crate::scatter3d`).

use super::{theme, App};
use crate::scatter3d::{cloud, project, Cloud};
use crate::stats_table::pop_label;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke};

pub struct State {
    pub sample: usize,
    pub path: Vec<String>,
    pub chans: [String; 3],
    pub yaw: f64,
    pub pitch: f64,
    pub zoom: f64,
    pub max_points: usize,
    /// The cloud and what it was made from.
    pub cloud: Option<(String, Result<Cloud, String>)>,
    /// Where the cube was drawn last frame (tests).
    pub rect: Option<Rect>,
}

impl Default for State {
    fn default() -> Self {
        State { sample: 0, path: Vec::new(), chans: Default::default(), yaw: 0.6, pitch: 0.35, zoom: 1.0, max_points: 20_000, cloud: None, rect: None }
    }
}

impl App {
    fn scatter3d_cloud(&mut self) -> Option<&Cloud> {
        let s = &self.s3d;
        let key = format!("{}|{:?}|{:?}|{}|{}", s.sample, s.path, s.chans, s.max_points, self.session.version(s.sample));
        if self.s3d.cloud.as_ref().map(|c| &c.0) != Some(&key) {
            let refs: Vec<&str> = self.s3d.path.iter().map(String::as_str).collect();
            let node = if refs.is_empty() { Some(sf_gating::GateTree::ROOT) } else { self.session.tree(self.s3d.sample).find(&refs) };
            let chans = self.s3d.chans.clone();
            let r = match node {
                Some(n) => cloud(&mut self.session, self.s3d.sample, n, [&chans[0], &chans[1], &chans[2]], self.s3d.max_points),
                None => Err("this sample has no such population".into()),
            };
            self.s3d.cloud = Some((key, r));
        }
        self.s3d.cloud.as_ref().and_then(|c| c.1.as_ref().ok())
    }

    pub(super) fn scatter3d_screen(&mut self, ui: &mut egui::Ui) {
        let n = self.session.samples().len();
        if n == 0 {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Load samples first (File ▸ Load FCS…).").color(theme::muted())));
            return;
        }
        if self.s3d.sample >= n {
            self.s3d.sample = 0;
        }
        let chans = self.session.sample(self.s3d.sample).channels.clone();
        // default channels: the first three that are not scatter or time
        if self.s3d.chans.iter().any(|c| !chans.contains(c)) {
            let pick: Vec<String> = chans.iter().filter(|c| { let u = sf_core::paramclass::upper_name(c); !u.contains("FSC") && !u.contains("SSC") && !u.contains("TIME") }).take(3).cloned().collect();
            let fill: Vec<String> = pick.into_iter().chain(chans.iter().cloned()).take(3).collect();
            for (k, c) in fill.into_iter().enumerate() {
                self.s3d.chans[k] = c;
            }
        }
        self.dock(ui, super::docks::Side::Left, 270.0, |app, ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(14.0)).show(ui, |ui| {
            ui.label(RichText::new("3D scatter").strong().size(16.0));
            theme::caption(ui, "Three channels of one population. Drag to turn, scroll to zoom. Colour follows Z.");
            theme::section(ui, "Sample");
            let name = app.session.samples()[app.s3d.sample].name.clone();
            super::theme::combo("s3d_sample").width(ui.available_width().min(230.0)).selected_text(name).show_ui(ui, |ui| {
                for i in 0..n {
                    let nm = app.session.samples()[i].name.clone();
                    ui.selectable_value(&mut app.s3d.sample, i, nm);
                }
            });
            theme::section(ui, "Population");
            let tree = app.session.tree(app.s3d.sample).clone();
            let paths: Vec<Vec<String>> = tree.self_and_descendants(sf_gating::GateTree::ROOT).unwrap_or_default().into_iter().filter_map(|k| tree.path(k).ok()).collect();
            super::theme::combo("s3d_pop").width(ui.available_width().min(230.0)).selected_text(pop_label(&app.s3d.path)).show_ui(ui, |ui| {
                for p in &paths {
                    ui.selectable_value(&mut app.s3d.path, p.clone(), pop_label(p));
                }
            });
            theme::section(ui, "Channels");
            for (k, axis) in ["X", "Y", "Z (colour)"].iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(*axis);
                    super::theme::combo(("s3d_ch", k)).width((ui.available_width() - 8.0).clamp(90.0, 170.0)).selected_text(app.session.channel_label(&app.s3d.chans[k])).show_ui(ui, |ui| {
                        let q = super::theme::param_search(ui, ("s3d_ch", k), chans.len(), true);
                        for c in chans.iter().filter(|c| super::theme::param_matches(&q, &[c.as_str(), &app.session.channel_label(c)])) {
                            ui.selectable_value(&mut app.s3d.chans[k], c.clone(), app.session.channel_label(c));
                        }
                    });
                });
            }
            theme::section(ui, "View");
            // the slider, its value and its label within the panel's width
            ui.spacing_mut().slider_width = (ui.available_width() - 150.0).clamp(60.0, 200.0);
            ui.add(egui::Slider::new(&mut app.s3d.max_points, 2_000..=100_000).logarithmic(true).text("events drawn"));
            if ui.button("Front view").clicked() {
                app.s3d.yaw = 0.0;
                app.s3d.pitch = 0.0;
            }
            theme::caption(ui, "Each channel is on the scale a graph window gives it (logicle for fluorescence) and scaled to its 0.5–99.5 % range. Large populations are thinned evenly.");
        });
        });
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::bg()).inner_margin(egui::Margin::same(14.0))).show_inside(ui, |ui| {
            let side = ui.available_width().min(ui.available_height() - 30.0).max(200.0);
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(side, side), Sense::click_and_drag());
            super::picture::here(ui, "3-D", "3-D plot", rect);
            self.s3d.rect = Some(rect);
            if resp.dragged() {
                let d = resp.drag_delta();
                self.s3d.yaw += d.x as f64 * 0.01;
                self.s3d.pitch = (self.s3d.pitch + d.y as f64 * 0.01).clamp(-1.5, 1.5);
            }
            if resp.hovered() {
                let scroll = ui.input(|i| i.smooth_scroll_delta.y) as f64;
                if scroll != 0.0 {
                    self.s3d.zoom = (self.s3d.zoom * (1.0 + scroll * 0.002)).clamp(0.3, 6.0);
                }
            }
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 0.0, Color32::WHITE);
            let (yaw, pitch, zoom) = (self.s3d.yaw, self.s3d.pitch, self.s3d.zoom);
            let scale = side as f64 * 0.55 * zoom;
            let to_screen = |p: [f64; 3]| {
                let (x, y, depth) = project(p, yaw, pitch);
                (Pos2::new(rect.center().x + (x * scale) as f32, rect.center().y - (y * scale) as f32), depth)
            };
            let labels = [0, 1, 2].map(|k| self.session.channel_label(&self.s3d.chans[k]));
            let Some(cl) = self.scatter3d_cloud().cloned() else {
                let msg = self.s3d.cloud.as_ref().and_then(|c| c.1.as_ref().err().cloned()).unwrap_or_default();
                painter.text(rect.center(), Align2::CENTER_CENTER, msg, FontId::proportional(14.0), theme::GATE_RED);
                return;
            };
            // the cube's edges, then the points far to near
            let corners: Vec<[f64; 3]> = (0..8).map(|i| [((i & 1) as f64) - 0.5, (((i >> 1) & 1) as f64) - 0.5, (((i >> 2) & 1) as f64) - 0.5]).collect();
            let edge = Stroke::new(1.0_f32, Color32::from_gray(190));
            for a in 0..8usize {
                for b in (a + 1)..8 {
                    if (a ^ b).count_ones() == 1 {
                        painter.line_segment([to_screen(corners[a]).0, to_screen(corners[b]).0], edge);
                    }
                }
            }
            let mut pts: Vec<(Pos2, f64, f64)> = cl.pts.iter().map(|p| {
                let (s, depth) = to_screen(*p);
                (s, depth, p[2] + 0.5)
            }).collect();
            pts.sort_by(|a, b| b.1.total_cmp(&a.1));
            let mut mesh = egui::Mesh::default();
            for (s, _, z) in &pts {
                if !rect.contains(*s) {
                    continue;
                }
                let [r, g, b] = crate::density::pseudocolor(z.clamp(0.0, 1.0));
                mesh.add_colored_rect(Rect::from_center_size(*s, egui::vec2(2.0, 2.0)), Color32::from_rgb(r, g, b));
            }
            painter.add(Shape::mesh(mesh));
            // axis names at the ends of the three edges from the origin corner
            let o = [-0.5, -0.5, -0.5];
            for (k, end) in [[0.55, -0.5, -0.5], [-0.5, 0.55, -0.5], [-0.5, -0.5, 0.55]].iter().enumerate() {
                let (a, b) = (to_screen(o).0, to_screen(*end).0);
                painter.line_segment([a, b], Stroke::new(1.5_f32, Color32::from_gray(90)));
                painter.text(b, Align2::CENTER_CENTER, &labels[k], FontId::proportional(12.0), Color32::from_gray(40));
            }
            let drawn = super::banner::subsample_text(cl.pts.len(), cl.total).unwrap_or_else(|| format!("All {} events drawn", cl.pts.len()));
            ui.label(RichText::new(drawn).size(11.0).color(theme::muted()));
        });
    }
}
