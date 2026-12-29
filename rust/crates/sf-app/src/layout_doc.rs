//! The Layout Editor's document: a canvas (one page) holding tiles and text boxes, plus how a batch iterates it.
//!
//! * A **tile** is a plot blueprint, not a picture: population, axes, view, and a list of **layers** (samples drawn
//!   on it). Dropping a second sample onto a tile adds an overlay layer.
//! * A layer is an **iterator** (its sample is swapped for each page of a batch) or a **control** (the same on
//!   every page). The sample named in the layer is what the editor shows when no batch is running.
//! * **Text boxes** may hold tokens (`[File_Name]`, `[Keyword]`, `[Page]`, ...) replaced for every page.
//! * The whole document is saved in the workspace file.

use crate::density::{HistStyle, HistY, PlotKind, PlotStyle, Range};
use crate::layout::PageSetup;
use sf_core::json::Json;
use sf_core::scale::ScaleSpec;

/// Overlay colours, by palette index (wraps around).
pub const PALETTE: [[u8; 3]; 8] = [[0x1F, 0x77, 0xB4], [0xD6, 0x27, 0x28], [0x2C, 0xA0, 0x2C], [0xFF, 0x7F, 0x0E], [0x94, 0x67, 0xBD], [0x8C, 0x56, 0x4B], [0xE3, 0x77, 0xC2], [0x17, 0xBE, 0xCF]];

