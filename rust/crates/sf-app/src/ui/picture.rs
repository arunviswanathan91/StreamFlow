//! Every plot of the program as a picture to save or copy. A plot names itself with [`mark`] once it is drawn; what was
//! painted for it is then turned into a [`Figure`] (lines, shapes and text, not a photograph of the screen), so the same
//! export editor, file formats and resolutions serve the graphs, the maps and every analysis screen alike.
//!
//! With the mouse: a click picks a plot, Shift+click adds another, Ctrl+A takes all on the screen, Ctrl+C copies them in
//! the chosen format and resolution, Esc lets go.

use super::plot_export::{Format, Settings, DPI_CHOICES};
use super::{theme, App};
use crate::figure::{text_width, Align, Figure, Item, Rgba, Stroke, Text, VAlign};
use eframe::egui::epaint::{self, ColorMode, Mesh, TextureId};
use eframe::egui::{self, Color32, ColorImage, LayerId, Order, Pos2, Rect, RichText, Shape, TextureHandle, TextureOptions, ViewportId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// A screen point on paper: screens count 96 to the inch, paper 72.
pub(super) const PAPER: f32 = 0.75;

/// Draws a plot anew, given how many dots a screen point gets; for plots whose cells deserve more dots than the screen has.
pub(super) type Maker = Arc<dyn Fn(f32) -> Figure + Send + Sync>;

/// How the picture of a plot is made.
#[derive(Clone)]
pub(super) enum What {
    /// From what was painted.
    Shown,
    /// A graph window, by its own export.
    Graph(u64),
    /// The map with its legend, and the map split by group.
    Map,
    Split,
    Made(Maker),
}

#[derive(Clone)]
struct Mark {
    key: String,
    title: String,
    rect: Rect,
    /// The part of the scrolled screen it is in.
    seen: Rect,
    layer: LayerId,
    /// The first and the last of the shapes painted for it.
    shapes: (usize, usize),
    what: What,
    /// It has Copy and Export buttons of its own.
    buttons: bool,
}

/// What a button beside a plot asks for.
#[derive(Clone)]
pub(super) enum Ask {
    Copy(String),
    Export(String),
    /// Every plot of the window.
    All,
    As(Format, f32),
}

type Marks = Arc<Mutex<Vec<Mark>>>;
type Pixels = Arc<Mutex<HashMap<TextureId, Arc<ColorImage>>>>;

fn marks(ctx: &egui::Context) -> Marks {
    let id = egui::Id::new(("plots of this window", ctx.viewport_id()));
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Marks>(id).clone())
}

fn pixels(ctx: &egui::Context) -> Pixels {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Pixels>(egui::Id::new("pictures behind the textures")).clone())
}

/// `ctx.load_texture`, remembering the pixels: a texture cannot be read back when a plot it lies on is exported.
pub(super) fn texture(ctx: &egui::Context, name: impl Into<String>, image: ColorImage, options: TextureOptions) -> TextureHandle {
    let image = Arc::new(image);
    let tex = ctx.load_texture(name, image.clone(), options);
    let kept = pixels(ctx);
    let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
    let all = ctx.tex_manager();
    let all = all.read();
    kept.retain(|id, _| all.meta(*id).is_some());
    kept.insert(tex.id(), image);
    tex
}

/// Where the shapes of a plot begin: taken before it is drawn, given to [`mark`] after.
pub(super) fn start(ui: &egui::Ui) -> usize {
    ui.ctx().graphics(|g| g.get(ui.layer_id()).map_or(0, |l| l.next_idx().0))
}

/// Name what was drawn at `rect` since `from` as a plot that can be picked, copied and exported.
pub(super) fn mark(ui: &egui::Ui, key: impl Into<String>, title: impl Into<String>, rect: Rect, from: usize, what: What, buttons: bool) {
    let m = Mark { key: key.into(), title: title.into(), rect, seen: ui.clip_rect(), layer: ui.layer_id(), shapes: (from, start(ui)), what, buttons };
    put(ui.ctx(), m);
}

/// The same for a plot with buttons of its own and its own way to be drawn.
pub(super) fn here_as(ui: &egui::Ui, key: &str, title: &str, rect: Rect, what: What) {
    let m = Mark { key: key.into(), title: title.into(), rect, seen: ui.clip_rect(), layer: ui.layer_id(), shapes: (start(ui), usize::MAX), what, buttons: true };
    put(ui.ctx(), m);
}

/// A plot is painted at `rect` from here on: the one line that connects a chart to picking, copying and exporting.
pub(super) fn here(ui: &egui::Ui, key: impl Into<String>, title: impl Into<String>, rect: Rect) {
    let m = Mark { key: key.into(), title: title.into(), rect, seen: ui.clip_rect(), layer: ui.layer_id(), shapes: (start(ui), usize::MAX), what: What::Shown, buttons: false };
    put(ui.ctx(), m);
}

/// [`mark`] for a plot made of what was painted since `from`, without buttons of its own.
pub(super) fn shown(ui: &egui::Ui, key: impl Into<String>, title: impl Into<String>, rect: Rect, from: usize) {
    mark(ui, key, title, rect, from, What::Shown, false);
}

fn put(ctx: &egui::Context, mut m: Mark) {
    if let Ok(mut all) = marks(ctx).lock() {
        // rows of one chart drawn by one piece of code are told apart by their number
        let name = m.key.clone();
        for n in 2.. {
            if !all.iter().any(|x| x.key == m.key) {
                break;
            }
            m.key = format!("{name} {n}");
        }
        all.push(m);
    }
}

