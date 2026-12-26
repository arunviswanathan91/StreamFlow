//! The StreamFLOW look: a light and a dark theme on neutral greys, chosen at run time, plus the few small
//! widgets the screens share. Colours are functions of the current theme (`theme::muted()` ...). Plot colours that
//! are data (gate red, series palettes) are constants and never change with the theme.

use eframe::egui::{self, Color32, Response, RichText, Rounding, Sense, Stroke, Ui, Vec2};
use std::sync::atomic::{AtomicU8, Ordering};

/// The chrome of a theme. Graph colours are not here.
pub struct Palette {
    /// Title bar, toolbars, module bar, status bar.
    pub chrome: Color32,
    /// Docked panels.
    pub panel: Color32,
    /// Behind the content of a screen.
    pub canvas: Color32,
    /// Buttons and inputs at rest.
    pub raised: Color32,
    pub hover: Color32,
    /// Rules and outlines.
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub accent: Color32,
    /// Selection fill and the one primary action of a screen.
    pub accent_dim: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub warn_bg: Color32,
    /// Field of the plots egui paints itself (analysis screens); the Workstation graphs are white in both themes.
    pub plot_field: Color32,
    pub plot_grid: Color32,
    pub plot_axis: Color32,
    pub dark: bool,
}

pub const DARK: Palette = Palette {
    chrome: Color32::from_rgb(0x1D, 0x1F, 0x22),
    panel: Color32::from_rgb(0x23, 0x25, 0x28),
    canvas: Color32::from_rgb(0x14, 0x15, 0x17),
    raised: Color32::from_rgb(0x2E, 0x31, 0x35),
    hover: Color32::from_rgb(0x3A, 0x3E, 0x44),
    line: Color32::from_rgb(0x3A, 0x3D, 0x42),
    text: Color32::from_rgb(0xE8, 0xEA, 0xED),
    muted: Color32::from_rgb(0xB0, 0xB6, 0xBD),
    faint: Color32::from_rgb(0x92, 0x99, 0xA1),
    accent: Color32::from_rgb(0x2C, 0xC3, 0xE3),
    accent_dim: Color32::from_rgb(0x0B, 0x4A, 0x5E),
    good: Color32::from_rgb(0x3F, 0xD0, 0x8A),
    warn: Color32::from_rgb(0xF2, 0xB1, 0x34),
    warn_bg: Color32::from_rgb(0x3A, 0x2F, 0x17),
    // the analysis plots keep exactly the field and furniture they had
    plot_field: Color32::from_rgb(0x0A, 0x16, 0x22),
    plot_grid: Color32::from_rgba_premultiplied(20, 20, 20, 20),
    plot_axis: Color32::from_gray(70),
    dark: true,
};

pub const LIGHT: Palette = Palette {
    chrome: Color32::from_rgb(0xEC, 0xEE, 0xF1),
    panel: Color32::from_rgb(0xF7, 0xF8, 0xF9),
    canvas: Color32::from_rgb(0xDF, 0xE2, 0xE6),
    raised: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    hover: Color32::from_rgb(0xE1, 0xE4, 0xE8),
    line: Color32::from_rgb(0xD2, 0xD6, 0xDB),
    text: Color32::from_rgb(0x1C, 0x1F, 0x23),
    muted: Color32::from_rgb(0x54, 0x5C, 0x66),
    // 4.6:1 or more on every light surface (canvas, chrome, panel, hover), still lighter than muted
    faint: Color32::from_rgb(0x5C, 0x64, 0x6E),
    accent: Color32::from_rgb(0x00, 0x79, 0x9A),
    accent_dim: Color32::from_rgb(0xBF, 0xE3, 0xEE),
    good: Color32::from_rgb(0x17, 0x80, 0x3D),
    warn: Color32::from_rgb(0x8A, 0x5A, 0x00),
    warn_bg: Color32::from_rgb(0xFB, 0xF0, 0xD9),
    // the user's choice: a white field in the light theme; the data keep their colours
    plot_field: Color32::WHITE,
    plot_grid: Color32::from_rgba_premultiplied(0, 0, 0, 22),
    plot_axis: Color32::from_gray(150),
    dark: false,
};

/// Gate outlines on plots: a data colour, the same in both themes.
pub const GATE_RED: Color32 = Color32::from_rgb(0xFF, 0x4D, 0x45);