pub const MIN_TILE: f32 = 90.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerRole {
    /// Swapped for each sample (or group of samples) of the batch.
    Iterator,
    /// The same on every page.
    Control,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    /// What the editor shows; for a control also what every page shows.
    pub sample: String,
    pub role: LayerRole,
    /// Index into [`PALETTE`].
    pub color: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ViewMode {
    /// One view for the whole batch: the union of every layer on every page, so pages are comparable.
    Lock,
    Fixed(Range),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub population: Vec<String>,
    pub x_chan: String,
    pub y_chan: String,
    pub kind: PlotKind,
    /// Histogram, contour and density options.
    pub style: PlotStyle,
    /// `None`: the default scale for the channel.
    pub x_scale: Option<ScaleSpec>,
    pub y_scale: Option<ScaleSpec>,
    pub view: ViewMode,
    pub layers: Vec<Layer>,
    pub show_gates: bool,
    pub show_fmo: bool,
    pub legend: bool,
    /// Text above the plot; tokens allowed.
    pub title: String,
}

impl Tile {
    pub fn new(id: u32, x: f32, y: f32, w: f32, h: f32) -> Tile {
        Tile { id, x, y, w, h, population: vec![], x_chan: String::new(), y_chan: String::new(), kind: PlotKind::Pseudocolor, style: PlotStyle::default(), x_scale: None, y_scale: None, view: ViewMode::Lock, layers: vec![], show_gates: true, show_fmo: true, legend: true, title: "[File_Name]".into() }
    }

    pub fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 <= self.x + self.w && p.1 >= self.y && p.1 <= self.y + self.h
    }

    /// Add a sample as an overlay layer. `false` (and nothing added) if it is already on the tile.
    pub fn add_layer(&mut self, sample: &str, role: LayerRole) -> bool {
        if self.layers.iter().any(|l| l.sample == sample) {
            return false;
        }
        let color = self.layers.iter().map(|l| l.color + 1).max().unwrap_or(0);
        self.layers.push(Layer { sample: sample.to_string(), role, color });
        true
    }

    /// Make a layer a control (`true`) or an iterator (`false`).
    pub fn set_control(&mut self, layer: usize, control: bool) -> bool {
        match self.layers.get_mut(layer) {
            Some(l) => {
                l.role = if control { LayerRole::Control } else { LayerRole::Iterator };
                true
            }
            None => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextBox {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub text: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
}

/// A picture pasted on the page.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub px: (u32, u32),
    pub rgb: std::sync::Arc<Vec<u8>>,
}

impl Picture {
    pub fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 <= self.x + self.w && p.1 >= self.y && p.1 <= self.y + self.h
    }

    fn to_json(&self) -> Json {
        let rgba = self.rgb.chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect();
        let png = crate::raster::to_png(&crate::raster::Raster { width: self.px.0, height: self.px.1, rgba }, 72.0).unwrap_or_default();
        Json::obj().with("id", Json::num(self.id as f64)).with("x", Json::num(self.x as f64)).with("y", Json::num(self.y as f64)).with("w", Json::num(self.w as f64)).with("h", Json::num(self.h as f64)).with("png", Json::Str(crate::assist::base64(&png)))
    }

    fn from_json(j: &Json) -> Result<Picture, String> {
        let f = |k: &str| j.get(k).and_then(Json::as_f64).filter(|v| v.is_finite()).map(|v| v as f32).ok_or_else(|| format!("layout: a picture is missing '{k}'"));
        let png = unbase64(j.get("png").and_then(Json::as_str).unwrap_or("")).ok_or("layout: a picture cannot be read")?;
        let (size, rgba) = crate::imaging::picture(&png).map_err(|e| format!("layout: a picture cannot be read: {e}"))?;
        Ok(Picture { id: f("id")? as u32, x: f("x")?, y: f("y")?, w: f("w")?.max(4.0), h: f("h")?.max(4.0), px: (size[0] as u32, size[1] as u32), rgb: std::sync::Arc::new(rgba.chunks_exact(4).flat_map(|c| [c[0], c[1], c[2]]).collect()) })
    }
}

/// The bytes of a base64 text (RFC 4648), or `None` when it is not one.
fn unbase64(s: &str) -> Option<Vec<u8>> {
    let v = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let s = s.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for q in s.chunks(4) {
        let mut n = 0u32;
        for &c in q {
            n = n << 6 | v(c)? as u32;
        }
        match q.len() {
            4 => out.extend(&n.to_be_bytes()[1..]),
            3 => out.extend(&(n << 6).to_be_bytes()[1..3]),
            2 => out.push((n >> 4) as u8),
            _ => return None,
        }
    }
    Some(out)
}

#[derive(Debug, Clone, PartialEq)]
pub enum Iterate {
    /// One page per sample.
    Sample,
    /// One page per distinct value of an FCS keyword; the page's iterator layers show all samples with that value.
    Keyword(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayoutDoc {
    pub name: String,
    pub a4: bool,
    pub landscape: bool,
    pub tiles: Vec<Tile>,
    pub texts: Vec<TextBox>,
    /// Pasted pictures; plots and texts lie over them.
    pub pictures: Vec<Picture>,
    pub iterate: Iterate,
    /// Samples the batch runs over, by name; empty = every loaded sample.
    pub samples: Vec<String>,
    next_id: u32,
}

impl LayoutDoc {
    pub fn new(name: &str) -> LayoutDoc {
        LayoutDoc { name: name.to_string(), a4: false, landscape: true, tiles: vec![], texts: vec![], pictures: vec![], iterate: Iterate::Sample, samples: vec![], next_id: 1 }
    }

    pub fn page(&self) -> PageSetup {
        let mut p = if self.a4 { PageSetup::a4(self.landscape) } else { PageSetup::letter(self.landscape) };
        p.margin = 0.0;
        p
    }

    fn id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id - 1
    }

    /// A new tile centred on `at`, kept on the page.
    pub fn add_tile(&mut self, at: (f32, f32), w: f32, h: f32) -> u32 {
        let id = self.id();
        let p = self.page();
        let (x, y) = ((at.0 - w / 2.0).clamp(0.0, (p.width - w).max(0.0)), (at.1 - h / 2.0).clamp(0.0, (p.height - h).max(0.0)));
        self.tiles.push(Tile::new(id, x, y, w, h));
        id
    }

    pub fn add_text(&mut self, at: (f32, f32), text: &str) -> u32 {
        let id = self.id();
        self.texts.push(TextBox { id, x: at.0, y: at.1, text: text.to_string(), size: 12.0, bold: false, italic: false });
        id
    }

    /// Put a picture in the middle of the page at its own size, made smaller when it is larger than the page.
    pub fn add_picture(&mut self, px: (u32, u32), rgb: Vec<u8>, size: (f32, f32)) -> u32 {
        let id = self.id();
        let p = self.page();
        let k = (0.9 * p.width / size.0.max(1.0)).min(0.9 * p.height / size.1.max(1.0)).min(1.0);
        let (w, h) = ((size.0 * k).max(4.0), (size.1 * k).max(4.0));
        // a second one does not hide the first
        let off = 14.0 * (self.pictures.len() % 8) as f32;
        let (x, y) = (((p.width - w) / 2.0 + off).min((p.width - w).max(0.0)), ((p.height - h) / 2.0 + off).min((p.height - h).max(0.0)));
        self.pictures.push(Picture { id, x, y, w, h, px, rgb: std::sync::Arc::new(rgb) });
        id
    }

    pub fn remove_picture(&mut self, id: u32) -> bool {
        let n = self.pictures.len();
        self.pictures.retain(|t| t.id != id);
        self.pictures.len() != n
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty() && self.texts.is_empty() && self.pictures.is_empty()
    }

    pub fn tile(&self, id: u32) -> Option<&Tile> {
        self.tiles.iter().find(|t| t.id == id)
    }

    pub fn tile_mut(&mut self, id: u32) -> Option<&mut Tile> {
        self.tiles.iter_mut().find(|t| t.id == id)
    }

    pub fn remove_tile(&mut self, id: u32) -> bool {
        let n = self.tiles.len();
        self.tiles.retain(|t| t.id != id);
        self.tiles.len() != n
    }

    pub fn remove_text(&mut self, id: u32) -> bool {
        let n = self.texts.len();
        self.texts.retain(|t| t.id != id);
        self.texts.len() != n
    }

    /// The topmost tile under a page point (later tiles are drawn on top).
    pub fn tile_at(&self, p: (f32, f32)) -> Option<u32> {
        self.tiles.iter().rev().find(|t| t.contains(p)).map(|t| t.id)
    }

    /// Move a tile by `(dx, dy)`, keeping it on the page.
    pub fn move_tile(&mut self, id: u32, dx: f32, dy: f32) {
        let p = self.page();
        if let Some(t) = self.tile_mut(id) {
            t.x = (t.x + dx).clamp(0.0, (p.width - t.w).max(0.0));
            t.y = (t.y + dy).clamp(0.0, (p.height - t.h).max(0.0));
        }
    }

    /// Resize from the bottom-right corner, keeping at least [`MIN_TILE`] and staying on the page.
    pub fn resize_tile(&mut self, id: u32, dw: f32, dh: f32) {
        let p = self.page();
        if let Some(t) = self.tile_mut(id) {
            t.w = (t.w + dw).clamp(MIN_TILE, (p.width - t.x).max(MIN_TILE));
            t.h = (t.h + dh).clamp(MIN_TILE, (p.height - t.y).max(MIN_TILE));
        }
    }

    /// Bring a tile to the front.
    pub fn raise(&mut self, id: u32) {
        if let Some(i) = self.tiles.iter().position(|t| t.id == id) {
            let t = self.tiles.remove(i);
            self.tiles.push(t);
        }
    }

    // ---- snapping ------------------------------------------------------------------------------------------------

    /// Where tile `id` lands when dragged to `(x, y)` (its top-left, page points): each axis snaps when one of the
    /// tile's edges or its centre comes within `tol` of a page edge, the page centre, or an edge or centre of another
    /// tile, as slide editors do. Returns the position (kept on the page) and the guides to draw (the lines snapped
    /// to). Snapping uses the unsnapped drag position, so a tile can always be pulled past a guide.
    pub fn snap_tile(&self, id: u32, x: f32, y: f32, tol: f32) -> ((f32, f32), Vec<Guide>) {
        let Some(t) = self.tile(id) else { return ((x, y), vec![]) };
        let p = self.page();
        let others: Vec<&Tile> = self.tiles.iter().filter(|o| o.id != id).collect();
        let xs: Vec<f32> = [0.0, p.width / 2.0, p.width].into_iter().chain(others.iter().flat_map(|o| [o.x, o.x + o.w / 2.0, o.x + o.w])).collect();
        let ys: Vec<f32> = [0.0, p.height / 2.0, p.height].into_iter().chain(others.iter().flat_map(|o| [o.y, o.y + o.h / 2.0, o.y + o.h])).collect();
        // the best line for one axis: (shift to apply, line), nearest first
        let best = |start: f32, size: f32, lines: &[f32]| -> Option<(f32, f32)> {
            let mut out: Option<(f32, f32)> = None;
            for edge in [start, start + size / 2.0, start + size] {
                for &l in lines {
                    let d = l - edge;
                    if d.abs() <= tol && out.map_or(true, |(s, _)| d.abs() < s.abs()) {
                        out = Some((d, l));
                    }
                }
            }
            out
        };
        let mut guides = Vec::new();
        let (mut nx, mut ny) = (x, y);
        if let Some((d, l)) = best(x, t.w, &xs) {
            nx += d;
            guides.push(Guide { vertical: true, at: l });
        }
        if let Some((d, l)) = best(y, t.h, &ys) {
            ny += d;
            guides.push(Guide { vertical: false, at: l });
        }
        ((nx.clamp(0.0, (p.width - t.w).max(0.0)), ny.clamp(0.0, (p.height - t.h).max(0.0))), guides)
    }

    // ---- JSON ------------------------------------------------------------------------------------------------

    pub fn to_json(&self) -> Json {
        let j = self.outline();
        if self.pictures.is_empty() { j } else { j.with("pictures", Json::Arr(self.pictures.iter().map(Picture::to_json).collect())) }
    }

    /// The layout without its pictures' pixels: enough to see that it changed.
    pub fn outline(&self) -> Json {
        let tiles: Vec<Json> = self.tiles.iter().map(tile_json).collect();
        let texts: Vec<Json> = self
            .texts
            .iter()
            .map(|t| Json::obj().with("id", Json::num(t.id as f64)).with("x", Json::num(t.x as f64)).with("y", Json::num(t.y as f64)).with("text", Json::Str(t.text.clone())).with("size", Json::num(t.size as f64)).with("bold", Json::Bool(t.bold)).with("italic", Json::Bool(t.italic)))
            .collect();
        let iterate = match &self.iterate {
            Iterate::Sample => Json::Str("sample".into()),
            Iterate::Keyword(k) => Json::obj().with("keyword", Json::Str(k.clone())),
        };
        Json::obj()
            .with("name", Json::Str(self.name.clone()))
            .with("a4", Json::Bool(self.a4))
            .with("landscape", Json::Bool(self.landscape))
            .with("tiles", Json::Arr(tiles))
            .with("texts", Json::Arr(texts))
            .with("iterate", iterate)
            .with("samples", Json::Arr(self.samples.iter().map(|s| Json::Str(s.clone())).collect()))
            .with("next_id", Json::num(self.next_id as f64))
    }

    pub fn from_json(j: &Json) -> Result<LayoutDoc, String> {
        if !matches!(j, Json::Obj(_)) {
            return Err("layout: the saved layout is not an object".into());
        }
        let mut doc = LayoutDoc::new(j.get("name").and_then(Json::as_str).unwrap_or("Layout"));
        doc.a4 = j.get("a4").and_then(Json::as_bool).unwrap_or(false);
        doc.landscape = j.get("landscape").and_then(Json::as_bool).unwrap_or(true);
        doc.iterate = match j.get("iterate") {
            Some(Json::Str(s)) if s == "sample" => Iterate::Sample,
            Some(o @ Json::Obj(_)) => Iterate::Keyword(o.get("keyword").and_then(Json::as_str).ok_or("layout: iterate keyword is missing")?.to_string()),
            None => Iterate::Sample,
            Some(_) => return Err("layout: unknown 'iterate' setting".into()),
        };
        if let Some(a) = j.get("samples").and_then(Json::as_arr) {
            doc.samples = a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect();
        }
        for t in j.get("tiles").and_then(Json::as_arr).unwrap_or(&[]) {
            doc.tiles.push(tile_from_json(t)?);
        }
        for t in j.get("texts").and_then(Json::as_arr).unwrap_or(&[]) {
            let f = |k: &str| t.get(k).and_then(Json::as_f64).ok_or_else(|| format!("layout: text box is missing '{k}'"));
            doc.texts.push(TextBox { id: f("id")? as u32, x: f("x")? as f32, y: f("y")? as f32, text: t.get("text").and_then(Json::as_str).unwrap_or("").to_string(), size: f("size")? as f32, bold: t.get("bold").and_then(Json::as_bool).unwrap_or(false), italic: t.get("italic").and_then(Json::as_bool).unwrap_or(false) });
        }
        for p in j.get("pictures").and_then(Json::as_arr).unwrap_or(&[]) {
            doc.pictures.push(Picture::from_json(p)?);
        }
        let max_id = doc.tiles.iter().map(|t| t.id).chain(doc.texts.iter().map(|t| t.id)).chain(doc.pictures.iter().map(|t| t.id)).max().unwrap_or(0);
        doc.next_id = (j.get("next_id").and_then(Json::as_f64).unwrap_or(0.0) as u32).max(max_id + 1);
        Ok(doc)
    }
}

/// A snapping guide: a vertical line at page x = `at`, or a horizontal one at page y = `at`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Guide {
    pub vertical: bool,
    pub at: f32,
}

/// The editor's undo history: whole-document snapshots. `observe` is called once per frame with the document and
/// whether the user is between gestures (no drag held, no text field being typed in); a change becomes ONE step when
/// it settles, so a drag or a typed title is one undo step, not one per frame or per letter.
#[derive(Debug, Clone, Default)]
pub struct LayoutHistory {
    undo: Vec<LayoutDoc>,
    redo: Vec<LayoutDoc>,
    /// The document as of the last settled state.
    settled: Option<LayoutDoc>,
}

pub const LAYOUT_HISTORY: usize = 100;

impl LayoutHistory {
    pub fn observe(&mut self, doc: &LayoutDoc, between_gestures: bool) {
        if !between_gestures {
            return;
        }
        match &self.settled {
            None => self.settled = Some(doc.clone()),
            Some(s) if s != doc => {
                self.undo.push(s.clone());
                if self.undo.len() > LAYOUT_HISTORY {
                    self.undo.remove(0);
                }
                self.redo.clear();
                self.settled = Some(doc.clone());
            }
            Some(_) => {}
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Put the previous document back; false when there is nothing to undo.
    pub fn undo(&mut self, doc: &mut LayoutDoc) -> bool {
        let Some(prev) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(doc, prev.clone()));
        self.settled = Some(prev);
        true
    }

    pub fn redo(&mut self, doc: &mut LayoutDoc) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(doc, next.clone()));
        self.settled = Some(next);
        true
    }
}