pub(super) fn ask(ctx: &egui::Context, a: Ask) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("a plot asks"), a));
}

/// The chosen format and resolution, as the button that changes them.
pub(super) fn format_menu(ui: &mut egui::Ui) {
    let (format, dpi): (Format, f32) = ui.data(|d| d.get_temp(egui::Id::new("pictures as"))).unwrap_or((Format::Png, 300.0));
    let name = if format.pixels() { format!("{} {dpi:.0}", format.short()) } else { format.short().to_string() };
    ui.menu_button(RichText::new(name).size(11.0).color(theme::muted()), |ui| {
        ui.set_min_width(190.0);
        ui.label(RichText::new("Copied pictures are").size(11.0).color(theme::muted()));
        for f in Format::ALL {
            if ui.selectable_label(f == format, f.label()).clicked() {
                ask(ui.ctx(), Ask::As(f, dpi));
            }
        }
        ui.separator();
        ui.label(RichText::new("Dots per inch").size(11.0).color(theme::muted()));
        ui.horizontal(|ui| {
            for d in DPI_CHOICES {
                if ui.selectable_label((dpi - d).abs() < 0.5, format!("{d:.0}")).clicked() {
                    ask(ui.ctx(), Ask::As(format, d));
                }
            }
        });
        let mut d = dpi;
        if ui.add(egui::DragValue::new(&mut d).range(10.0..=1200.0).speed(1.0).suffix(" dpi")).changed() {
            ask(ui.ctx(), Ask::As(format, d));
        }
    })
    .response
    .on_hover_text("The format and resolution of copied pictures, on every screen");
}

/// Plots taken off the screen, ready to be written in any format.
#[derive(Clone)]
pub struct Taken {
    pub title: String,
    /// On paper, in points.
    pub width: f32,
    pub height: f32,
    parts: Vec<Part>,
}

#[derive(Clone)]
struct Part {
    title: String,
    /// Its place among the others, in screen points.
    at: Rect,
    from: Source,
}

#[derive(Clone)]
enum Source {
    Drawn(Figure),
    Graph(u64),
    Map,
    Split,
    Made(Maker),
}

impl Taken {
    pub fn count(&self) -> usize {
        self.parts.len()
    }
    /// Each plot by itself.
    pub fn each(&self) -> Vec<Taken> {
        self.parts.iter().map(|p| Taken { title: p.title.clone(), width: p.at.width() * PAPER, height: p.at.height() * PAPER, parts: vec![p.clone()] }).collect()
    }
}

/// A picture that was copied, for pasting it on a layout page.
#[derive(Clone)]
pub(crate) struct Copied {
    /// The clipboard's own count of changes, to know that nothing was copied since.
    seq: u32,
    pub px: (u32, u32),
    pub rgb: Vec<u8>,
    /// On paper, in points.
    pub size: (f32, f32),
}

#[derive(Default)]
pub struct State {
    /// The plots picked, by key, and the window they are in.
    pub(crate) picked: Vec<String>,
    window: Option<ViewportId>,
    /// The keys went to a gate in this frame.
    pub(crate) gate_took: bool,
    pub(crate) copied: Option<Copied>,
    /// Plots to pick once they are on the screen, whether to export them, and the frames they have been there.
    wanted: Option<(Vec<String>, bool, u8)>,
    /// The plots of the last frame, for tests.
    #[cfg(test)]
    pub(crate) seen: Vec<(String, Rect)>,
}

impl App {
    /// Pick plots by name when they are first shown, and open the export editor on them (command line).
    pub fn pick_plots(&mut self, keys: Vec<String>, export: bool) {
        self.pic.wanted = Some((keys, export, 0));
    }

    /// The settings a copy takes: the saved preference with the format and resolution chosen for copies.
    pub(crate) fn picture_set(&self) -> Settings {
        let base = self.pexp.defaults.clone().unwrap_or_default();
        Settings { format: self.pexp.copy_as.0, dpi: self.pexp.copy_as.1, ..base }
    }

    /// Choose the format and resolution of copies, now and for the next start.
    pub(crate) fn set_picture_format(&mut self, format: Format, dpi: f32) {
        self.pexp.copy_as = (format, dpi.clamp(10.0, 1200.0));
        if !cfg!(test) {
            if let Some(p) = super::plot_export::prefs_path().map(|p| p.with_file_name("copy_as.txt")) {
                let _ = p.parent().map(std::fs::create_dir_all);
                let _ = std::fs::write(p, format!("{} {}", format.ext(), self.pexp.copy_as.1));
            }
        }
        let how = if format.pixels() { format!("{} at {:.0} dpi", format.short(), self.pexp.copy_as.1) } else { format.short().to_string() };
        self.status = format!("Copied pictures are now {how}, on every screen.");
    }

