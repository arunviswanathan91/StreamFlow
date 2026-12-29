//! The Image Wall (plan I2): an ordinary Workstation graph tile drawn as the images of its population's events, page
//! by page, in file order, sorted by any parameter or in a seeded random order. Its settings sit in the Inspector;
//! clicking an image picks the event: it is shown large in the Inspector and ringed in orange (the seeker) on every
//! plot of its sample. Resting the pointer on a plot of a sample with images shows the nearest event's image.
//!
//! The wall's settings are the engine's (`session.images.walls`, shared with the agent's `image_wall`), the order and
//! the export picture are the engine's (`wall_rows`, `wall_picture`), and every square is the engine's own drawing of
//! the image (`imaging::draw_image`) at the image's native size. Display settings change the pictures only, never the
//! data.
//!
//! Clarity: each picture is uploaded at its native pixel size and drawn at a whole multiple of it in physical pixels
//! (pixels_per_point counted), on whole pixels, with nearest filtering, so every camera pixel is an even, sharp
//! square. A channel's "Smooth" turns on linear filtering instead. Only when a square is smaller than the image
//! itself is it scaled down (linear filtering).

use super::graph::Mapper;
use super::{icons, theme, App};
use crate::density::PlotKind;
use crate::imaging::{self, auto_ranges, ChannelDisplay, EventImage, WallMode, WallSort, WallSpec};
use crate::session::GraphWindow;
use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, RichText, Sense, Stroke, TextureFilter, TextureHandle, TextureOptions, Vec2};
use sf_gating::{GateTree, NodeId};
use std::collections::HashMap;
use std::sync::Arc;

/// The seeker's orange.
pub(crate) const SEEK: Color32 = Color32::from_rgb(0xE8, 0x74, 0x1C);

/// What a square of the wall holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame {
    Image,
    /// The event has no image file ("No image data").
    NoImage,
    /// The frame has no object in any channel: no contrast above its own noise, so no mask.
    NoObject,
}

struct Cell {
    row: usize,
    frame: Frame,
    /// One picture per square: the overlay, or each shown channel alone.
    tex: Vec<TextureHandle>,
    native: usize,
}

struct Page {
    key: u64,
    cells: Vec<Cell>,
}

/// What a wall drew in the last frame: the page bar's words and every square (for the pointer and for checks).
#[derive(Debug, Default, Clone)]
pub(crate) struct Drawn {
    #[cfg_attr(not(test), allow(dead_code))]
    pub bar: String,
    pub cells: Vec<(usize, Rect, Frame)>,
    /// Side of one image square in physical pixels.
    pub side_px: f32,
}

#[derive(Default)]
pub struct State {
    /// Graph windows shown as an Image Wall, with the name of their sample (a window id that comes back for another
    /// sample after a new workspace is not a wall).
    pub walls: HashMap<u64, String>,
    /// The event ringed on every plot of its sample: (sample, event row).
    pub seek: Option<(usize, usize)>,
    /// The event shown large in the Inspector.
    pub picked: Option<(usize, usize)>,
    /// What the Inspector shows large: 0 the overlay, k channel k alone.
    pub big: usize,
    /// The name typed for "Add event N to the set".
    pub set_name: String,
    rows: HashMap<u64, (u64, Arc<Vec<usize>>, usize)>,
    pages: HashMap<u64, Page>,
    picked_tex: Option<(u64, Vec<TextureHandle>, usize, Frame)>,
    hover_pts: Option<(u64, Vec<(f64, f64)>, Vec<usize>)>,
    hover_tex: Option<(u64, TextureHandle)>,
    pub(crate) drawn: HashMap<u64, Drawn>,
}

fn hash_of<T: std::hash::Hash>(t: T) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    t.hash(&mut h);
    h.finish()
}

/// Nearest filtering when enlarged (every camera pixel a sharp square), linear when "Smooth" is on; linear when
/// made smaller.
fn options(smooth: bool) -> TextureOptions {
    TextureOptions { magnification: if smooth { TextureFilter::Linear } else { TextureFilter::Nearest }, minification: TextureFilter::Linear, ..TextureOptions::LINEAR }
}

/// The side of an image square in physical pixels: the largest whole multiple of the image's own size that fits in
/// `avail_px`, or `avail_px` (whole pixels) when not even the image's own size fits.
pub(crate) fn crisp_side(avail_px: f32, native: usize) -> f32 {
    let n = native.max(1) as f32;
    let k = (avail_px / n).floor();
    if k >= 1.0 {
        k * n
    } else {
        avail_px.floor().max(1.0)
    }
}

/// A position on a whole physical pixel.
fn snap(v: f32, ppp: f32) -> f32 {
    (v * ppp).round() / ppp
}

/// One picture of an event at its native size, square (a non-square image is centred on black): the shown channels
/// overlaid in their colours, or channel `only` alone in grey. The engine's own drawing at scale 1.
fn native_picture(img: &EventImage, disp: &[ChannelDisplay], ranges: &[imaging::Range], only: Option<usize>) -> (usize, Vec<u8>) {
    let n = img.planes.first().map_or(1, |p| p.w.max(p.h)).max(1);
    let mut out = vec![0u8; n * n * 4];
    for px in out.chunks_exact_mut(4) {
        px[3] = 255;
    }
    // smoothing on screen is the texture's filtering, not a blur of the pixels
    let flat: Vec<ChannelDisplay> = disp.iter().map(|d| ChannelDisplay { smooth: false, ..d.clone() }).collect();
    imaging::draw_image(&mut out, n, 0, 0, n, img, &flat, ranges, only);
    (n, out)
}

/// No channel of the image holds an object (Otsu finds no contrast above the frame's own noise in any of them).
fn no_object(img: &EventImage) -> bool {
    img.planes.iter().all(|p| sf_core::imgfeat::mask(p, sf_core::imgfeat::MaskRule::Otsu).map_or(true, |(m, _)| !m.iter().any(|&b| b)))
}

fn texture(ctx: &egui::Context, name: String, n: usize, rgba: &[u8], smooth: bool) -> TextureHandle {
    super::picture::texture(ctx, name, egui::ColorImage::from_rgba_unmultiplied([n, n], rgba), options(smooth))
}

/// A feature value the way the Inspector shows it.
fn value(v: f32) -> String {
    let a = v.abs();
    if !v.is_finite() {
        "–".into()
    } else if a >= 1000.0 {
        let s = super::shell::thousands(a.round() as usize);
        if v < 0.0 {
            format!("-{s}")
        } else {
            s
        }
    } else if a >= 100.0 {
        format!("{v:.0}")
    } else if a >= 10.0 {
        format!("{v:.1}")
    } else if a >= 1.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.3}")
    }
}

/// The sample says it is synthetic ($CYT and the like): the screens then say so.
fn synthetic(s: &crate::sample::LoadedSample) -> Option<String> {
    ["$CYT", "CYT", "$SRC", "$SYS"].iter().find_map(|k| s.keywords.get(*k)).filter(|v| {
        let l = v.to_lowercase();
        l.contains("synthetic") || l.contains("simulated")
    }).cloned()
}

impl App {
    /// Is graph window `id` shown as an Image Wall? (Its sample must still have images linked.)
    pub fn is_image_wall(&self, id: u64) -> bool {
        let Some(name) = self.img.walls.get(&id) else { return false };
        self.session.window(id).is_some_and(|w| self.session.samples().get(w.sample).is_some_and(|s| &s.name == name) && self.session.images.link(name).is_some())
    }