/// Named layouts kept in the workspace (`"layouts"`: a list of layout documents, each with its name). Optional:
/// a workspace without the key has none, and an unreadable entry is reported and skipped, never fatal.
pub fn layouts_to_json(layouts: &[LayoutDoc]) -> Json {
    Json::Arr(layouts.iter().map(LayoutDoc::to_json).collect())
}

pub fn layouts_from_json(j: Option<&Json>) -> (Vec<LayoutDoc>, Vec<String>) {
    let (mut out, mut notes) = (Vec::new(), Vec::new());
    for (i, l) in j.and_then(Json::as_arr).unwrap_or(&[]).iter().enumerate() {
        match LayoutDoc::from_json(l) {
            Ok(d) => out.push(d),
            Err(e) => notes.push(format!("saved layout {} could not be read and was skipped: {e}", i + 1)),
        }
    }
    (out, notes)
}

/// Keep `doc` in the named list under its name: replaces a layout of the same name (case-insensitive), else adds it.
/// Returns whether one was replaced.
pub fn store_named(layouts: &mut Vec<LayoutDoc>, doc: &LayoutDoc) -> bool {
    match layouts.iter_mut().find(|l| l.name.eq_ignore_ascii_case(&doc.name)) {
        Some(l) => {
            *l = doc.clone();
            true
        }
        None => {
            layouts.push(doc.clone());
            false
        }
    }
}