    /// The plots of one window at the end of its frame: picking, the frame around what is picked, copying, exporting.
    pub(super) fn picture_frame(&mut self, ctx: &egui::Context) {
        let here = ctx.viewport_id();
        let mut all = std::mem::take(&mut *marks(ctx).lock().unwrap_or_else(|e| e.into_inner()));
        // what is painted from here on (the frames) belongs to no plot
        for m in &mut all {
            m.shapes.1 = m.shapes.1.min(ctx.graphics(|g| g.get(m.layer).map_or(0, |l| l.next_idx().0)));
        }
        #[cfg(test)]
        {
            self.pic.seen = all.iter().map(|m| (m.key.clone(), m.rect.intersect(m.seen))).collect();
        }
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("pictures as"), self.pexp.copy_as));
        let gate_took = std::mem::take(&mut self.pic.gate_took);
        let asked = ctx.data_mut(|d| { let id = egui::Id::new("a plot asks"); let a = d.get_temp::<Ask>(id); d.remove::<Ask>(id); a });

        if let Some((keys, export, n)) = self.pic.wanted.take() {
            if !keys.iter().all(|k| all.iter().any(|m| m.key == *k)) {
                self.pic.wanted = Some((keys, export, n));
            } else if n < 5 {
                self.pic.wanted = Some((keys, export, n + 1));
            } else {
                (self.pic.picked, self.pic.window) = (keys, Some(here));
                if export {
                    ask(ctx, Ask::Export(String::new()));
                }
            }
        }

        let typing = ctx.wants_keyboard_input();
        let (click, shift, esc) = ctx.input(|i| (if i.pointer.primary_clicked() { i.pointer.interact_pos() } else { None }, i.modifiers.shift, i.key_pressed(egui::Key::Escape)));
        if let Some(p) = click {
            let layer = ctx.layer_id_at(p);
            // menus and the frame's own buttons lie above the plots: a click on them picks nothing and lets go of nothing
            if !layer.is_some_and(|l| matches!(l.order, Order::Foreground | Order::Tooltip | Order::Debug)) {
                let hit = all.iter().filter(|m| (layer == Some(m.layer) || (layer.is_none() && m.layer.order == Order::Background)) && m.rect.intersect(m.seen).contains(p)).min_by(|a, b| a.rect.area().total_cmp(&b.rect.area()));
                if self.pic.window != Some(here) || !shift {
                    self.pic.picked.clear();
                }
                self.pic.window = Some(here);
                if let Some(m) = hit {
                    if let Some(k) = self.pic.picked.iter().position(|k| *k == m.key) {
                        self.pic.picked.remove(k);
                    } else {
                        self.pic.picked.push(m.key.clone());
                    }
                }
            }
        }
        let mine = self.pic.window == Some(here);
        if mine {
            if esc && !typing {
                self.pic.picked.clear();
            }
            self.pic.picked.retain(|k| all.iter().any(|m| m.key == *k));
            if !typing && !self.pic.picked.is_empty() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A)) {
                self.pic.picked = all.iter().filter(|m| !matches!(m.what, What::Split)).map(|m| m.key.clone()).collect();
            }
        }
        // in the order of the screen, whatever the order they were picked in
        let picked: Vec<Mark> = if mine { all.iter().filter(|m| self.pic.picked.contains(&m.key)).cloned().collect() } else { vec![] };
        self.frame_picked(ctx, &picked);

        let named = |k: &String| all.iter().find(|m| m.key == *k).cloned().into_iter().collect::<Vec<_>>();
        match asked {
            Some(Ask::Copy(k)) => {
                let which = if k.is_empty() { picked.clone() } else { named(&k) };
                return self.copy_marks(ctx, &which);
            }
            Some(Ask::Export(k)) => {
                let which = if k.is_empty() { picked.clone() } else { named(&k) };
                return self.export_marks(ctx, &which);
            }
            Some(Ask::All) => {
                // the split map is there as its panels
                let which: Vec<Mark> = all.iter().filter(|m| !matches!(m.what, What::Split)).cloned().collect();
                return self.export_marks(ctx, &which);
            }
            Some(Ask::As(f, d)) => self.set_picture_format(f, d),
            None => {}
        }
        let copy = ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)));
        let words = egui::text_selection::LabelSelectionState::load(ctx).has_selection();
        if copy && !typing && !gate_took && !words && !picked.is_empty() {
            self.copy_marks(ctx, &picked);
        }
    }

    /// A frame around the picked plots, with Copy and Export where the plot has no such buttons itself.
    fn frame_picked(&mut self, ctx: &egui::Context, picked: &[Mark]) {
        let Some(last) = picked.last() else { return };
        // one graph window already shows that it is the one in front
        if picked.len() == 1 && matches!(last.what, What::Graph(_)) {
            return;
        }
        for m in picked {
            // on the plot's own layer: a window that lies above the plot lies above its frame as well
            ctx.layer_painter(m.layer).with_clip_rect(m.seen).rect_stroke(m.rect.shrink(0.5), 2.0, egui::Stroke::new(1.5_f32, theme::accent()));
        }
        if picked.len() == 1 && last.buttons {
            return;
        }
        let at = last.rect.intersect(last.seen);
        if at.width() < 40.0 || at.height() < 20.0 {
            return;
        }
        // under the plot or over it, so that nothing of it is covered; on it only when it fills the screen
        let screen = ctx.screen_rect();
        let (corner, pivot) = if at.bottom() + 32.0 < screen.bottom() {
            (at.right_bottom() + egui::vec2(0.0, 3.0), egui::Align2::RIGHT_TOP)
        } else if at.top() - 32.0 > screen.top() {
            (at.right_top() - egui::vec2(0.0, 3.0), egui::Align2::RIGHT_BOTTOM)
        } else {
            (at.right_top() + egui::vec2(-4.0, 4.0), egui::Align2::RIGHT_TOP)
        };
        // a window in front of the plot: its buttons wait behind it
        let near = corner + egui::vec2(-8.0, if corner.y > at.bottom() { 8.0 } else { -8.0 });
        if self.pexp.taken.is_some() || [near, at.center()].iter().any(|p| ctx.layer_id_at(*p).is_some_and(|l| l.order == Order::Middle && l != last.layer)) {
            return;
        }
        // a size from the start: without one it takes the whole screen for a frame, and with it the second half of a double-click
        egui::Area::new(egui::Id::new("picked plot buttons")).default_size(egui::vec2(170.0, 24.0)).order(Order::Foreground).fixed_pos(corner).pivot(pivot).show(ctx, |ui| {
            egui::Frame::none().fill(theme::raised()).stroke(egui::Stroke::new(1.0_f32, theme::line())).rounding(3.0).inner_margin(egui::Margin::symmetric(5.0, 2.0)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if picked.len() > 1 {
                        ui.label(RichText::new(format!("{} plots", picked.len())).size(11.0).color(theme::muted()));
                    }
                    if ui.small_button("Copy").on_hover_text("Ctrl+C").clicked() {
                        ask(ctx, Ask::Copy(String::new()));
                    }
                    format_menu(ui);
                    if ui.small_button("Export…").on_hover_text("Choose the size, resolution and format, with a preview").clicked() {
                        ask(ctx, Ask::Export(String::new()));
                    }
                });
            });
        });
        ctx.request_repaint();
    }

    fn take_marks(&mut self, ctx: &egui::Context, which: &[Mark]) -> Option<Taken> {
        let all = which.iter().map(|m| m.rect).reduce(|a, b| a.union(b))?;
        let one = which.len() == 1;
        let parts: Vec<Part> = which
            .iter()
            .map(|m| {
                let from = match &m.what {
                    What::Graph(id) => Source::Graph(*id),
                    What::Map if one => Source::Map,
                    What::Split if one => Source::Split,
                    What::Made(f) => Source::Made(f.clone()),
                    _ => Source::Drawn(drawn(ctx, m)),
                };
                Part { title: m.title.clone(), at: m.rect.translate(-all.min.to_vec2()), from }
            })
            .collect();
        let mut t = Taken { title: which.iter().map(|m| m.title.as_str()).collect::<Vec<_>>().join(", "), width: all.width() * PAPER, height: all.height() * PAPER, parts };
        if one {
            // a plot with a drawing of its own has its own size
            if let Source::Map | Source::Split = t.parts[0].from {
                if let Ok(f) = self.part_figure(&t.parts[0], 1.0) {
                    (t.width, t.height) = (f.width, f.height);
                }
            }
        }
        Some(t)
    }

    /// One plot in points on paper; `dots` is how many dots a point gets.
    fn part_figure(&mut self, p: &Part, dots: f32) -> Result<Figure, String> {
        match &p.from {
            Source::Drawn(f) => Ok(f.clone().scaled(PAPER)),
            Source::Made(f) => Ok(f(dots * PAPER).scaled(PAPER)),
            Source::Graph(id) => {
                let set = Settings { width_pt: p.at.width() * PAPER, height_pt: p.at.height() * PAPER, ..self.quick_export_settings(*id) };
                self.export_figure(*id, &set)
            }
            Source::Map => self.map_figure_as_seen().ok_or_else(|| "there is no map yet".into()),
            Source::Split => self.split_map_figure(480).ok_or_else(|| "there is nothing to split yet".into()),
        }
    }

    /// The taken plots as one figure, `width` points wide, for `dpi`.
    pub(crate) fn taken_figure(&mut self, t: &Taken, width: f32, dpi: f32) -> Result<Figure, String> {
        let k = width / t.width;
        let dots = dpi / 72.0 * k;
        if let [p] = &t.parts[..] {
            let f = self.part_figure(p, dots)?;
            let k = width / f.width;
            return Ok(f.scaled(k));
        }
        let mut fig = Figure::new(t.width, t.height);
        for p in &t.parts {
            let f = self.part_figure(p, dots)?;
            let k = (p.at.width() * PAPER / f.width).min(p.at.height() * PAPER / f.height);
            fig.place(f.scaled(k), p.at.left() * PAPER, p.at.top() * PAPER);
        }
        Ok(fig.scaled(k))
    }

    fn copy_marks(&mut self, ctx: &egui::Context, which: &[Mark]) {
        if let [Mark { what: What::Graph(id), .. }] = which {
            return self.quick_copy_plot(*id);
        }
        let Some(t) = self.take_marks(ctx, which) else { return };
        let set = self.picture_set();
        self.copy_taken(&t, &Settings { width_pt: t.width, height_pt: t.height, ..set });
    }

    pub(crate) fn copy_taken(&mut self, t: &Taken, set: &Settings) {
        let what = if t.count() == 1 { t.title.clone() } else { format!("{} plots", t.count()) };
        self.status = match self.taken_figure(t, set.width_pt, set.dpi).and_then(|f| self.copy_figure(&f, set, &t.title)) {
            Ok(how) => format!("Copied {what} {how}. Ctrl+V pastes it."),
            Err(e) => format!("Could not copy the picture: {e}"),
        };
    }

    fn export_marks(&mut self, ctx: &egui::Context, which: &[Mark]) {
        if let [Mark { what: What::Graph(id), .. }] = which {
            return self.open_plot_export(*id);
        }
        if let Some(t) = self.take_marks(ctx, which) {
            self.open_taken_export(t);
        }
    }

    /// Put a figure on the clipboard in the chosen format, and as a plain picture for programs that do not read that
    /// format. Returns how it was copied.
    pub(crate) fn copy_figure(&mut self, fig: &Figure, set: &Settings, title: &str) -> Result<String, String> {
        let r = crate::raster::rasterize(fig, set.dpi, set.transparent)?;
        let bytes = super::plot_export::picture_bytes(fig, Some(&r), set, title)?;
        let seq = to_clipboard(&r, &bytes, set, title)?;
        let rgb = r.rgba.chunks_exact(4).flat_map(|p| [0, 1, 2].map(|k| ((p[k] as u32 * p[3] as u32 + 255 * (255 - p[3] as u32)) / 255) as u8)).collect();
        self.pic.copied = Some(Copied { seq, px: (r.width, r.height), rgb, size: (fig.width, fig.height) });
        Ok(if set.format.pixels() { format!("as {} ({} x {} px, {:.0} dpi)", set.format.short(), r.width, r.height, set.dpi) } else { format!("as {} ({:.1} x {:.1} in)", set.format.short(), fig.width / 72.0, fig.height / 72.0) })
    }

    /// The picture on the clipboard: what was copied here, with its size on paper, or another program's.
    pub(crate) fn clipboard_picture(&self) -> Option<Copied> {
        if let Some(c) = self.pic.copied.as_ref().filter(|c| c.seq == clipboard_seq()) {
            return Some(c.clone());
        }
        if cfg!(test) {
            return None;
        }
        let im = arboard::Clipboard::new().ok()?.get_image().ok()?;
        let rgb = im.bytes.chunks_exact(4).flat_map(|p| [0, 1, 2].map(|k| ((p[k] as u32 * p[3] as u32 + 255 * (255 - p[3] as u32)) / 255) as u8)).collect();
        Some(Copied { seq: 0, px: (im.width as u32, im.height as u32), rgb, size: (im.width as f32 * PAPER, im.height as f32 * PAPER) })
    }
}