    /// Show graph window `id` as an Image Wall, or as its plot again (exactly as it was: the plot is never touched).
    pub fn set_image_wall(&mut self, id: u64, on: bool) -> Result<(), String> {
        if !on {
            self.img.walls.remove(&id);
            self.img.pages.remove(&id);
            self.img.drawn.remove(&id);
            return Ok(());
        }
        let w = self.session.window(id).cloned().ok_or("that graph is closed")?;
        let name = self.session.sample(w.sample).name.clone();
        if self.session.images.link(&name).is_none() {
            return Err(format!("No image data: no images are linked to {name}. Link them first (File ▸ Link images…)."));
        }
        self.img.walls.insert(id, name);
        Ok(())
    }

    /// Open a population as an Image Wall tile of its own, beside its plot when that is open.
    pub fn open_image_wall(&mut self, sample: usize, node: NodeId) -> Result<u64, String> {
        let name = self.session.sample(sample).name.clone();
        if self.session.images.link(&name).is_none() {
            return Err(format!("No image data: no images are linked to {name}"));
        }
        let existing = self.session.windows.iter().find(|w| w.sample == sample && w.node == node && self.is_image_wall(w.id)).map(|w| w.id);
        let id = match existing {
            Some(id) => id,
            None => match self.session.windows.iter().find(|w| w.sample == sample && w.node == node).cloned() {
                Some(plot) => self.session.open_window_like(&plot),
                None => self.session.open_population(sample, node)?,
            },
        };
        self.ws.tab = super::workstation::Tab::Graph(id);
        self.set_image_wall(id, true)?;
        Ok(id)
    }

    /// File ▸ Link images…: a folder of per-event images for the sample shown, then its Image Wall beside its plot.
    pub(super) fn link_images_dialog(&mut self) {
        let n = self.session.samples().len();
        if n == 0 {
            return;
        }
        let si = self.active_graph().and_then(|id| self.session.window(id)).map_or(self.ws.tree_sample.min(n - 1), |w| w.sample);
        let Some(dir) = rfd::FileDialog::new().set_title(format!("Folder of images for {}", self.session.sample(si).name)).pick_folder() else { return };
        // the user's own choice in a dialog: not an agent call, so the agent folder rules do not apply
        self.link_and_open_wall(si, &dir.display().to_string(), false);
    }

    /// File > Link Amnis .cif: link the shown sample (an FCS that IDEAS exported) to its `.cif` by Object Number.
    pub(super) fn link_cif_dialog(&mut self) {
        let n = self.session.samples().len();
        if n == 0 {
            return;
        }
        let si = self.active_graph().and_then(|id| self.session.window(id)).map_or(self.ws.tree_sample.min(n - 1), |w| w.sample);
        let Some(f) = rfd::FileDialog::new().set_title(format!("Amnis image file for {}", self.session.sample(si).name)).add_filter("Amnis image file", &["cif", "rif"]).pick_file() else { return };
        self.link_and_open_wall(si, &f.display().to_string(), false);
    }

    /// File > Open images as a sample (a folder) / Open Amnis .cif: a sample of its own, then its Image Wall.
    pub(super) fn open_images_dialog(&mut self, cif: bool) {
        use sf_core::json::Json;
        let picked = if cif { rfd::FileDialog::new().add_filter("Amnis image file", &["cif", "rif"]).pick_file() } else { rfd::FileDialog::new().set_title("Folder of per-event images (or of one folder per class)").pick_folder() };
        let Some(p) = picked else { return };
        match self.im_open_images(&Json::obj().with("path", Json::Str(p.display().to_string()))) {
            Ok(t) => self.status = t.lines().next().unwrap_or("").to_string(),
            Err(e) => {
                self.fail(e);
                return;
            }
        }
        let si = self.session.samples().len() - 1;
        let _ = self.open_tab(si, GateTree::ROOT);
        if let Err(e) = self.open_image_wall(si, GateTree::ROOT) {
            self.fail(e);
        }
    }

    /// Link sample `si`'s images, optionally measure them (`Img-` channels), and open its Image Wall beside its plot.
    pub fn link_and_open_wall(&mut self, si: usize, dir: &str, features: bool) {
        use sf_core::json::Json;
        match self.im_link(&Json::obj().with("sample", Json::num(si as f64)).with("path", Json::Str(dir.to_string()))) {
            Ok(t) => self.status = t.lines().next().unwrap_or("").to_string(),
            Err(e) => {
                self.fail(e);
                return;
            }
        }
        if features {
            if let Err(e) = self.im_features(&Json::obj().with("samples", Json::Arr(vec![Json::num(si as f64)])).with("texture", Json::Bool(true))) {
                self.fail(e);
            }
        }
        if !self.session.windows.iter().any(|w| w.sample == si && w.node == GateTree::ROOT) {
            let _ = self.open_tab(si, GateTree::ROOT);
        }
        if let Err(e) = self.open_image_wall(si, GateTree::ROOT) {
            self.fail(e);
        }
    }

    /// The wall settings of a sample (shared with the agent's image_wall); a first wall shows 6 x 6 images.
    fn wall_spec(&mut self, sample: usize) -> Option<WallSpec> {
        let name = self.session.sample(sample).name.clone();
        let n = self.session.images.link(&name)?.channel_names.len();
        let spec = self.session.images.walls.entry(name).or_insert_with(|| WallSpec { rows: 6, cols: 6, ..WallSpec::new(n) });
        if spec.disp.len() != n {
            *spec = WallSpec { rows: 6, cols: 6, ..WallSpec::new(n) };
        }
        Some(spec.clone())
    }

    fn put_wall_spec(&mut self, sample: usize, spec: WallSpec) {
        let name = self.session.sample(sample).name.clone();
        self.session.images.walls.insert(name, spec);
    }

    /// The population's rows in the wall's order (the engine's `wall_rows`), kept until the data or the order
    /// change, and how many of them have an image.
    fn wall_rows_cached(&mut self, id: u64, sample: usize, node: NodeId, spec: &WallSpec) -> Result<(Arc<Vec<usize>>, usize, u64), String> {
        let s = self.session.sample(sample);
        let n_img = self.session.images.link(&s.name).map(|l| l.n_images());
        let key = hash_of((self.session.version(sample), node, format!("{:?}{}", spec.sort, spec.only_with_images), s.channels.len(), n_img));
        if let Some((k, rows, with)) = self.img.rows.get(&id) {
            if *k == key {
                return Ok((rows.clone(), *with, key));
            }
        }
        let rows = self.wall_rows(sample, node, spec)?;
        let s = self.session.sample(sample);
        let with = self.session.images.link(&s.name).map_or(0, |l| rows.iter().filter(|&&r| l.has_image(s, r)).count());
        let rows = Arc::new(rows);
        self.img.rows.insert(id, (key, rows.clone(), with));
        Ok((rows, with, key))
    }