fn kind_name(k: PlotKind) -> &'static str {
    k.key()
}

fn rgb_json(c: [u8; 3]) -> Json {
    Json::Arr(c.iter().map(|v| Json::num(*v as f64)).collect())
}

fn rgb_from(j: Option<&Json>, default: [u8; 3]) -> [u8; 3] {
    match j.and_then(Json::as_arr) {
        Some(a) if a.len() == 3 => {
            let v: Vec<f64> = a.iter().filter_map(Json::as_f64).collect();
            if v.len() == 3 { [v[0] as u8, v[1] as u8, v[2] as u8] } else { default }
        }
        _ => default,
    }
}

/// Every plot option, so a saved layout draws the same histogram and contour next time.
pub fn style_to_json(s: &PlotStyle) -> Json {
    Json::obj()
        .with("hist_y", Json::Str(s.hist_y.key().into()))
        .with("hist_style", Json::Str(s.hist_style.key().into()))
        .with("hist_smooth", Json::Bool(s.hist_smooth))
        .with("hist_bandwidth", Json::num(s.hist_bandwidth))
        .with("hist_fill", rgb_json(s.hist_fill))
        .with("hist_fill_alpha", Json::num(s.hist_fill_alpha as f64))
        .with("hist_line", rgb_json(s.hist_line))
        .with("smooth", Json::Bool(s.smooth))
        .with("smooth_strength", Json::num(s.smooth_strength as f64))
        .with("contour_levels", Json::num(s.contour_levels as f64))
        .with("contour_smooth", Json::Bool(s.contour_smooth))
        .with("contour_strength", Json::num(s.contour_strength as f64))
        .with("contour_color", rgb_json(s.contour_color))
        .with("outliers", Json::Bool(s.outliers))
        .with("outlier_size", Json::num(s.outlier_size as f64))
        .with("adjunct", Json::Bool(s.adjunct))
        .with("grid", Json::Bool(s.grid))
        .with("sci", Json::Bool(s.sci))
        .with("pseudo_levels", Json::num(s.pseudo_levels as f64))
        .with("pseudo_smooth", Json::Bool(s.pseudo_smooth))
        .with("pseudo_outliers", Json::Bool(s.pseudo_outliers))
        .with("large_dots", Json::Bool(s.large_dots))
        .with("num_dots", Json::num(s.num_dots as f64))
        .with("hist_ymax", Json::num(s.hist_ymax))
}