// ---- the clipboard ------------------------------------------------------------------------------------------------

#[cfg(all(windows, not(test)))]
fn clipboard_seq() -> u32 {
    clipboard_win::raw::seq_num().map_or(0, |n| n.get())
}
#[cfg(not(all(windows, not(test))))]
fn clipboard_seq() -> u32 {
    0
}

/// A name a file can have.
pub(crate) fn file_stem(title: &str) -> String {
    let s: String = title.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) || c == ' ' { '_' } else { c }).take(80).collect();
    let s = s.trim_matches(['.', '_']).to_string();
    if s.is_empty() { "plot".into() } else { s }
}

/// The copied picture as a file as well, for programs that take a pasted file and for folders. Copies of earlier days are
/// removed.
#[cfg(not(test))]
fn copied_file(bytes: &[u8], set: &Settings, title: &str) -> Result<std::path::PathBuf, String> {
    let dir = std::env::temp_dir().join("StreamFLOW copied pictures");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let day = std::time::Duration::from_secs(86_400);
    for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > day)) {
            let _ = std::fs::remove_file(f.path());
        }
    }
    let p = dir.join(format!("{}.{}", file_stem(title), set.format.ext()));
    std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
    Ok(p)
}

/// Tests leave the user's clipboard alone.
#[cfg(test)]
fn to_clipboard(_: &crate::raster::Raster, _: &[u8], _: &Settings, _: &str) -> Result<u32, String> {
    Ok(0)
}