    /// The pictures of one page at their native size, made again only when the page or the display changes.
    fn build_page(&mut self, ctx: &egui::Context, id: u64, sample: usize, rows: &[usize], spec: &WallSpec, key: u64) {
        if self.img.pages.get(&id).is_some_and(|p| p.key == key) {
            return;
        }
        let start = spec.page * spec.per_page();
        let imgs: Vec<(usize, Option<Arc<EventImage>>)> = rows.iter().skip(start).take(spec.per_page()).map(|&r| (r, self.session.event_image(sample, r).ok())).collect();
        // the display range of each channel over the page's images, as the exported page has it
        let ranges = auto_ranges(&imgs.iter().filter_map(|c| c.1.as_deref()).collect::<Vec<_>>(), spec.disp.len());
        let shown: Vec<usize> = (0..spec.disp.len()).filter(|&c| spec.disp[c].show).collect();
        let any_smooth = shown.iter().any(|&c| spec.disp[c].smooth);
        let cells = imgs
            .iter()
            .map(|(row, img)| match img {
                None => Cell { row: *row, frame: Frame::NoImage, tex: vec![], native: 1 },
                Some(img) => {
                    let squares: Vec<(Option<usize>, bool)> = if spec.mode == WallMode::Channels { shown.iter().map(|&c| (Some(c), spec.disp[c].smooth)).collect() } else { vec![(None, any_smooth)] };
                    let mut native = 1;
                    let tex = squares
                        .iter()
                        .map(|&(only, smooth)| {
                            let (n, rgba) = native_picture(img, &spec.disp, &ranges, only);
                            native = n;
                            texture(ctx, format!("wall{id}-{row}-{only:?}"), n, &rgba, smooth)
                        })
                        .collect();
                    Cell { row: *row, frame: if no_object(img) { Frame::NoObject } else { Frame::Image }, tex, native }
                }
            })
            .collect();
        self.img.pages.insert(id, Page { key, cells });
    }

    /// The words of the tile header for a wall: "Image Wall · Ch1 Ch2 Ch3 overlay".
    pub(super) fn wall_subtitle(&self, id: u64) -> Option<String> {
        if !self.is_image_wall(id) {
            return None;
        }
        let w = self.session.window(id)?;
        let name = &self.session.sample(w.sample).name;
        let link = self.session.images.link(name)?;
        let spec = self.session.images.walls.get(name);
        let shown: Vec<&str> = link.channel_names.iter().enumerate().filter(|(k, _)| spec.map_or(true, |s| s.disp.get(*k).map_or(true, |d| d.show))).map(|(_, n)| n.as_str()).collect();
        let mode = if spec.is_some_and(|s| s.mode == WallMode::Channels) { "side by side" } else { "overlay" };
        Some(format!("Image Wall · {} {mode}", shown.join(" ")))
    }