/// Read the options back; anything missing keeps its default, an unknown name is an error.
pub fn style_from_json(j: &Json) -> Result<PlotStyle, String> {
    let d = PlotStyle::default();
    let num = |k: &str, default: f64| j.get(k).and_then(Json::as_f64).unwrap_or(default);
    let flag = |k: &str, default: bool| j.get(k).and_then(Json::as_bool).unwrap_or(default);
    let hist_y = match j.get("hist_y").and_then(Json::as_str) {
        Some(k) => HistY::from_key(k).ok_or_else(|| format!("layout: unknown histogram Y axis '{k}'"))?,
        None => d.hist_y,
    };
    let hist_style = match j.get("hist_style").and_then(Json::as_str) {
        Some(k) => HistStyle::from_key(k).ok_or_else(|| format!("layout: unknown histogram style '{k}'"))?,
        None => d.hist_style,
    };
    Ok(PlotStyle {
        hist_y,
        hist_style,
        hist_smooth: flag("hist_smooth", d.hist_smooth),
        hist_bandwidth: num("hist_bandwidth", d.hist_bandwidth),
        hist_fill: rgb_from(j.get("hist_fill"), d.hist_fill),
        hist_fill_alpha: num("hist_fill_alpha", d.hist_fill_alpha as f64).clamp(0.0, 255.0) as u8,
        hist_line: rgb_from(j.get("hist_line"), d.hist_line),
        smooth: flag("smooth", d.smooth),
        smooth_strength: num("smooth_strength", d.smooth_strength as f64).max(0.0) as usize,
        contour_levels: num("contour_levels", d.contour_levels as f64).max(0.0) as usize,
        contour_smooth: flag("contour_smooth", d.contour_smooth),
        contour_strength: num("contour_strength", d.contour_strength as f64).max(0.0) as usize,
        contour_color: rgb_from(j.get("contour_color"), d.contour_color),
        outliers: flag("outliers", d.outliers),
        outlier_size: num("outlier_size", d.outlier_size as f64).max(0.0) as usize,
        adjunct: flag("adjunct", d.adjunct),
        grid: flag("grid", d.grid),
        sci: flag("sci", d.sci),
        pseudo_levels: num("pseudo_levels", d.pseudo_levels as f64).max(0.0) as usize,
        pseudo_smooth: flag("pseudo_smooth", d.pseudo_smooth),
        pseudo_outliers: flag("pseudo_outliers", d.pseudo_outliers),
        large_dots: flag("large_dots", d.large_dots),
        num_dots: num("num_dots", d.num_dots as f64).max(0.0) as usize,
        hist_ymax: num("hist_ymax", d.hist_ymax).max(0.0),
    }
    .clamped())
}