#[cfg(all(windows, not(test)))]
fn to_clipboard(r: &crate::raster::Raster, bytes: &[u8], set: &Settings, title: &str) -> Result<u32, String> {
    use clipboard_win::{options::NoClear, raw, Clipboard};
    let png = if set.format == Format::Png { None } else { Some(crate::raster::to_png(r, set.dpi)?) };
    let dib = crate::raster::to_dib(r, set.dpi);
    let file = if set.format == Format::Png { None } else { Some(copied_file(bytes, set, title)?) };
    {
        let _open = Clipboard::new_attempts(20).map_err(|e| e.to_string())?;
        raw::empty().map_err(|e| e.to_string())?;
        // the chosen format comes first: programs take the first they can read
        let own = match set.format {
            Format::Png => "PNG",
            Format::Svg => "image/svg+xml",
            Format::Webp => "image/webp",
            Format::Pdf => "Portable Document Format",
            Format::Tiff => "",
        };
        let kind = if own.is_empty() { Some(6) } else { raw::register_format(own).map(|n| n.get()) }; // 6: CF_TIFF
        if let Some(k) = kind {
            raw::set_without_clear(k, bytes).map_err(|e| e.to_string())?;
        }
        if let (Some(p), Some(k)) = (&png, raw::register_format("PNG")) {
            raw::set_without_clear(k.get(), p).map_err(|e| e.to_string())?;
        }
        raw::set_without_clear(8, &dib).map_err(|e| e.to_string())?; // 8: CF_DIB
        if let Some(f) = &file {
            raw::set_file_list_with(&[f.display().to_string()], NoClear).map_err(|e| e.to_string())?;
        }
    }
    Ok(clipboard_seq())
}