/// The user's preference; `System` follows the operating system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    System,
    Light,
    Dark,
}

impl Choice {
    pub const ALL: [Choice; 3] = [Choice::System, Choice::Light, Choice::Dark];
    pub fn label(self) -> &'static str {
        match self {
            Choice::System => "Follow the system",
            Choice::Light => "Light",
            Choice::Dark => "Dark",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Choice::System => "system",
            Choice::Light => "light",
            Choice::Dark => "dark",
        }
    }
    fn parse(s: &str) -> Option<Choice> {
        Choice::ALL.into_iter().find(|c| c.key() == s.trim())
    }
}

// the theme in effect, read by every colour function: 0 = dark, 1 = light
#[cfg(not(test))]
static CURRENT: AtomicU8 = AtomicU8::new(0);
// tests run many apps on parallel threads: each keeps its own theme, so one test switching to light cannot be
// undone by another test's first frame in between
#[cfg(test)]
thread_local! {
    static CURRENT: AtomicU8 = const { AtomicU8::new(0) };
}

fn current() -> u8 {
    #[cfg(not(test))]
    return CURRENT.load(Ordering::Relaxed);
    #[cfg(test)]
    return CURRENT.with(|c| c.load(Ordering::Relaxed));
}

fn set_current(v: u8) {
    #[cfg(not(test))]
    CURRENT.store(v, Ordering::Relaxed);
    #[cfg(test)]
    CURRENT.with(|c| c.store(v, Ordering::Relaxed));
}

pub fn palette() -> &'static Palette {
    if current() == 1 {
        &LIGHT
    } else {
        &DARK
    }
}
pub fn is_dark() -> bool {
    palette().dark
}

// the colour roles the screens use
pub fn bg() -> Color32 {
    palette().canvas
}
pub fn panel() -> Color32 {
    palette().chrome
}
pub fn panel_2() -> Color32 {
    palette().panel
}
pub fn raised() -> Color32 {
    palette().raised
}
/// The field of an egui-painted plot.
pub fn input() -> Color32 {
    palette().plot_field
}
pub fn plot_grid() -> Color32 {
    palette().plot_grid
}
pub fn plot_axis() -> Color32 {
    palette().plot_axis
}
/// Lines and labels drawn ON an egui-painted plot (crosshairs, median bars, quadrant names): light on the dark
/// field exactly as before, dark on the light theme's white field.
pub fn plot_ink() -> Color32 {
    if is_dark() {
        Color32::from_gray(200)
    } else {
        Color32::from_gray(55)
    }
}
/// The same, fainter (loading arrows).
pub fn plot_ink_soft() -> Color32 {
    if is_dark() {
        Color32::from_rgba_unmultiplied(255, 255, 255, 60)
    } else {
        Color32::from_rgba_unmultiplied(0, 0, 0, 90)
    }
}
pub fn accent() -> Color32 {
    palette().accent
}
pub fn accent_dim() -> Color32 {
    palette().accent_dim
}
pub fn text() -> Color32 {
    palette().text
}
pub fn muted() -> Color32 {
    palette().muted
}
pub fn faint() -> Color32 {
    palette().faint
}
pub fn line() -> Color32 {
    palette().line
}
pub fn hover() -> Color32 {
    palette().hover
}
pub fn good() -> Color32 {
    palette().good
}
pub fn warn() -> Color32 {
    palette().warn
}
pub fn warn_bg() -> Color32 {
    palette().warn_bg
}

fn pref_path() -> Option<std::path::PathBuf> {
    super::plot_export::prefs_path().map(|p| p.with_file_name("theme.txt"))
}

/// The saved preference (System when none is saved).
pub fn load_choice() -> Choice {
    pref_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| Choice::parse(&s)).unwrap_or(Choice::System)
}

pub fn save_choice(c: Choice) -> Result<(), String> {
    let p = pref_path().ok_or("no place to keep the preference")?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(p, c.key()).map_err(|e| e.to_string())
}

/// Dark (true) or light for a preference, given what the system reports (unknown = dark, the app's look so far).
pub fn resolve(c: Choice, system: Option<egui::Theme>) -> bool {
    match c {
        Choice::Dark => true,
        Choice::Light => false,
        Choice::System => system != Some(egui::Theme::Light),
    }
}