    /// The wall drawn in a graph tile instead of the plot.
    pub(super) fn image_wall_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: u64) {
        self.ws.graphs.entry(id).or_default();
        let Some(w) = self.session.window(id).cloned() else { return };
        let Some(mut spec) = self.wall_spec(w.sample) else {
            ui.centered_and_justified(|ui| ui.label(RichText::new("No image data: no images are linked to this sample.").color(theme::muted())));
            return;
        };
        let (rows, with, rows_key) = match self.wall_rows_cached(id, w.sample, w.node, &spec) {
            Ok(r) => r,
            Err(e) => {
                ui.label(RichText::new(e).color(theme::muted()));
                return;
            }
        };
        let pages = rows.len().div_ceil(spec.per_page()).max(1);
        let mut page = spec.page.min(pages - 1);
        let area = ui.available_rect_before_wrap();
        let ppp = ctx.pixels_per_point();
        // ---- the page bar
        let bar = Rect::from_min_size(area.min, Vec2::new(area.width(), 30.0));
        let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(Vec2::new(6.0, 0.0))).layout(Layout::left_to_right(Align::Center)).id_salt(("wall_bar", id)));
        bui.spacing_mut().item_spacing.x = 6.0;
        if bui.add_enabled_ui(page > 0, |ui| icons::button(ui, icons::Icon::ChevronLeft, 22.0, false, "Previous page")).inner.clicked() {
            page -= 1;
        }
        let page_txt = format!("Page {} of {pages}", page + 1);
        bui.label(RichText::new(&page_txt).size(12.0));
        if bui.add_enabled_ui(page + 1 < pages, |ui| icons::button(ui, icons::Icon::ChevronRight, 22.0, false, "Next page")).inner.clicked() {
            page += 1;
        }
        let s = self.session.sample(w.sample);
        let synth = synthetic(s).is_some();
        let counts = format!("{} events · {} with an image · display only{}", super::shell::thousands(rows.len()), super::shell::thousands(with), if synth { " · synthetic data" } else { "" });
        bui.add_space(4.0);
        bui.add(egui::Label::new(RichText::new(&counts).size(11.5).color(theme::faint())).truncate());
        ui.painter().hline(area.x_range(), bar.bottom(), Stroke::new(1.0_f32, theme::line()));
        if page != spec.page {
            spec.page = page;
            self.put_wall_spec(w.sample, spec.clone());
        }
        // ---- the squares
        let body = Rect::from_min_max(Pos2::new(area.left() + 2.0, bar.bottom() + 3.0), Pos2::new(area.right() - 2.0, area.bottom() - 2.0));
        let mut drawn = Drawn { bar: format!("{page_txt}  {counts}"), ..Default::default() };
        if body.width() < 40.0 || body.height() < 30.0 {
            self.img.drawn.insert(id, drawn);
            return;
        }
        let key = hash_of((rows_key, spec.page, spec.per_page(), spec.mode == WallMode::Channels, format!("{:?}", spec.disp)));
        self.build_page(ctx, id, w.sample, &rows, &spec, key);
        let Some(page_data) = self.img.pages.get(&id) else { return };
        let native = page_data.cells.iter().map(|c| c.native).max().unwrap_or(1).max(self.session.images.link(&self.session.sample(w.sample).name).map_or(1, |l| l.size.0.max(l.size.1)));
        let per = if spec.mode == WallMode::Channels { spec.disp.iter().filter(|d| d.show).count().max(1) } else { 1 };
        let cols = spec.cols.max(1);
        let rows_n = spec.rows.max(1);
        // in whole physical pixels: a 2-pixel gap at 1x, the squares a whole multiple of the image's own size
        let gap_px = (2.0 * ppp).round().max(1.0);
        let (bw, bh) = (body.width() * ppp, body.height() * ppp);
        let fit_w = ((bw - gap_px * (cols as f32 + 1.0)) / cols as f32 - gap_px * (per as f32 - 1.0)) / per as f32;
        let fit_h = (bh - gap_px * (rows_n as f32 + 1.0)) / rows_n as f32;
        let side_px = crisp_side(fit_w.min(fit_h).max(8.0), native);
        drawn.side_px = side_px;
        let cell_px = per as f32 * side_px + (per as f32 - 1.0) * gap_px;
        let grid_w = cols as f32 * cell_px + (cols as f32 + 1.0) * gap_px;
        let x0 = snap(body.left() + ((bw - grid_w) / 2.0).max(0.0) / ppp, ppp);
        let y0 = snap(body.top(), ppp);
        let (side, gap, cell_w) = (side_px / ppp, gap_px / ppp, cell_px / ppp);
        let painter = ui.painter().with_clip_rect(body.intersect(ui.clip_rect()));
        let picked = self.img.picked;
        let mut rects = Vec::new();
        for (k, c) in page_data.cells.iter().enumerate() {
            let (cx, cy) = (x0 + gap + (k % cols) as f32 * (cell_w + gap), y0 + gap + (k / cols) as f32 * (side + gap));
            let cell = Rect::from_min_size(Pos2::new(cx, cy), Vec2::new(cell_w, side));
            for j in 0..per {
                let sq = Rect::from_min_size(Pos2::new(cx + j as f32 * (side + gap), cy), Vec2::splat(side));
                painter.rect_filled(sq, 0.0, Color32::BLACK);
                if let Some(t) = c.tex.get(j) {
                    painter.image(t.id(), sq, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                }
                painter.rect_stroke(sq, 0.0, Stroke::new(1.0 / ppp, Color32::from_gray(26)));
            }
            match c.frame {
                Frame::NoImage => {
                    let g = painter.layout("No image data".to_string(), FontId::proportional(10.5), Color32::from_gray(154), (cell_w - 8.0).max(20.0));
                    painter.galley(cell.center() - g.size() / 2.0, g, Color32::from_gray(154));
                }
                Frame::NoObject => {
                    let g = painter.layout_no_wrap("No object".to_string(), FontId::proportional(10.5), Color32::WHITE);
                    let at = Pos2::new(cell.center().x - g.size().x / 2.0, cell.bottom() - g.size().y - 4.0);
                    painter.rect_filled(Rect::from_min_size(at, g.size()).expand2(Vec2::new(4.0, 1.0)), 2.0, Color32::from_black_alpha(180));
                    painter.galley(at, g, Color32::WHITE);
                }
                Frame::Image => {}
            }
            // the event number in the corner
            let g = painter.layout_no_wrap(c.row.to_string(), FontId::monospace(10.0), Color32::WHITE);
            let at = cell.min + Vec2::new(3.0, 3.0);
            painter.rect_filled(Rect::from_min_size(at, g.size()).expand2(Vec2::new(2.0, 0.5)), 2.0, Color32::from_black_alpha(158));
            painter.galley(at, g, Color32::WHITE);
            if picked == Some((w.sample, c.row)) {
                painter.rect_stroke(cell.shrink(1.0), 0.0, Stroke::new(2.0_f32, theme::accent()));
            }
            rects.push((c.row, cell, c.frame));
        }
        let resp = ui.interact(body, egui::Id::new(("wall_grid", id)), Sense::click());
        let at = |p: Pos2| rects.iter().find(|(_, r, _)| r.contains(p)).copied();
        if resp.clicked() {
            if let Some((row, _, _)) = resp.interact_pointer_pos().and_then(at) {
                self.pick_event(w.sample, row);
            }
        }
        if let Some((row, _, frame)) = resp.hover_pos().and_then(at) {
            let what = match frame {
                Frame::NoImage => ": no image data",
                Frame::NoObject => ": no object (no contrast above the noise)",
                Frame::Image => "",
            };
            resp.on_hover_text(format!("Event {row}{what}. Click to show it large in the Inspector and ring it on this sample's plots."));
        }
        drawn.cells = rects;
        self.img.drawn.insert(id, drawn);
    }

    /// Pick an event: shown large in the Inspector and ringed on every plot of its sample.
    pub fn pick_event(&mut self, sample: usize, row: usize) {
        self.img.picked = Some((sample, row));
        self.img.seek = Some((sample, row));
        self.status = format!("Event {row} of {}: shown in the Inspector and ringed in orange on this sample's plots.", self.session.sample(sample).name);
    }

    /// Save the page shown as a PNG with the event numbers burnt in (the engine's picture, as image_wall saves it).
    pub(crate) fn export_wall_page(&mut self, id: u64, path: &std::path::Path) -> Result<(), String> {
        let w = self.session.window(id).cloned().ok_or("that graph is closed")?;
        let spec = self.wall_spec(w.sample).ok_or("No image data: no images are linked to this sample")?;
        let rows = self.wall_rows(w.sample, w.node, &spec)?;
        let (pw, ph, rgba, _) = self.wall_picture(w.sample, &rows, &spec);
        std::fs::write(path, imaging::png_bytes(pw, ph, &rgba)?).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The Inspector of an Image Wall.
    pub(super) fn wall_inspector(&mut self, ui: &mut egui::Ui, id: u64, w: &GraphWindow) {
        let sname = self.session.sample(w.sample).name.clone();
        let Some(mut spec) = self.wall_spec(w.sample) else {
            theme::caption(ui, "No image data: no images are linked to this sample.");
            return;
        };
        let Some((names, layout, size, key)) = self.session.images.link(&sname).map(|l| (l.channel_names.clone(), l.layout, l.size, l.key.label())) else { return };
        let before = spec.clone();
        theme::section(ui, "Image Wall");
        let (total, with) = self.img.rows.get(&id).map_or((0, 0), |r| (r.1.len(), r.2));
        let lay = match layout {
            imaging::Layout::S8Folders => "folders laid out as BD S8 extracts",
            imaging::Layout::PerEventFiles => "one file per event",
            imaging::Layout::AmnisCif => "an Amnis CIF file",
        };
        theme::caption(ui, format!("{} of {} events have an image · {lay} · {} × {} px · matched by {key}", super::shell::thousands(with), super::shell::thousands(total), size.0, size.1));
        if let Some(c) = synthetic(self.session.sample(w.sample)) {
            ui.label(RichText::new(format!("Synthetic data ({c}): not real imaging data.")).size(11.0).color(theme::warn()));
        }
        ui.add_space(4.0);
        let chans = self.session.sample(w.sample).channels.clone();
        let labels: Vec<String> = chans.iter().map(|c| self.session.channel_label(c)).collect();
        let field = (ui.available_width() - 90.0).clamp(120.0, 200.0);
        egui::Grid::new(("wall_grid_opts", id)).num_columns(2).spacing([10.0, 6.0]).min_col_width(70.0).show(ui, |ui| {
            ui.label(RichText::new("Columns").color(theme::muted()));
            theme::combo(("wall_cols", id)).width(field).selected_text(spec.cols.to_string()).show_ui(ui, |ui| {
                for c in 2..=10 {
                    ui.selectable_value(&mut spec.cols, c, c.to_string());
                }
            });
            ui.end_row();
            ui.label(RichText::new("Rows").color(theme::muted()));
            ui.add(egui::DragValue::new(&mut spec.rows).range(1..=20)).on_hover_text("Rows of images per page");
            ui.end_row();
            ui.label(RichText::new("Show").color(theme::muted()));
            theme::combo(("wall_mode", id)).width(field).selected_text(if spec.mode == WallMode::Composite { "Overlay" } else { "Channels side by side" }).show_ui(ui, |ui| {
                ui.selectable_value(&mut spec.mode, WallMode::Composite, "Overlay");
                ui.selectable_value(&mut spec.mode, WallMode::Channels, "Channels side by side");
            });
            ui.end_row();
            ui.label(RichText::new("Order").color(theme::muted()));
            let order = |s: &WallSort| match s {
                WallSort::File => "File order".to_string(),
                WallSort::Random { seed } => format!("Seeded random (seed {seed})"),
                WallSort::Param { channel, descending } => format!("{}, {}", chans.iter().position(|c| c == channel).map_or(channel.clone(), |k| labels[k].clone()), if *descending { "high to low" } else { "low to high" }),
            };
            theme::combo(("wall_order", id)).width(field).selected_text(order(&spec.sort)).show_ui(ui, |ui| {
                let q = theme::param_search(ui, ("wall_order_q", id), chans.len(), true);
                let file = WallSort::File;
                if ui.selectable_label(spec.sort == file, order(&file)).clicked() {
                    spec.sort = file;
                }
                let seed = if let WallSort::Random { seed } = spec.sort { seed } else { 1 };
                let random = WallSort::Random { seed };
                if ui.selectable_label(spec.sort == random, order(&random)).clicked() {
                    spec.sort = random;
                }
                for (c, l) in chans.iter().zip(&labels) {
                    if !theme::param_matches(&q, &[c.as_str(), l.as_str()]) {
                        continue;
                    }
                    for descending in [true, false] {
                        let s = WallSort::Param { channel: c.clone(), descending };
                        if ui.selectable_label(spec.sort == s, order(&s)).clicked() {
                            spec.sort = s;
                        }
                    }
                }
            });
            ui.end_row();
            if let WallSort::Random { seed } = &mut spec.sort {
                ui.label(RichText::new("Seed").color(theme::muted()));
                ui.add(egui::DragValue::new(seed)).on_hover_text("The same seed gives the same order every time");
                ui.end_row();
            }
        });
        ui.checkbox(&mut spec.only_with_images, "Only events with an image");
        ui.add_space(4.0);
        theme::section(ui, "Channels");
        let slider_w = ((ui.available_width() - 56.0 - 22.0 - 24.0) / 2.0).max(50.0);
        egui::Grid::new(("wall_chans", id)).num_columns(4).spacing([6.0, 2.0]).show(ui, |ui| {
            for (k, d) in spec.disp.iter_mut().enumerate() {
                let cname = names.get(k).cloned().unwrap_or_else(|| format!("Ch{}", k + 1));
                ui.add_sized([56.0, 18.0], egui::Checkbox::new(&mut d.show, RichText::new(cname).size(11.5)));
                // the colour swatch, with a border so a pale or dark colour still reads as a swatch
                let r = ui.color_edit_button_srgb(&mut d.colour).on_hover_text("Display only. In the overlay a coloured channel starts at each picture's own background; grey shows the whole range (brightfield).");
                ui.painter().rect_stroke(r.rect, 2.0, Stroke::new(1.0_f32, theme::line()));
                ui.painter().rect_stroke(r.rect.shrink(1.0), 1.0, Stroke::new(1.0_f32, Color32::from_black_alpha(90)));
                for (label, v, range) in [("Exposure", &mut d.exposure, 0.1..=10.0), ("Gamma", &mut d.gamma, 0.2..=5.0)] {
                    ui.vertical(|ui| {
                        ui.spacing_mut().slider_width = slider_w;
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(RichText::new(label).size(11.0).color(theme::muted()));
                        ui.add(egui::Slider::new(v, range).logarithmic(true).show_value(false)).on_hover_text(format!("{label} (display only)"));
                    });
                }
                ui.end_row();
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Smooth").size(11.5).color(theme::muted()));
            for (k, d) in spec.disp.iter_mut().enumerate() {
                let cname = names.get(k).cloned().unwrap_or_else(|| format!("Ch{}", k + 1));
                ui.checkbox(&mut d.smooth, RichText::new(cname).size(11.5)).on_hover_text("Smooth: blend the pixels of an enlarged image (linear filtering). Off: every camera pixel stays a sharp square.");
            }
        });
        theme::caption(ui, "Display only: the data never change.");
        if spec != before {
            if spec.sort != before.sort || spec.only_with_images != before.only_with_images || spec.rows != before.rows || spec.cols != before.cols {
                spec.page = 0;
            }
            self.put_wall_spec(w.sample, spec.clone());
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Export page as PNG…").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("PNG image", &["png"]).set_file_name("image-wall.png").save_file() {
                    self.status = match self.export_wall_page(id, &p) {
                        Ok(()) => format!("Image Wall page saved to {} (display settings and event numbers in the picture; the data are unchanged).", p.display()),
                        Err(e) => format!("The Image Wall page could not be saved: {e}"),
                    };
                }
            }
            if ui.button("Back to plot").on_hover_text("Show this graph as its plot again").clicked() {
                let _ = self.set_image_wall(id, false);
            }
        });
        ui.add_space(6.0);
        theme::section(ui, "Measure and sort");
        let path = self.session.tree(w.sample).path(w.node).unwrap_or_default();
        for k in [super::sheet::Work::ImageFeatures, super::sheet::Work::TrainImages, super::sheet::Work::ClassifyImages] {
            self.sheet_button(ui, k, w.sample, &path);
        }
        // ---- the picked event
        if let Some((si, row)) = self.img.picked.filter(|p| p.0 == w.sample) {
            ui.add_space(6.0);
            theme::section(ui, &format!("Event {row}"));
            // the set controls sit with the event's title, above its (tall) picture, so they are always in view
            egui::Grid::new(("wall_set", id)).num_columns(2).spacing([10.0, 6.0]).min_col_width(70.0).show(ui, |ui| {
                ui.label(RichText::new("Image set").color(theme::muted()));
                ui.add(egui::TextEdit::singleline(&mut self.img.set_name).hint_text("Favourites").desired_width(field));
                ui.end_row();
            });
            self.sheet_button(ui, super::sheet::Work::SimilarCells, si, &path);
            if ui.button(format!("Add event {row} to the set")).clicked() {
                let set = if self.img.set_name.trim().is_empty() { "Favourites".to_string() } else { self.img.set_name.trim().to_string() };
                let e = self.session.images.sets.entry(set.clone()).or_default();
                if !e.contains(&(sname.clone(), row)) {
                    e.push((sname.clone(), row));
                }
                self.status = format!("Event {row} added to the image set \"{set}\" ({} events). Sets are saved with the workspace.", e.len());
            }
            ui.add_space(4.0);
            self.picked_event(ui, si, row, &spec, &names);
        } else {
            ui.add_space(6.0);
            theme::caption(ui, "Click an image to show it large here and ring its event on the plots.");
        }
        ui.add_space(6.0);
        theme::caption(ui, "Event inspector: rest the pointer on a plot to see the nearest event and its image.");
    }

    /// The picked event in the Inspector: one picture large (a whole multiple of its own size), the overlay and each
    /// channel alone in a strip below (a click puts it large), its image features and its classifier class.
    fn picked_event(&mut self, ui: &mut egui::Ui, si: usize, row: usize, spec: &WallSpec, names: &[String]) {
        let ppp = ui.ctx().pixels_per_point();
        let img = match self.session.event_image(si, row) {
            Ok(img) => img,
            Err(_) => {
                theme::caption(ui, format!("Event {row}: No image data (no image file for its image number)."));
                return;
            }
        };
        let key = hash_of((si, row, format!("{:?}", spec.disp)));
        if self.img.picked_tex.as_ref().map_or(true, |t| t.0 != key) {
            let ranges = auto_ranges(&[&img], img.planes.len());
            let any_smooth = spec.disp.iter().any(|d| d.show && d.smooth);
            let mut tex = Vec::new();
            let mut native = 1;
            for only in std::iter::once(None).chain((0..img.planes.len()).map(Some)) {
                let (n, rgba) = native_picture(&img, &spec.disp, &ranges, only);
                native = n;
                let smooth = only.map_or(any_smooth, |c| spec.disp.get(c).is_some_and(|d| d.smooth));
                tex.push(texture(ui.ctx(), format!("picked-{only:?}"), n, &rgba, smooth));
            }
            let frame = if no_object(&img) { Frame::NoObject } else { Frame::Image };
            self.img.picked_tex = Some((key, tex, native, frame));
        }
        let Some((_, tex, native, frame)) = self.img.picked_tex.clone() else { return };
        let captions: Vec<String> = std::iter::once("Overlay".to_string()).chain((0..tex.len() - 1).map(|k| names.get(k).cloned().unwrap_or_else(|| format!("Ch{}", k + 1)))).collect();
        let big = self.img.big.min(tex.len() - 1);
        // large: a whole multiple of the image's own size
        let avail = ui.available_width();
        let side = crisp_side((avail * ppp).min(native as f32 * 4.0), native) / ppp;
        let (r, _) = ui.allocate_exact_size(Vec2::new(avail, side), Sense::hover());
        super::picture::here(ui, "wall row", "Image Wall", r);
        let sq = Rect::from_min_size(Pos2::new(snap(r.left(), ppp), snap(r.top(), ppp)), Vec2::splat(side));
        ui.painter().rect_filled(sq, 0.0, Color32::BLACK);
        ui.painter().image(tex[big].id(), sq, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        let g = ui.painter().layout_no_wrap(captions[big].clone(), FontId::proportional(10.5), Color32::WHITE);
        let at = sq.left_bottom() + Vec2::new(4.0, -g.size().y - 4.0);
        ui.painter().rect_filled(Rect::from_min_size(at, g.size()).expand2(Vec2::new(3.0, 1.0)), 2.0, Color32::from_black_alpha(160));
        ui.painter().galley(at, g, Color32::WHITE);
        ui.add_space(4.0);
        // the strip: the overlay, then each channel alone
        let n = tex.len() as f32;
        let gap = 4.0;
        let thumb = crisp_side(((avail - gap * (n - 1.0)) / n) * ppp, native) / ppp;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (k, t) in tex.iter().enumerate() {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(thumb, thumb), Sense::click());
                    let sq = Rect::from_min_size(Pos2::new(snap(r.left(), ppp), snap(r.top(), ppp)), Vec2::splat(thumb));
                    ui.painter().rect_filled(sq, 2.0, Color32::BLACK);
                    ui.painter().image(t.id(), sq, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    if k == big {
                        ui.painter().rect_stroke(sq, 2.0, Stroke::new(1.5_f32, theme::accent()));
                    }
                    if resp.on_hover_text(format!("Show {} large", captions[k])).clicked() {
                        self.img.big = k;
                    }
                    ui.add_sized([thumb, 12.0], egui::Label::new(RichText::new(&captions[k]).size(11.0).color(theme::faint())).truncate());
                });
            }
        });
        ui.add_space(4.0);
        if frame == Frame::NoObject {
            theme::caption(ui, "No object: no contrast above the noise, so no mask, area 0 and no other feature. A classifier leaves it unassigned rather than force it into a class.");
        } else {
            self.feature_values(ui, si, row, names);
        }
        // the classifier's call: the population of the class the event is in
        let classes = self.classes_of(si, row);
        if !classes.is_empty() {
            egui::Grid::new(("wall_class", si, row)).num_columns(2).spacing([10.0, 3.0]).min_col_width(140.0).show(ui, |ui| {
                for (model, class) in classes {
                    ui.add(egui::Label::new(RichText::new(format!("Classifier \"{model}\"")).size(11.5).color(theme::muted())).extend());
                    match class {
                        Some(c) if c != "unassigned" => ui.label(RichText::new(c).size(11.5)),
                        Some(_) => ui.label(RichText::new("unassigned").size(11.5).color(theme::faint())),
                        None => ui.label(RichText::new("not classified").size(11.5).color(theme::faint())),
                    };
                    ui.end_row();
                }
            });
        }
    }

    /// The picked event's image features (`Img-` channels): a short list like the one in the plan, then all of them.
    fn feature_values(&mut self, ui: &mut egui::Ui, si: usize, row: usize, names: &[String]) {
        let s = self.session.sample(si);
        let d = s.channels.len();
        let all: Vec<(String, f32)> = s.channels.iter().enumerate().filter(|(_, c)| c.starts_with(imaging::IMG_PREFIX)).map(|(k, c)| (c.clone(), s.events.get(row * d + k).copied().unwrap_or(f32::NAN))).collect();
        if all.is_empty() {
            theme::caption(ui, "No image features yet. Measure the images, under Measure and sort, adds them as channels.");
            return;
        }
        let (c0, c1) = (names.first().cloned().unwrap_or_default(), names.get(1).or(names.first()).cloned().unwrap_or_default());
        let c2 = names.get(2).cloned().unwrap_or_else(|| c1.clone());
        let p = imaging::IMG_PREFIX;
        let short = [format!("{p}{c0}-Area"), format!("{p}{c0}-Eccentricity"), format!("{p}{c1}-Intensity"), format!("{p}dCOM-{c1}-{c2}"), format!("{p}{c1}-Contrast"), format!("{p}{c0}-Zernike22")];
        let row_of = |ui: &mut egui::Ui, k: &str, v: f32| {
            ui.add(egui::Label::new(RichText::new(k).size(11.5).color(theme::muted())).extend());
            ui.label(RichText::new(value(v)).size(11.5));
            ui.end_row();
        };
        egui::Grid::new(("wall_feats", si, row)).num_columns(2).spacing([10.0, 3.0]).min_col_width(140.0).show(ui, |ui| {
            for name in &short {
                if let Some((k, v)) = all.iter().find(|(k, _)| k == name) {
                    row_of(ui, k, *v);
                }
            }
        });
        egui::CollapsingHeader::new(RichText::new(format!("All image features ({})", all.len())).size(11.5)).id_salt(("wall_all_feats", si)).show(ui, |ui| {
            egui::Grid::new(("wall_feats_all", si, row)).num_columns(2).spacing([10.0, 2.0]).min_col_width(140.0).show(ui, |ui| {
                for (k, v) in &all {
                    row_of(ui, k, *v);
                }
            });
        });
    }

    /// The class each trained image classifier gave the event: `(model, Some(class))` from the "<model>: <class>"
    /// populations, `None` when the model's populations exist but the event is in none of them.
    fn classes_of(&mut self, si: usize, row: usize) -> Vec<(String, Option<String>)> {
        let models: Vec<String> = self.session.images.models.keys().cloned().collect();
        if models.is_empty() {
            return vec![];
        }
        let tree = self.session.tree(si);
        let nodes: Vec<(NodeId, String)> = tree.self_and_descendants(GateTree::ROOT).unwrap_or_default().into_iter().filter_map(|n| tree.name(n).ok().map(|s| (n, s.to_string()))).collect();
        let Ok(ev) = self.session.evaluation(si) else { return vec![] };
        let mut out = Vec::new();
        for m in models {
            let pre = format!("{m}: ");
            let mine: Vec<&(NodeId, String)> = nodes.iter().filter(|(_, n)| n.starts_with(&pre)).collect();
            if mine.is_empty() {
                continue;
            }
            let class = mine.iter().find(|(n, _)| ev.masks.get(*n).and_then(|m| m.as_ref()).is_some_and(|m| row < m.len() && m.get(row))).map(|(_, name)| name[pre.len()..].to_string());
            out.push((m, class));
        }
        out
    }

    /// On a plot: the seeker (the picked event ringed in orange; a line on a histogram), and the event inspector
    /// (the nearest event's image under the pointer). Nothing at all on a plot whose sample has no picked event and
    /// no images.
    pub(super) fn image_overlays(&mut self, ctx: &egui::Context, painter: &egui::Painter, map: &Mapper, w: &GraphWindow, id: u64, hover: Option<Pos2>) {
        let hist = w.kind == PlotKind::Histogram;
        let painter = painter.with_clip_rect(map.rect.expand(10.0).intersect(painter.clip_rect()));
        if let Some((si, row)) = self.img.seek.filter(|s| s.0 == w.sample) {
            let s = self.session.sample(si);
            if let (Some(xi), Some(yi), true) = (s.channel_index(&w.x_chan), s.channel_index(&w.y_chan), row < s.n_events) {
                let d = s.channels.len();
                let (x, y) = (s.events[row * d + xi] as f64, s.events[row * d + yi] as f64);
                if let (Ok(tx), Ok(ty)) = (w.x_scale.build(), w.y_scale.build()) {
                    let (dx, dy) = (tx.forward(x), ty.forward(y));
                    if hist && dx.is_finite() {
                        let sx = map.to_screen((dx, map.range.y0)).x;
                        if (map.rect.left()..=map.rect.right()).contains(&sx) {
                            painter.line_segment([Pos2::new(sx, map.rect.top()), Pos2::new(sx, map.rect.bottom())], Stroke::new(2.0_f32, SEEK));
                        }
                    } else if !hist && dx.is_finite() && dy.is_finite() {
                        let p = map.to_screen((dx, dy));
                        if map.rect.expand(2.0).contains(p) {
                            painter.circle_stroke(p, 8.5, Stroke::new(1.0_f32, Color32::WHITE));
                            painter.circle_stroke(p, 7.0, Stroke::new(2.0_f32, SEEK));
                        }
                    }
                }
            }
        }
        // the event inspector: pointer tool, not drawing, a scatter plot of a sample with images
        if hist || w.tool != crate::drawing::Tool::Pointer || w.drawing.is_active() {
            return;
        }
        let Some(pos) = hover else { return };
        let name = self.session.sample(w.sample).name.clone();
        if self.session.images.link(&name).is_none() {
            return;
        }
        let key = hash_of((id, self.session.version(w.sample), w.node, &w.x_chan, &w.y_chan, format!("{:?}{:?}", w.x_scale, w.y_scale)));
        if self.img.hover_pts.as_ref().map_or(true, |h| h.0 != key) {
            let pts = self.session.population_points(w.sample, w.node, &w.x_chan, &w.y_chan, &w.x_scale, &w.y_scale).unwrap_or_default();
            let rows = self.session.population_rows(w.sample, w.node).unwrap_or_default();
            self.img.hover_pts = Some((key, pts, rows));
        }
        let Some((_, pts, rows)) = self.img.hover_pts.as_ref() else { return };
        let mut best: Option<(f32, usize)> = None;
        for (k, &p) in pts.iter().enumerate() {
            if !p.0.is_finite() || !p.1.is_finite() {
                continue;
            }
            let d = map.to_screen(p).distance(pos);
            if d < 12.0 && best.map_or(true, |b| d < b.0) {
                best = Some((d, k));
            }
        }
        let Some((_, k)) = best else { return };
        let (row, at) = (rows[k], map.to_screen(pts[k]));
        let Ok(img) = self.session.event_image(w.sample, row) else { return };
        let disp = self.session.images.walls.get(&name).filter(|s| s.disp.len() == img.planes.len()).map_or_else(|| ChannelDisplay::defaults(img.planes.len()), |s| s.disp.clone());
        let tkey = hash_of((w.sample, row, format!("{disp:?}")));
        if self.img.hover_tex.as_ref().map_or(true, |h| h.0 != tkey) {
            let ranges = auto_ranges(&[&img], img.planes.len());
            let n = img.planes[0].w.max(img.planes[0].h);
            let flat: Vec<ChannelDisplay> = disp.iter().map(|d| ChannelDisplay { smooth: false, ..d.clone() }).collect();
            // the engine's strip at the image's own size: overlay, then each channel alone
            let (bw, bh, rgba) = imaging::event_strip(&img, &flat, &ranges, n);
            self.img.hover_tex = Some((tkey, super::picture::texture(ctx, "wall_hover", egui::ColorImage::from_rgba_unmultiplied([bw, bh], &rgba), options(false))));
        }
        let Some((_, tex)) = &self.img.hover_tex else { return };
        let ppp = ctx.pixels_per_point();
        let sz = tex.size_vec2() / ppp;
        painter.circle_stroke(at, 6.0, Stroke::new(2.0_f32, SEEK));
        let mut r = Rect::from_min_size(at + Vec2::new(14.0, 14.0), sz);
        if r.right() > map.rect.right() {
            r = r.translate(Vec2::new(-(sz.x + 28.0), 0.0));
        }
        if r.bottom() > map.rect.bottom() {
            r = r.translate(Vec2::new(0.0, -(sz.y + 28.0)));
        }
        let r = Rect::from_min_size(Pos2::new(snap(r.left(), ppp), snap(r.top(), ppp)), sz);
        let top = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new(("wall_hover", id))));
        top.rect_filled(r.expand2(Vec2::new(4.0, 4.0)).with_max_y(r.bottom() + 18.0), 4.0, Color32::from_rgb(30, 32, 36));
        top.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        top.text(r.left_bottom() + Vec2::new(0.0, 2.0), Align2::LEFT_TOP, format!("Event {row}"), FontId::monospace(10.5), Color32::WHITE);
    }

    /// For screenshots and checks (`--images=<folder>`): link the first sample's images, optionally measure them,
    /// open its Image Wall beside its plot and pick the first event shown.
    pub fn demo_images(&mut self, dir: &str, features: bool) {
        if self.session.samples().is_empty() {
            self.status = "--images needs an FCS file to link the images to".into();
            return;
        }
        // a command-line argument: not an agent call, so the agent folder rules do not apply
        let dir = std::fs::canonicalize(dir).map(|p| p.display().to_string().trim_start_matches(r"\\?\").to_string()).unwrap_or_else(|_| dir.to_string());
        self.link_and_open_wall(0, &dir, features);
        if let Some(spec) = self.wall_spec(0) {
            if let Ok(rows) = self.wall_rows(0, GateTree::ROOT, &spec) {
                if let Some(&first) = rows.first() {
                    self.pick_event(0, first);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imaging::fixture;
    use crate::sample::LoadedSample;
    use sf_core::json::Json;

    fn screen() -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0))
    }

    fn frame(app: &mut App, ctx: &egui::Context, t: f64, events: Vec<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput { screen_rect: Some(screen()), time: Some(t), events, ..Default::default() };
        ctx.run(input, |c| app.show(c))
    }

    fn texts(o: &egui::FullOutput) -> Vec<String> {
        o.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect()
    }

    /// 40 events with images in two S8 folders; event 7 has no image file, event 3's frame is noise only.
    fn app_with_images(tag: &str) -> (App, std::path::PathBuf) {
        let d = std::env::temp_dir().join(format!("sf-imgwall-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let fcs = fixture::make(&d, 40, 25, &[7]);
        let mut r = sf_core::rng::Rng::new(9);
        let mut noise = || -> Vec<u16> { (0..48 * 48).map(|_| (100.0 + 12.0 * (r.next_f64() - 0.5)).round() as u16).collect() };
        let planes = vec![noise(), noise(), noise()];
        fixture::write_tiff(&d.join("images").join("00000000").join(format!("{:08}.tiff", 3 + 1)), &planes, 48, 48);
        let mut app = App::new();
        app.session.add_sample(LoadedSample::from_fcs(&fcs).unwrap());
        let r = app.run_tool("link_images", &Json::obj().with("path", Json::Str(d.join("images").display().to_string())));
        assert!(!r.is_error, "{}", r.text);
        (app, d)
    }

    #[test]
    fn whole_multiples_of_the_image_keep_every_pixel_square() {
        assert_eq!(crisp_side(250.0, 80), 240.0);
        assert_eq!(crisp_side(80.0, 80), 80.0);
        assert_eq!(crisp_side(159.9, 80), 80.0);
        // smaller than the image itself: scaled down to the room there is
        assert_eq!(crisp_side(60.7, 80), 60.0);
        assert_eq!(snap(10.3, 2.0), 10.5);
    }

    #[test]
    fn the_wall_draws_its_page_bar_and_says_which_events_have_no_image_or_no_object() {
        let (mut app, d) = app_with_images("bar");
        let id = app.open_tab(0, GateTree::ROOT).unwrap();
        assert!(app.img.walls.is_empty());
        app.set_image_wall(id, true).unwrap();
        let ctx = egui::Context::default();
        let mut o = frame(&mut app, &ctx, 1.0, vec![]);
        for k in 0..3 {
            o = frame(&mut app, &ctx, 1.1 + k as f64 * 0.1, vec![]);
        }
        let t = texts(&o);
        let has = |s: &str| t.iter().any(|x| x.contains(s));
        assert!(has("Page 1 of 2"), "{t:?}");
        assert!(has("40 events · 39 with an image · display only"), "{t:?}");
        assert!(has("No image data") && has("No object"), "{t:?}");
        assert!(has("Image Wall · Ch1 Ch2 Ch3 overlay"), "the tile header names the wall: {t:?}");
        let drawn = app.img.drawn[&id].clone();
        assert!(drawn.bar.starts_with("Page 1 of 2"), "{}", drawn.bar);
        assert_eq!(drawn.cells.len(), 36, "6 x 6 on the first page");
        assert_eq!(drawn.cells.iter().find(|c| c.0 == 7).unwrap().2, Frame::NoImage);
        assert_eq!(drawn.cells.iter().find(|c| c.0 == 3).unwrap().2, Frame::NoObject);
        assert!(drawn.cells.iter().filter(|c| c.0 != 3 && c.0 != 7).all(|c| c.2 == Frame::Image));
        // crisp: each square a whole multiple of the 48-pixel images
        assert!(drawn.side_px >= 48.0 && drawn.side_px % 48.0 == 0.0, "{}", drawn.side_px);
        // the next page holds the rest
        let next = app.session.images.walls.get(&app.session.sample(0).name).cloned().map(|s| WallSpec { page: 1, ..s }).unwrap();
        app.put_wall_spec(0, next);
        let o = frame(&mut app, &ctx, 2.0, vec![]);
        assert!(texts(&o).iter().any(|x| x.contains("Page 2 of 2")));
        assert_eq!(app.img.drawn[&id].cells.len(), 4);
        // the export is the engine's page with the event numbers
        let png = d.join("page.png");
        app.export_wall_page(id, &png).unwrap();
        assert!(std::fs::read(&png).unwrap().starts_with(b"\x89PNG"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn picking_an_event_rings_it_on_the_plots_of_its_sample() {
        let (mut app, d) = app_with_images("seek");
        let plot = app.open_tab(0, GateTree::ROOT).unwrap();
        if let Some(w) = app.session.window_mut(plot) {
            w.x_chan = "FSC-A".into();
            w.y_chan = "ImageID".into();
            w.x_scale = crate::session::default_scale("FSC-A", 262_144.0);
            w.y_scale = crate::session::default_scale("FSC-A", 262_144.0);
        }
        let wall = app.open_image_wall(0, GateTree::ROOT).unwrap();
        app.set_dock(super::super::docks::Side::Right, true);
        assert_ne!(wall, plot, "the wall opens beside the plot");
        assert!(app.is_image_wall(wall) && !app.is_image_wall(plot));
        let ctx = egui::Context::default();
        for k in 0..4 {
            frame(&mut app, &ctx, 1.0 + k as f64 * 0.1, vec![]);
        }
        let seek_circles = |o: &egui::FullOutput| o.shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Circle(c) if c.stroke.color == SEEK)).count();
        let o = frame(&mut app, &ctx, 1.5, vec![]);
        assert_eq!(seek_circles(&o), 0, "nothing is ringed before a pick");
        // click event 5's image
        let cell = app.img.drawn[&wall].cells.iter().find(|c| c.0 == 5).unwrap().1;
        let p = cell.center();
        frame(&mut app, &ctx, 2.0, vec![egui::Event::PointerMoved(p)]);
        frame(&mut app, &ctx, 2.05, vec![egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
        frame(&mut app, &ctx, 2.1, vec![egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        assert_eq!(app.img.picked, Some((0, 5)));
        assert_eq!(app.img.seek, Some((0, 5)));
        let o = frame(&mut app, &ctx, 2.5, vec![egui::Event::PointerGone]);
        let o = if seek_circles(&o) == 0 { frame(&mut app, &ctx, 2.6, vec![]) } else { o };
        assert_eq!(seek_circles(&o), 1, "the plot rings event 5");
        // where the plot puts event 5 (FSC-A 50, ImageID 6)
        let map = Mapper { rect: app.ws.graphs[&plot].plot_rect.unwrap(), range: app.ws.graphs[&plot].range.unwrap() };
        let w = app.session.window(plot).unwrap().clone();
        let (tx, ty) = (w.x_scale.build().unwrap(), w.y_scale.build().unwrap());
        let want = map.to_screen((tx.forward(50.0), ty.forward(6.0)));
        let c = o.shapes.iter().find_map(|s| if let egui::Shape::Circle(c) = &s.shape { (c.stroke.color == SEEK).then_some(c.center) } else { None }).unwrap();
        assert!(c.distance(want) < 0.5, "{c:?} {want:?}");
        // the Inspector shows the picked event
        let t = texts(&o);
        assert!(t.iter().any(|x| x == "EVENT 5") && t.iter().any(|x| x == "Add event 5 to the set"), "{t:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn back_to_plot_shows_the_plot_exactly_as_it_was() {
        let (mut app, d) = app_with_images("back");
        let id = app.open_tab(0, GateTree::ROOT).unwrap();
        let ctx = egui::Context::default();
        for k in 0..3 {
            frame(&mut app, &ctx, 1.0 + k as f64 * 0.1, vec![]);
        }
        let before = (format!("{:?}", app.session.window(id).unwrap()), format!("{:?}", app.ws.graphs[&id].range), app.ws.graphs[&id].plot_rect);
        let shapes_before = frame(&mut app, &ctx, 1.5, vec![]).shapes.len();
        app.set_image_wall(id, true).unwrap();
        for k in 0..3 {
            frame(&mut app, &ctx, 2.0 + k as f64 * 0.1, vec![]);
        }
        assert!(app.img.drawn.contains_key(&id), "the tile is a wall");
        let s = app.session.images.walls.get(&app.session.sample(0).name).cloned().unwrap();
        app.put_wall_spec(0, WallSpec { page: 1, mode: WallMode::Channels, ..s });
        frame(&mut app, &ctx, 2.5, vec![]);
        app.set_image_wall(id, false).unwrap();
        for k in 0..3 {
            frame(&mut app, &ctx, 3.0 + k as f64 * 0.1, vec![]);
        }
        let after = (format!("{:?}", app.session.window(id).unwrap()), format!("{:?}", app.ws.graphs[&id].range), app.ws.graphs[&id].plot_rect);
        assert_eq!(before, after, "the window, its view and its plot area are unchanged");
        assert_eq!(frame(&mut app, &ctx, 3.5, vec![]).shapes.len(), shapes_before, "the same picture");
        assert!(!app.img.drawn.contains_key(&id));
        let _ = std::fs::remove_dir_all(&d);
    }
}