#[cfg(all(not(windows), not(test)))]
fn to_clipboard(r: &crate::raster::Raster, bytes: &[u8], set: &Settings, title: &str) -> Result<u32, String> {
    let mut c = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    if set.format == Format::Png {
        c.set_image(arboard::ImageData { width: r.width as usize, height: r.height as usize, bytes: std::borrow::Cow::Borrowed(&r.rgba) }).map_err(|e| e.to_string())?;
    } else {
        c.set().file_list(&[copied_file(bytes, set, title)?]).map_err(|e| e.to_string())?;
    }
    Ok(clipboard_seq())
}

// ---- from what was painted to a figure --------------------------------------------------------------------------------

struct Paper {
    /// The screen's colours that mean ink or paper, and what they become on white paper.
    swap: Vec<([u8; 3], [u8; 3])>,
    fields: Vec<[u8; 3]>,
    pixels: HashMap<TextureId, Arc<ColorImage>>,
}

fn rgb(c: Color32) -> [u8; 3] {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    [r, g, b]
}

/// The colour that looks on white paper as `c` looks on a white screen (egui mixes the stored values as they are).
pub(super) fn straight(c: Color32) -> Rgba {
    let part = |v: u8| ((v as u32 * 255 + c.a() as u32 / 2) / (c.a() as u32).max(1)).min(255) as u8;
    [part(c.r()), part(c.g()), part(c.b()), c.a()]
}

impl Paper {
    fn new(ctx: &egui::Context) -> Paper {
        let (p, l) = (theme::palette(), &theme::LIGHT);
        let fields = vec![rgb(p.chrome), rgb(p.panel), rgb(p.canvas), rgb(p.raised), rgb(p.plot_field)];
        let mut swap: Vec<_> = fields.iter().map(|f| (*f, [255; 3])).collect();
        if p.dark {
            swap.extend([(p.text, l.text), (p.muted, l.muted), (p.faint, l.faint), (p.line, l.line), (p.accent, l.accent), (p.accent_dim, l.accent_dim), (p.good, l.good), (p.warn, l.warn), (p.warn_bg, l.warn_bg), (p.hover, l.hover)].map(|(a, b)| (rgb(a), rgb(b))));
            // lines and names written on a dark field, and that field's own axes
            swap.extend([([200; 3], [55; 3]), ([70; 3], [150; 3]), ([60; 3], [150; 3])]);
        }
        let pixels = pixels(ctx).lock().map(|p| p.clone()).unwrap_or_default();
        Paper { swap, fields, pixels }
    }

    fn colour(&self, c: Color32) -> Rgba {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        // a faint colour lost some of its exactness when it was mixed with its transparency
        let near = |x: u8, y: u8| (x as i32 - y as i32).abs() <= if a == 255 { 0 } else { 1 + 255 / (a as i32).max(1) };
        let s = straight(c);
        // a theme colour may have been thinned in either of egui's two ways
        match self.swap.iter().find(|(f, _)| (near(f[0], r) && near(f[1], g) && near(f[2], b)) || (near(f[0], s[0]) && near(f[1], s[1]) && near(f[2], s[2]))) {
            Some((_, t)) => [t[0], t[1], t[2], a],
            None => s,
        }
    }

    fn stroke(&self, width: f32, c: Color32) -> Option<Stroke> {
        (width > 0.0 && c.a() > 0).then(|| Stroke::new(self.colour(c), width))
    }

    fn path_stroke(&self, s: &epaint::PathStroke) -> Option<Stroke> {
        match &s.color {
            ColorMode::Solid(c) => self.stroke(s.width, *c),
            ColorMode::UV(_) => None,
        }
    }

    fn fill(&self, c: Color32) -> Option<Rgba> {
        (c.a() > 0).then(|| self.colour(c))
    }

    fn shape(&self, s: &Shape, out: &mut Vec<Item>) {
        let xy = |p: &Pos2| (p.x, p.y);
        match s {
            Shape::Noop | Shape::Callback(_) => {}
            Shape::Vec(v) => v.iter().for_each(|s| self.shape(s, out)),
            Shape::Circle(c) => {
                let n = if c.radius < 3.0 { 12 } else if c.radius < 12.0 { 28 } else { 72 };
                let pts = (0..n).map(|i| c.center + c.radius * egui::Vec2::angled(i as f32 * std::f32::consts::TAU / n as f32)).map(|p| (p.x, p.y)).collect();
                out.push(Item::Poly { pts, closed: true, fill: self.fill(c.fill), stroke: self.stroke(c.stroke.width, c.stroke.color) });
            }
            Shape::Ellipse(e) => {
                let pts = (0..72).map(|i| e.center + e.radius * egui::Vec2::angled(i as f32 * std::f32::consts::TAU / 72.0)).map(|p| (p.x, p.y)).collect();
                out.push(Item::Poly { pts, closed: true, fill: self.fill(e.fill), stroke: self.stroke(e.stroke.width, e.stroke.color) });
            }
            Shape::LineSegment { points, stroke } => {
                if let Some(st) = self.path_stroke(stroke) {
                    out.push(Item::Line { a: xy(&points[0]), b: xy(&points[1]), stroke: st });
                }
            }
            Shape::Path(p) => {
                let fill = if p.closed { self.fill(p.fill) } else { None };
                out.push(Item::Poly { pts: p.points.iter().map(xy).collect(), closed: p.closed, fill, stroke: self.path_stroke(&p.stroke) });
            }
            Shape::QuadraticBezier(q) => {
                let fill = if q.closed { self.fill(q.fill) } else { None };
                out.push(Item::Poly { pts: q.flatten(Some(0.1)).iter().map(xy).collect(), closed: q.closed, fill, stroke: self.path_stroke(&q.stroke) });
            }
            Shape::CubicBezier(q) => {
                let fill = if q.closed { self.fill(q.fill) } else { None };
                out.push(Item::Poly { pts: q.flatten(Some(0.1)).iter().map(xy).collect(), closed: q.closed, fill, stroke: self.path_stroke(&q.stroke) });
            }
            Shape::Rect(r) => {
                if let Some(im) = self.pixels.get(&r.fill_texture_id) {
                    self.image(im, r.rect, r.uv, r.fill, out);
                    return;
                }
                let (fill, stroke) = (self.fill(r.fill), self.stroke(r.stroke.width, r.stroke.color));
                let q = r.rounding;
                if q.nw.max(q.ne).max(q.sw).max(q.se) < 1.0 {
                    out.push(Item::Rect { x: r.rect.left(), y: r.rect.top(), w: r.rect.width(), h: r.rect.height(), fill, stroke });
                } else {
                    let mut pts = Vec::new();
                    epaint::tessellator::path::rounded_rectangle(&mut pts, r.rect, q);
                    out.push(Item::Poly { pts: pts.iter().map(xy).collect(), closed: true, fill, stroke });
                }
            }
            Shape::Text(t) => self.text(t, out),
            Shape::Mesh(m) => self.mesh(m, out),
        }
    }