/// Put the theme into effect: the colour functions and egui's own widget colours. Fonts are set once.
pub fn apply(ctx: &egui::Context, dark: bool) {
    if !ctx.data(|d| d.get_temp::<bool>(egui::Id::new("sf_fonts")).unwrap_or(false)) {
        add_symbol_font(ctx);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("sf_fonts"), true));
    }
    set_current(if dark { 0 } else { 1 });
    let p = palette();
    let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = p.canvas;
    v.window_fill = p.panel;
    v.extreme_bg_color = p.raised;
    v.faint_bg_color = if dark { Color32::from_rgb(0x27, 0x29, 0x2D) } else { Color32::from_rgb(0xF1, 0xF3, 0xF5) };
    v.code_bg_color = p.raised;
    v.override_text_color = Some(p.text);
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = p.accent_dim;
    v.selection.stroke = Stroke::new(1.0_f32, p.accent);
    v.window_stroke = Stroke::new(1.0_f32, p.line);
    v.window_rounding = Rounding::same(8.0);
    v.menu_rounding = Rounding::same(6.0);
    v.window_shadow = egui::epaint::Shadow { offset: egui::vec2(0.0, 6.0), blur: 20.0, spread: 0.0, color: Color32::from_black_alpha(if dark { 110 } else { 40 }) };
    v.popup_shadow = egui::epaint::Shadow { offset: egui::vec2(0.0, 4.0), blur: 12.0, spread: 0.0, color: Color32::from_black_alpha(if dark { 90 } else { 30 }) };
    let r = Rounding::same(4.0);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.rounding = r;
    }
    v.widgets.noninteractive.bg_fill = p.panel;
    v.widgets.noninteractive.weak_bg_fill = p.panel;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.line);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);
    v.widgets.inactive.bg_fill = p.raised;
    v.widgets.inactive.weak_bg_fill = p.raised;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.line);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text);
    v.widgets.hovered.bg_fill = p.hover;
    v.widgets.hovered.weak_bg_fill = p.hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.accent);
    v.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, p.text);
    v.widgets.active.bg_fill = p.accent_dim;
    v.widgets.active.weak_bg_fill = p.accent_dim;
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.accent);
    v.widgets.active.fg_stroke = Stroke::new(1.5_f32, p.text);
    v.widgets.open.bg_fill = p.raised;
    v.widgets.open.weak_bg_fill = p.hover;
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, p.line);
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, p.text);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
        s.spacing.button_padding = Vec2::new(10.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.window_margin = egui::Margin::same(12.0);
    });
}

/// Shortcuts as this computer writes them: Ctrl is the Command key on a Mac, where Alt is Option.
pub fn keys(s: &str) -> std::borrow::Cow<'_, str> {
    if cfg!(target_os = "macos") && (s.contains("Ctrl") || s.contains("Alt+")) {
        s.replace("Ctrl+click", "⌘ click").replace("Ctrl+", "⌘").replace("Alt+", "⌥").replace("⌘Shift+", "⇧⌘").into()
    } else {
        s.into()
    }
}

/// egui built-in fonts lack many of the symbols the interface uses (▦ ⇄ ✺ ⬠ …). Where the OS ships a symbol
/// font, add it as a FALLBACK so those glyphs render; without it the interface still works, with boxes for them.
fn add_symbol_font(ctx: &egui::Context) {
    let candidates = [r"C:\Windows\Fonts\seguisym.ttf", "/usr/share/fonts/truetype/noto/NotoSansSymbols2-Regular.ttf", "/System/Library/Fonts/Apple Symbols.ttf"];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert("symbols".into(), egui::FontData::from_owned(bytes));
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(fam).or_default().push("symbols".into());
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
}

/// A pill-shaped toggle button (selected = accent).
pub fn toggle(ui: &mut Ui, selected: bool, label: impl Into<String>) -> Response {
    let label: String = label.into();
    let (fill, color) = if selected { (accent(), if is_dark() { Color32::from_rgb(0x06, 0x22, 0x2E) } else { Color32::WHITE }) } else { (raised(), text()) };
    ui.add(egui::Button::new(RichText::new(label).color(color)).fill(fill).rounding(Rounding::same(14.0)))
}