fn tile_json(t: &Tile) -> Json {
    let layers: Vec<Json> = t.layers.iter().map(|l| Json::obj().with("sample", Json::Str(l.sample.clone())).with("control", Json::Bool(l.role == LayerRole::Control)).with("color", Json::num(l.color as f64))).collect();
    let view = match &t.view {
        ViewMode::Lock => Json::Str("lock".into()),
        ViewMode::Fixed(r) => Json::Arr(vec![Json::num(r.x0), Json::num(r.x1), Json::num(r.y0), Json::num(r.y1)]),
    };
    let mut o = Json::obj()
        .with("id", Json::num(t.id as f64))
        .with("x", Json::num(t.x as f64))
        .with("y", Json::num(t.y as f64))
        .with("w", Json::num(t.w as f64))
        .with("h", Json::num(t.h as f64))
        .with("population", Json::Arr(t.population.iter().map(|p| Json::Str(p.clone())).collect()))
        .with("x_chan", Json::Str(t.x_chan.clone()))
        .with("y_chan", Json::Str(t.y_chan.clone()))
        .with("kind", Json::Str(kind_name(t.kind).into()))
        .with("style", style_to_json(&t.style))
        .with("view", view)
        .with("layers", Json::Arr(layers))
        .with("show_gates", Json::Bool(t.show_gates))
        .with("show_fmo", Json::Bool(t.show_fmo))
        .with("legend", Json::Bool(t.legend))
        .with("title", Json::Str(t.title.clone()));
    if let Some(s) = &t.x_scale {
        o = o.with("x_scale", Json::Str(s.to_text()));
    }
    if let Some(s) = &t.y_scale {
        o = o.with("y_scale", Json::Str(s.to_text()));
    }
    o
}