    fn text(&self, t: &epaint::TextShape, out: &mut Vec<Item>) {
        let up = (t.angle + std::f32::consts::FRAC_PI_2).abs() < 0.05;
        for row in &t.galley.rows {
            let mut from = 0;
            while from < row.glyphs.len() {
                let section = row.glyphs[from].section_index;
                let to = from + row.glyphs[from..].iter().take_while(|g| g.section_index == section).count();
                let part = &row.glyphs[from..to];
                from = to;
                let Some(f) = t.galley.job.sections.get(section as usize).map(|s| &s.format) else { continue };
                // the letters without the spaces around them
                let (Some(a), Some(b)) = (part.iter().position(|g| !g.chr.is_whitespace()), part.iter().rposition(|g| !g.chr.is_whitespace())) else { continue };
                let part = &part[a..=b];
                let words: String = part.iter().map(|g| g.chr).collect();
                let (x0, x1) = (part[0].pos.x, part[part.len() - 1].pos.x + part[part.len() - 1].advance_width);
                let base = part[0].pos.y;
                let c = t.override_text_color.unwrap_or(if f.color == Color32::PLACEHOLDER { t.fallback_color } else { f.color }).gamma_multiply(t.opacity_factor);
                let size = f.font_id.size;
                // the paper's letters are a little wider or narrower: the words keep the room they had
                let size = size * ((x1 - x0) / text_width(&words, size, false).max(0.1)).clamp(0.6, 1.0);
                let mid = (x0 + x1) / 2.0;
                let mut it = Text::new(0.0, 0.0, words, size).align(Align::Center, VAlign::Bottom).color(self.colour(c));
                if up {
                    (it.x, it.y) = (t.pos.x + base - 0.36 * size, t.pos.y - mid);
                    it.vertical = true;
                } else {
                    let (sin, cos) = t.angle.sin_cos();
                    (it.x, it.y) = (t.pos.x + mid * cos - base * sin, t.pos.y + mid * sin + base * cos);
                }
                out.push(Item::Text(it));
            }
        }
    }

    fn image(&self, im: &ColorImage, rect: Rect, uv: Rect, tint: Color32, out: &mut Vec<Item>) {
        let (w, h) = (im.size[0] as f32, im.size[1] as f32);
        let (nw, nh) = (((uv.width().abs() * w).round() as usize).max(1), ((uv.height().abs() * h).round() as usize).max(1));
        let t = straight(tint);
        let mut rgba = Vec::with_capacity(nw * nh * 4);
        for y in 0..nh {
            let v = uv.top() + (y as f32 + 0.5) / nh as f32 * uv.height();
            let py = ((v * h) as usize).min(im.size[1].saturating_sub(1));
            for x in 0..nw {
                let u = uv.left() + (x as f32 + 0.5) / nw as f32 * uv.width();
                let px = ((u * w) as usize).min(im.size[0].saturating_sub(1));
                let c = straight(im.pixels[py * im.size[0] + px]);
                rgba.extend((0..4).map(|k| (c[k] as u32 * t[k] as u32 / 255) as u8));
            }
        }
        out.push(Item::Pixels { x: rect.left(), y: rect.top(), w: rect.width(), h: rect.height(), px_w: nw as u32, px_h: nh as u32, rgba });
    }