/// How a status pill reads: a pale fill with ink of the same hue, always with a word (never colour alone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pill {
    Ok,
    Warn,
    Neutral,
}

/// A small status pill.
pub fn pill(ui: &mut Ui, kind: Pill, label: &str) -> Response {
    let (fill, ink) = match (kind, is_dark()) {
        (Pill::Ok, true) => (Color32::from_rgb(0x17, 0x3A, 0x26), Color32::from_rgb(0x6F, 0xDC, 0x9B)),
        (Pill::Ok, false) => (Color32::from_rgb(0xDC, 0xF3, 0xE5), Color32::from_rgb(0x17, 0x66, 0x3A)),
        (Pill::Warn, _) => (warn_bg(), warn()),
        (Pill::Neutral, _) => (hover(), muted()),
    };
    egui::Frame::none().fill(fill).rounding(Rounding::same(9.0)).inner_margin(egui::Margin::symmetric(7.0, 1.0)).show(ui, |ui| ui.label(RichText::new(label).size(11.0).color(ink))).response
}

/// Every drop-down of the app: a long selected value (a sample name) is cut with "…" at the space the row has,
/// never allowed to widen its panel. The full text is in the open list.
pub fn combo(id_salt: impl std::hash::Hash) -> egui::ComboBox {
    // the arrow always points down: egui turns it up near the window's lower edge, and a column of them then disagrees
    egui::ComboBox::from_id_salt(id_salt).truncate().icon(|ui: &Ui, rect: egui::Rect, v: &egui::style::WidgetVisuals, _open: bool, _: egui::AboveOrBelow| {
        let r = egui::Rect::from_center_size(rect.center(), Vec2::new(rect.width() * 0.7, rect.height() * 0.45));
        ui.painter().add(egui::Shape::convex_polygon(vec![r.left_top(), r.right_top(), r.center_bottom()], v.fg_stroke.color, Stroke::NONE));
    })
}

/// Lists of parameters longer than this get a search box (plan I4).
pub const SEARCH_FROM: usize = 9;

/// The search box at the top of a list of parameters (channels, markers, detectors): with 78 detectors and dozens of
/// image features a picker is unusable without one. Shown once the list has [`SEARCH_FROM`] entries or more; returns
/// the query, trimmed and lower-cased (empty = show everything). `focus` (for a drop-down that just opened) puts the
/// cursor in it when nothing else has the keyboard, so typing filters at once. The query is kept per list (`salt`).
pub fn param_search(ui: &mut Ui, salt: impl std::hash::Hash, n_items: usize, focus: bool) -> String {
    if n_items < SEARCH_FROM {
        return String::new();
    }
    let id = ui.id().with(("param_search", salt));
    let mut q: String = ui.data_mut(|d| d.get_temp::<String>(id).unwrap_or_default());
    let r = ui.add(egui::TextEdit::singleline(&mut q).hint_text("Search parameters").desired_width(ui.available_width().clamp(120.0, 260.0)));
    if focus && ui.memory(|m| m.focused().is_none()) {
        r.request_focus();
    }
    ui.data_mut(|d| d.insert_temp(id, q.clone()));
    q.trim().to_lowercase()
}

/// Does a parameter (its channel name, marker label, ...) match a [`param_search`] query? Every word of the query
/// must appear in one of the texts (any case).
pub fn param_matches(query: &str, texts: &[&str]) -> bool {
    if query.is_empty() {
        return true;
    }
    let hay: Vec<String> = texts.iter().map(|t| t.to_lowercase()).collect();
    query.split_whitespace().all(|w| hay.iter().any(|h| h.contains(w)))
}

/// `text` shortened in the MIDDLE to fit `max_w` points ("batch1_PBMC…live_bcells"): sample names differ at their
/// ends, so both are kept. Unchanged when it fits.
pub fn elide_middle(ui: &Ui, text: &str, font: &egui::FontId, max_w: f32) -> String {
    let width = |s: &str| ui.fonts(|f| f.layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE).size().x);
    if width(text) <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    // the most characters kept (half from each end) that still fit
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let (a, b) = (mid.div_ceil(2), mid / 2);
        let s: String = chars[..a].iter().chain(std::iter::once(&'…')).chain(chars[chars.len() - b..].iter()).collect();
        if width(&s) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let (a, b) = (lo.div_ceil(2), lo / 2);
    chars[..a].iter().chain(std::iter::once(&'…')).chain(chars[chars.len() - b..].iter()).collect()
}