fn tile_from_json(j: &Json) -> Result<Tile, String> {
    let f = |k: &str| j.get(k).and_then(Json::as_f64).ok_or_else(|| format!("layout: tile is missing '{k}'"));
    let mut t = Tile::new(f("id")? as u32, f("x")? as f32, f("y")? as f32, f("w")? as f32, f("h")? as f32);
    t.population = j.get("population").and_then(Json::as_arr).map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default();
    t.x_chan = j.get("x_chan").and_then(Json::as_str).unwrap_or("").to_string();
    t.y_chan = j.get("y_chan").and_then(Json::as_str).unwrap_or("").to_string();
    let kind = j.get("kind").and_then(Json::as_str).unwrap_or("pseudocolor");
    t.kind = PlotKind::from_key(kind).ok_or_else(|| format!("layout: unknown plot type '{kind}'"))?;
    if let Some(sj) = j.get("style") {
        t.style = style_from_json(sj)?;
    }
    let scale = |k: &str| -> Result<Option<ScaleSpec>, String> {
        match j.get(k).and_then(Json::as_str) {
            Some(s) => ScaleSpec::parse(s).map(|(sp, _)| Some(sp)),
            None => Ok(None),
        }
    };
    t.x_scale = scale("x_scale")?;
    t.y_scale = scale("y_scale")?;
    t.view = match j.get("view") {
        Some(Json::Str(s)) if s == "lock" => ViewMode::Lock,
        Some(Json::Arr(a)) if a.len() == 4 => {
            let v: Vec<f64> = a.iter().filter_map(Json::as_f64).collect();
            if v.len() != 4 {
                return Err("layout: a fixed view needs four numbers".into());
            }
            ViewMode::Fixed(Range { x0: v[0], x1: v[1], y0: v[2], y1: v[3] })
        }
        None => ViewMode::Lock,
        Some(_) => return Err("layout: unknown view setting".into()),
    };
    for l in j.get("layers").and_then(Json::as_arr).unwrap_or(&[]) {
        t.layers.push(Layer { sample: l.get("sample").and_then(Json::as_str).ok_or("layout: a layer has no sample")?.to_string(), role: if l.get("control").and_then(Json::as_bool).unwrap_or(false) { LayerRole::Control } else { LayerRole::Iterator }, color: l.get("color").and_then(Json::as_f64).unwrap_or(0.0) as usize });
    }
    t.show_gates = j.get("show_gates").and_then(Json::as_bool).unwrap_or(true);
    t.show_fmo = j.get("show_fmo").and_then(Json::as_bool).unwrap_or(true);
    t.legend = j.get("legend").and_then(Json::as_bool).unwrap_or(true);
    t.title = j.get("title").and_then(Json::as_str).unwrap_or("").to_string();
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> LayoutDoc {
        let mut d = LayoutDoc::new("Panel 1");
        let a = d.add_tile((200.0, 150.0), 220.0, 200.0);
        let t = d.tile_mut(a).unwrap();
        t.population = vec!["Lymphocytes".into(), "CD3+".into()];
        t.x_chan = "CD4-A".into();
        t.y_chan = "CD8-A".into();
        t.x_scale = Some(ScaleSpec::Arcsinh { cofactor: 150.0 });
        t.view = ViewMode::Fixed(Range { x0: -1.0, x1: 8.0, y0: -1.0, y1: 8.0 });
        t.kind = PlotKind::Contour;
        t.style = PlotStyle { contour_levels: 14, contour_strength: 5, outliers: true, outlier_size: 2, hist_y: HistY::Count, hist_style: HistStyle::Bars, hist_bandwidth: 0.25, adjunct: true, contour_color: [200, 30, 30], pseudo_levels: 40, pseudo_smooth: true, pseudo_outliers: false, large_dots: true, num_dots: 500, sci: true, hist_ymax: 800.0, grid: false, ..PlotStyle::default() };
        t.add_layer("a.fcs", LayerRole::Iterator);
        t.add_layer("ctrl.fcs", LayerRole::Control);
        d.add_text((20.0, 20.0), "[File_Name] — [Page]");
        d.iterate = Iterate::Keyword("$FIL".into());
        d.samples = vec!["a.fcs".into(), "b.fcs".into()];
        d.a4 = true;
        d
    }

    #[test]
    fn a_document_survives_json_exactly() {
        let d = doc();
        let text = d.to_json().write();
        let back = LayoutDoc::from_json(&Json::parse(&text).unwrap()).unwrap();
        assert_eq!(back, d);
        // ids keep counting from where they were
        let mut back = back;
        let id = back.add_tile((300.0, 300.0), 100.0, 100.0);
        assert!(back.tiles.iter().filter(|t| t.id == id).count() == 1 && id > 2);
    }

    #[test]
    fn every_plot_kind_and_option_survives_json_and_bad_names_are_refused() {
        for k in PlotKind::ALL {
            assert_eq!(PlotKind::from_key(k.key()), Some(k));
            let mut t = Tile::new(1, 0.0, 0.0, 100.0, 100.0);
            t.kind = k;
            let back = tile_from_json(&tile_json(&t)).unwrap();
            assert_eq!(back.kind, k);
        }
        let s = PlotStyle { contour_levels: 99, outlier_size: 40, hist_bandwidth: 7.0, smooth_strength: 0, ..PlotStyle::default() };
        let back = style_from_json(&style_to_json(&s)).unwrap();
        assert_eq!((back.contour_levels, back.outlier_size, back.hist_bandwidth, back.smooth_strength), (30, 6, 1.0, 1), "out-of-range values are brought into range on load");
        let bad = Json::parse(r#"{"hist_y":"logarithmic"}"#).unwrap();
        assert!(style_from_json(&bad).unwrap_err().contains("histogram Y axis"));
        assert_eq!(style_from_json(&Json::obj()).unwrap(), PlotStyle::default(), "a file without style options gets the defaults");
    }

    #[test]
    fn damaged_documents_are_refused_with_a_reason() {
        let mut j = doc().to_json();
        if let Json::Obj(o) = &mut j {
            o.insert("iterate".into(), Json::Num(3.0));
        }
        assert!(LayoutDoc::from_json(&j).unwrap_err().contains("iterate"));
        let bad = Json::parse(r#"{"name":"x","tiles":[{"id":1,"x":0,"y":0,"w":100,"h":100,"kind":"scatter3d"}]}"#).unwrap();
        assert!(LayoutDoc::from_json(&bad).unwrap_err().contains("unknown plot type"));
        let missing = Json::parse(r#"{"tiles":[{"id":1}]}"#).unwrap();
        assert!(LayoutDoc::from_json(&missing).unwrap_err().contains("missing 'x'"));
        assert!(LayoutDoc::from_json(&Json::Num(1.0)).unwrap_err().contains("not an object"));
        // an empty object is an empty layout, not an error
        assert!(LayoutDoc::from_json(&Json::obj()).unwrap().tiles.is_empty());
    }

    #[test]
    fn overlays_take_new_colours_and_duplicates_are_refused() {
        let mut t = Tile::new(1, 0.0, 0.0, 200.0, 200.0);
        assert!(t.add_layer("a", LayerRole::Iterator));
        assert!(t.add_layer("b", LayerRole::Iterator));
        assert!(!t.add_layer("a", LayerRole::Control), "the same sample twice is not an overlay");
        assert_eq!(t.layers.iter().map(|l| l.color).collect::<Vec<_>>(), vec![0, 1]);
        assert!(t.set_control(1, true) && t.layers[1].role == LayerRole::Control);
        assert!(t.set_control(1, false) && t.layers[1].role == LayerRole::Iterator);
        assert!(!t.set_control(5, true));
    }

    #[test]
    fn tiles_move_and_resize_but_stay_on_the_page() {
        let mut d = LayoutDoc::new("p");
        d.landscape = true; // 792 x 612
        let id = d.add_tile((100.0, 100.0), 200.0, 150.0);
        d.move_tile(id, -500.0, -500.0);
        assert_eq!((d.tile(id).unwrap().x, d.tile(id).unwrap().y), (0.0, 0.0));
        d.move_tile(id, 5000.0, 5000.0);
        assert_eq!((d.tile(id).unwrap().x, d.tile(id).unwrap().y), (792.0 - 200.0, 612.0 - 150.0));
        d.resize_tile(id, -1000.0, -1000.0);
        assert_eq!((d.tile(id).unwrap().w, d.tile(id).unwrap().h), (MIN_TILE, MIN_TILE), "never smaller than the minimum");
        d.resize_tile(id, 5000.0, 5000.0);
        let t = d.tile(id).unwrap();
        assert!(t.x + t.w <= 792.0 + 1e-3 && t.y + t.h <= 612.0 + 1e-3, "{t:?}");
        // a tile created near the edge is pulled onto the page
        let edge = d.add_tile((5.0, 5.0), 200.0, 200.0);
        assert_eq!((d.tile(edge).unwrap().x, d.tile(edge).unwrap().y), (0.0, 0.0));
    }

    #[test]
    fn the_topmost_tile_wins_a_hit_and_raise_changes_it() {
        let mut d = LayoutDoc::new("p");
        let a = d.add_tile((150.0, 150.0), 200.0, 200.0);
        let b = d.add_tile((200.0, 200.0), 200.0, 200.0);
        assert_eq!(d.tile_at((180.0, 180.0)), Some(b), "the later tile is on top where they overlap");
        d.raise(a);
        assert_eq!(d.tile_at((180.0, 180.0)), Some(a));
        assert_eq!(d.tile_at((700.0, 500.0)), None);
        assert!(d.remove_tile(a) && !d.remove_tile(a));
        assert_eq!(d.tile_at((180.0, 180.0)), Some(b));
    }

    #[test]
    fn a_dragged_tile_snaps_to_edges_and_centres_and_names_its_guides() {
        // letter landscape: 792 x 612
        let mut d = LayoutDoc::new("snap");
        let a = d.add_tile((150.0, 150.0), 200.0, 200.0); // x 50..250, y 50..250
        let b = d.add_tile((600.0, 450.0), 100.0, 100.0);
        // b's left edge 3 pt right of a's right edge: snaps flush, a vertical guide at 250
        let ((x, y), g) = d.snap_tile(b, 253.0, 400.0, 4.0);
        assert_eq!((x, y), (250.0, 400.0));
        assert_eq!(g, vec![Guide { vertical: true, at: 250.0 }]);
        // centre to the page centre (396, 306) on both axes
        let ((x, y), g) = d.snap_tile(b, 344.0, 258.0, 4.0);
        assert_eq!((x, y), (346.0, 256.0));
        assert_eq!(g.len(), 2);
        // out of reach: no snap, no guide; and always kept on the page
        assert_eq!(d.snap_tile(b, 500.0, 400.0, 4.0), ((500.0, 400.0), vec![]));
        assert_eq!(d.snap_tile(a, -30.0, 900.0, 4.0).0, (0.0, 412.0));
    }

    #[test]
    fn layout_history_makes_one_step_per_settled_change_and_redoes() {
        let mut d = LayoutDoc::new("h");
        let mut h = LayoutHistory::default();
        h.observe(&d, true);
        let id = d.add_tile((200.0, 200.0), 200.0, 200.0);
        h.observe(&d, true);
        // a drag over several frames: one step when it settles
        for _ in 0..5 {
            d.move_tile(id, 10.0, 0.0);
            h.observe(&d, false);
        }
        h.observe(&d, true);
        assert_eq!(d.tile(id).unwrap().x, 150.0);
        assert!(h.undo(&mut d));
        assert_eq!(d.tile(id).unwrap().x, 100.0, "the whole drag is one step");
        assert!(h.undo(&mut d));
        assert!(d.tiles.is_empty());
        assert!(!h.undo(&mut d) && h.can_redo());
        h.observe(&d, true);
        assert!(h.redo(&mut d) && h.redo(&mut d));
        assert_eq!(d.tile(id).unwrap().x, 150.0);
        // a new change after undo drops the redo branch
        assert!(h.undo(&mut d));
        d.add_text((10.0, 10.0), "x");
        h.observe(&d, true);
        assert!(!h.can_redo());
    }

    #[test]
    fn named_layouts_round_trip_and_replace_by_name() {
        let mut list = Vec::new();
        let mut a = doc();
        assert!(!store_named(&mut list, &a));
        a.landscape = false;
        let mut b = LayoutDoc::new("Panel 2");
        b.add_text((5.0, 5.0), "[KEYWORD:$DATE]");
        assert!(!store_named(&mut list, &b));
        a.name = "panel 1".into();
        assert!(store_named(&mut list, &a), "same name, other case: replaced");
        assert_eq!(list.len(), 2);
        let (back, notes) = layouts_from_json(Some(&layouts_to_json(&list)));
        assert!(notes.is_empty());
        assert_eq!(back, list);
        // missing key: none; a bad entry is skipped with a note
        assert_eq!(layouts_from_json(None).0.len(), 0);
        let bad = Json::Arr(vec![Json::num(3.0), b.to_json()]);
        let (one, notes) = layouts_from_json(Some(&bad));
        assert_eq!((one.len(), notes.len()), (1, 1));
    }
}