    fn mesh(&self, m: &Mesh, out: &mut Vec<Item>) {
        if let Some(im) = self.pixels.get(&m.texture_id) {
            for v in m.vertices.chunks_exact(4) {
                let at = Rect::from_points(&[v[0].pos, v[3].pos]);
                self.image(im, at, Rect::from_min_max(v[0].uv, v[3].uv), v[0].color, out);
            }
            return;
        }
        if m.texture_id != TextureId::default() {
            return;
        }
        // rectangles standing side by side on one line in one colour are one outline: drawn one by one, some programs
        // show hairlines between them
        let quads: Option<Vec<(Rect, Color32)>> = (m.indices.len() == m.vertices.len() / 4 * 6 && m.vertices.len() % 4 == 0)
            .then(|| m.vertices.chunks_exact(4).map(|v| { let r = Rect::from_points(&[v[0].pos, v[1].pos, v[2].pos, v[3].pos]); let on = v.iter().all(|q| (q.pos.x == r.left() || q.pos.x == r.right()) && (q.pos.y == r.top() || q.pos.y == r.bottom()) && q.color == v[0].color); on.then_some((r, v[0].color)) }).collect())
            .flatten();
        if let Some(q) = quads {
            let mut i = 0;
            while i < q.len() {
                let mut j = i + 1;
                while j < q.len() && q[j].1 == q[i].1 && (q[j].0.left() - q[j - 1].0.right()).abs() < 0.05 && (q[j].0.bottom() - q[i].0.bottom()).abs() < 0.05 {
                    j += 1;
                }
                let mut pts = vec![(q[i].0.left(), q[i].0.bottom())];
                for (r, _) in &q[i..j] {
                    pts.extend([(r.left(), r.top()), (r.right(), r.top())]);
                }
                pts.push((q[j - 1].0.right(), q[i].0.bottom()));
                out.push(Item::Poly { pts, closed: true, fill: self.fill(q[i].1), stroke: None });
                i = j;
            }
            return;
        }
        // four corners as two triangles in one colour, one after the other
        let v = |k: u32| &m.vertices[k as usize];
        let mut k = 0;
        while k + 2 < m.indices.len() {
            let t = &m.indices[k..k + 3];
            let c = v(t[0]).color;
            let one = |t: &[u32]| t.iter().all(|&i| v(i).color == c);
            let mut ids = t.to_vec();
            k += 3;
            if let (true, Some(n)) = (one(t), m.indices.get(k..k + 3)) {
                let new: Vec<u32> = n.iter().copied().filter(|i| !t.contains(i)).collect();
                if new.len() == 1 && one(n) {
                    // the new corner goes between the two it shares with the first triangle
                    let lone = t.iter().position(|i| !n.contains(i)).unwrap_or(0);
                    ids.insert((lone + 2) % 3 + usize::from((lone + 2) % 3 == 0) * 3, new[0]);
                    k += 3;
                }
            }
            let mix = (0..4).map(|q| (ids.iter().map(|&i| v(i).color.to_array()[q] as u32).sum::<u32>() / ids.len() as u32) as u8).collect::<Vec<_>>();
            let c = Color32::from_rgba_premultiplied(mix[0], mix[1], mix[2], mix[3]);
            out.push(Item::Poly { pts: ids.iter().map(|&i| (v(i).pos.x, v(i).pos.y)).collect(), closed: true, fill: self.fill(c), stroke: None });
        }
    }
}

/// The plot as painted in this frame, in screen points, its corner at the origin.
fn drawn(ctx: &egui::Context, m: &Mark) -> Figure {
    let shapes: Vec<epaint::ClippedShape> = ctx.graphics(|g| g.get(m.layer).map(|l| l.all_entries().skip(m.shapes.0).take(m.shapes.1.saturating_sub(m.shapes.0)).cloned().collect()).unwrap_or_default());
    figure_of(&Paper::new(ctx), &shapes, m.rect, m.seen)
}

fn figure_of(paper: &Paper, shapes: &[epaint::ClippedShape], rect: Rect, seen: Rect) -> Figure {
    let mut inside = Figure::new(rect.width(), rect.height());
    let mut run: Option<(Rect, Vec<Item>)> = None;
    let flush = |run: &mut Option<(Rect, Vec<Item>)>, fig: &mut Vec<Item>| {
        if let Some((c, items)) = run.take() {
            if c == rect {
                fig.extend(items);
            } else {
                fig.push(Item::Clip { x: c.left(), y: c.top(), w: c.width(), h: c.height(), items });
            }
        }
    };
    let mut all = Vec::new();
    for s in shapes {
        // what is scrolled out of sight belongs to the plot too: an edge cut by the screen is the plot's own edge
        let mut c = s.clip_rect;
        if c.left() <= seen.left() { c.min.x = rect.left().min(c.min.x) }
        if c.top() <= seen.top() { c.min.y = rect.top().min(c.min.y) }
        if c.right() >= seen.right() { c.max.x = rect.right().max(c.max.x) }
        if c.bottom() >= seen.bottom() { c.max.y = rect.bottom().max(c.max.y) }
        let c = c.intersect(rect);
        if !c.is_positive() || !s.shape.visual_bounding_rect().intersects(c.expand(0.5)) {
            continue;
        }
        // the panel the plot lies on is not part of it
        if let Shape::Rect(r) = &s.shape {
            if r.fill_texture_id == TextureId::default() && r.rect.contains_rect(rect) && paper.fields.contains(&rgb(r.fill)) {
                continue;
            }
        }
        if run.as_ref().is_some_and(|r| r.0 != c) {
            flush(&mut run, &mut all);
        }
        paper.shape(&s.shape, &mut run.get_or_insert_with(|| (c, Vec::new())).1);
    }
    flush(&mut run, &mut all);
    inside.items = all;
    let mut fig = Figure::new(rect.width(), rect.height());
    fig.place(inside, -rect.left(), -rect.top());
    // nothing hangs over the edge
    let items = std::mem::take(&mut fig.items);
    fig.items = vec![Item::Clip { x: 0.0, y: 0.0, w: fig.width, h: fig.height, items }];
    fig
}