/// Sample names reduced to the part that tells them apart: ".fcs" and the prefix and suffix that EVERY name shares
/// are dropped, cut at a separator (`_ - . space`) so no word is split. `batch1_PBMC_IC_flow_controls_A1_unstim_HC_1_
/// unmixed_live_bcells.fcs` among its batch reads `A1_unstim_HC_1`. A name left empty (or a single name) stays whole.
pub fn distinct_names(names: &[String]) -> Vec<String> {
    let clean: Vec<Vec<char>> = names.iter().map(|n| n.trim_end_matches(".fcs").trim_end_matches(".FCS").chars().collect()).collect();
    if clean.len() < 2 {
        return clean.iter().map(|c| c.iter().collect()).collect();
    }
    let sep = |c: char| matches!(c, '_' | '-' | '.' | ' ');
    let shortest = clean.iter().map(Vec::len).min().unwrap_or(0);
    let mut pre = (0..shortest).take_while(|&i| clean.iter().all(|c| c[i] == clean[0][i])).count();
    // back to just after a separator
    while pre > 0 && !sep(clean[0][pre - 1]) {
        pre -= 1;
    }
    let mut suf = (0..shortest - pre).take_while(|&i| clean.iter().all(|c| c[c.len() - 1 - i] == clean[0][clean[0].len() - 1 - i])).count();
    while suf > 0 && !sep(clean[0][clean[0].len() - suf]) {
        suf -= 1;
    }
    clean
        .iter()
        .map(|c| {
            let mid: String = c[pre..c.len() - suf].iter().collect();
            let mid = mid.trim_matches(sep).to_string();
            if mid.is_empty() { c.iter().collect() } else { mid }
        })
        .collect()
}

/// A small muted caption.
pub fn caption(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text.into()).size(11.0).color(muted()));
}

/// Section title inside a panel.
pub fn section(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(text.to_uppercase()).size(11.0).strong().color(muted()));
    ui.add_space(2.0);
}

/// Horizontal rule in the muted line colour.
pub fn rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, raised());
}

/// Where a panel was scrolled to: `want` is the place the user left it, `at` where egui could put it last frame.
#[derive(Clone, Copy, Default)]
struct Kept {
    want: Vec2,
    at: Vec2,
}

/// Shows a scroll area that keeps its place. egui cuts the offset down as soon as the content is shorter, even for one
/// frame (clusters that vanish while they are recomputed, a method with fewer settings), and leaves it there when the
/// content comes back. This remembers the place and returns to it, unless the user scrolled in between.
pub fn keep_scroll<R>(ui: &mut Ui, area: egui::ScrollArea, add: impl FnOnce(&mut Ui) -> R) -> egui::scroll_area::ScrollAreaOutput<R> {
    let out = area.show(ui, add);
    let key = out.id.with("kept");
    let kept: Kept = ui.data(|d| d.get_temp(key)).unwrap_or_default();
    let max = (out.content_size - out.inner_rect.size()).max(Vec2::ZERO);
    let mut state = out.state;
    let mut now = Kept { want: state.offset, at: state.offset };
    for d in 0..2 {
        // egui moved it, not the user: it sits at the end of content that is too short, or where it was left there
        let cut = kept.want[d] > kept.at[d] + 0.5 && (state.offset[d] - kept.at[d]).abs() < 0.5;
        let cut_now = kept.want[d] > max[d] + 0.5 && (state.offset[d] - max[d]).abs() < 0.5;
        if cut || cut_now {
            now.want[d] = kept.want[d];
            now.at[d] = kept.want[d].min(max[d]);
        }
    }
    if (now.at - state.offset).length() > 0.5 {
        state.offset = now.at;
        state.store(ui.ctx(), out.id);
        ui.ctx().request_repaint();
    }
    ui.data_mut(|d| d.insert_temp(key, now));
    out
}

/// The scrolling body of a panel: vertical, as large as the panel, and it keeps its place.
pub fn panel_scroll<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> egui::scroll_area::ScrollAreaOutput<R> {
    keep_scroll(ui, egui::ScrollArea::vertical().auto_shrink([false, false]), add)
}
