//! The Layout Editor: a page canvas where samples are dragged from a list to make plot tiles, dropped onto an
//! existing tile to overlay them, moved and resized, and run as a batch (one page per sample or per keyword group).

use super::layout_view::paint_figure;
use super::{theme, App};
use crate::density::PlotKind;
use crate::figure::{to_pdf, Figure, Item};
use crate::layout_doc::{store_named, Guide, Iterate, LayerRole, LayoutDoc, Tile, ViewMode, MIN_TILE, PALETTE};
use crate::layout_render::{render_batch, render_page};
use crate::stats_table::pop_label;
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, TextureOptions};
use sf_gating::GateTree;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sel {
    Tile(u32),
    Text(u32),
    Picture(u32),
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    sel: Sel,
    resize: bool,
    /// The tile's top-left when the drag started (page points) and where the pointer was pressed: a moved tile is
    /// placed from the whole drag so far, never frame by frame, so it can be pulled past a guide it snapped to.
    origin: (f32, f32),
    press: Pos2,
}

/// How near (page points) a dragged tile's edge or centre must come to a page or tile edge or centre to snap to it.
pub const SNAP_PT: f32 = 4.0;

/// What the name field of the editor's bar is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Naming {
    SaveAs,
    Rename,
}

pub struct State {
    pub doc: LayoutDoc,
    pub selected: Option<Sel>,
    fig: Option<(u64, Figure)>,
    textures: Vec<TextureHandle>,
    /// The page as drawn on screen: its rectangle and the points-to-pixels scale (for hit-testing and tests).
    pub canvas: Option<(Rect, f32)>,
    /// Where each sample row of the list was drawn (drag sources).
    pub sample_rows: Vec<(String, Rect)>,
    drag: Option<Drag>,
    ctx_tile: Option<u32>,
    /// What could not be drawn in the editor view or the last batch.
    pub notes: Vec<String>,
    /// The pages of the last batch run, and the one being previewed (`None` = the editor view).
    pub batch: Vec<Figure>,
    pub preview: Option<usize>,
    batch_textures: Vec<Vec<TextureHandle>>,
    /// Undo history of the document (Ctrl+Z / Ctrl+Y while the editor is shown).
    pub history: crate::layout_doc::LayoutHistory,
    /// Named layouts kept with the workspace; the page shows `doc`, which is one of them when its name is listed.
    pub named: Vec<LayoutDoc>,
    /// The lines a tile being dragged has snapped to (drawn as dashed guides while the drag lasts).
    pub guides: Vec<Guide>,
    /// The name field of the bar, open for Save as… or Rename…, with what has been typed.
    pub naming: Option<(Naming, String)>,
    /// The name field was just opened: it takes the keyboard once.
    name_focus: bool,
    /// Where the bar's controls were drawn and whether each was enabled (for the tests).
    pub bar: Vec<(&'static str, Rect, bool)>,
}

impl Default for State {
    fn default() -> Self {
        State { doc: LayoutDoc::new("Layout"), selected: None, fig: None, textures: vec![], canvas: None, sample_rows: vec![], drag: None, ctx_tile: None, notes: vec![], batch: vec![], preview: None, batch_textures: vec![], history: Default::default(), named: vec![], guides: vec![], naming: None, name_focus: false, bar: vec![] }
    }
}

fn hash_of<T: std::hash::Hash>(t: T) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    t.hash(&mut h);
    h.finish()
}

fn collect_images(items: &[Item], out: &mut Vec<(u32, u32, Vec<u8>)>) {
    for i in items {
        match i {
            Item::Image { px_w, px_h, rgb, .. } => out.push((*px_w, *px_h, rgb.clone())),
            Item::Pixels { px_w, px_h, rgba, .. } => out.push((*px_w, *px_h, rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect())),
            Item::Clip { items, .. } => collect_images(items, out),
            _ => {}
        }
    }
}

fn textures_for(ctx: &egui::Context, fig: &Figure, tag: &str) -> Vec<TextureHandle> {
    let mut imgs = Vec::new();
    collect_images(&fig.items, &mut imgs);
    imgs.into_iter().enumerate().map(|(k, (w, h, rgb))| super::picture::texture(ctx, format!("{tag}{k}"), egui::ColorImage::from_rgb([w as usize, h as usize], &rgb), TextureOptions::NEAREST)).collect()
}

impl App {
    // ---- editing operations (also used by the tests) ------------------------------------------------------------

    /// A sample was dropped at a page point: onto a tile it becomes an overlay layer, elsewhere a new tile.
    pub fn editor_drop(&mut self, sample: &str, at: (f32, f32)) {
        let template: Option<Tile> = match self.lay.ed.selected {
            Some(Sel::Tile(id)) => self.lay.ed.doc.tile(id).cloned(),
            _ => self.lay.ed.doc.tiles.last().cloned(),
        };
        let doc = &mut self.lay.ed.doc;
        if let Some(id) = doc.tile_at(at) {
            let added = doc.tile_mut(id).map_or(false, |t| t.add_layer(sample, LayerRole::Iterator));
            self.lay.ed.selected = Some(Sel::Tile(id));
            self.status = if added { format!("Added {} to the tile as an overlay.", sample.trim_end_matches(".fcs")) } else { format!("{} is already on that tile.", sample.trim_end_matches(".fcs")) };
            return;
        }
        let id = doc.add_tile(at, 240.0, 210.0);
        if let Some(t) = doc.tile_mut(id) {
            if let Some(src) = template {
                // a new tile starts like the last one: same population, axes and style
                t.population = src.population;
                t.x_chan = src.x_chan;
                t.y_chan = src.y_chan;
                t.kind = src.kind;
                t.x_scale = src.x_scale;
                t.y_scale = src.y_scale;
                t.title = src.title;
            }
            t.add_layer(sample, LayerRole::Iterator);
        }
        self.lay.ed.selected = Some(Sel::Tile(id));
        self.status = format!("New tile for {}. Drag another sample onto it to overlay.", sample.trim_end_matches(".fcs"));
    }

    pub fn editor_delete_selected(&mut self) {
        match self.lay.ed.selected.take() {
            Some(Sel::Tile(id)) => {
                self.lay.ed.doc.remove_tile(id);
            }
            Some(Sel::Text(id)) => {
                self.lay.ed.doc.remove_text(id);
            }
            Some(Sel::Picture(id)) => {
                self.lay.ed.doc.remove_picture(id);
            }
            None => {}
        }
    }

    // ---- undo, named layouts -------------------------------------------------------------------------------------

    /// The Layout editor is the screen in front: Ctrl+Z / Ctrl+Y and Edit ▸ Undo / Redo go to the layout's own history,
    /// not to the gating of a sample.
    pub fn layout_editor_active(&self) -> bool {
        self.module == super::Module::Layout && self.lay.tab == super::layout_view::LayTab::Editor
    }

    /// Undo (`redo` false) or redo one settled change of the layout; false when there was nothing to take back.
    pub fn editor_undo(&mut self, redo: bool) -> bool {
        let ed = &mut self.lay.ed;
        let done = if redo { ed.history.redo(&mut ed.doc) } else { ed.history.undo(&mut ed.doc) };
        if !done {
            self.status = format!("Layout: nothing to {}.", if redo { "redo" } else { "undo" });
            return false;
        }
        // a selection of something the step removed would point at nothing
        let keep = match ed.selected {
            Some(Sel::Tile(id)) => ed.doc.tile(id).is_some(),
            Some(Sel::Text(id)) => ed.doc.texts.iter().any(|t| t.id == id),
            Some(Sel::Picture(id)) => ed.doc.pictures.iter().any(|t| t.id == id),
            None => true,
        };
        if !keep {
            ed.selected = None;
        }
        ed.guides.clear();
        self.status = format!("Layout: {}.", if redo { "redone" } else { "undone" });
        true
    }

    /// The named layout the page shows, if it is one.
    fn shown_named(&self) -> Option<usize> {
        let name = &self.lay.ed.doc.name;
        self.lay.ed.named.iter().position(|l| l.name.eq_ignore_ascii_case(name))
    }

    /// Keep the page as a named layout (replacing one of the same name) and go on editing it under that name.
    pub fn layout_save_as(&mut self, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Layout: give the layout a name.".into());
        }
        // another named layout is never overwritten from here (the list has no undo); the shown one may be updated
        let own = self.shown_named();
        if self.lay.ed.named.iter().enumerate().any(|(i, l)| Some(i) != own && l.name.eq_ignore_ascii_case(name)) {
            return Err(format!("Layout: there is already a layout named \"{name}\": choose another name, or show that one to change it."));
        }
        self.lay.ed.doc.name = name.to_string();
        let replaced = store_named(&mut self.lay.ed.named, &self.lay.ed.doc);
        self.status = if replaced { format!("Layout: \"{name}\" saved with the workspace, replacing its earlier copy.") } else { format!("Layout: saved as \"{name}\" with the workspace.") };
        Ok(())
    }

    /// Rename the layout on the page (and its named copy, when it has one).
    pub fn layout_rename(&mut self, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Layout: give the layout a name.".into());
        }
        let own = self.shown_named();
        if self.lay.ed.named.iter().enumerate().any(|(i, l)| Some(i) != own && l.name.eq_ignore_ascii_case(name)) {
            return Err(format!("Layout: there is already a layout named \"{name}\"."));
        }
        let old = std::mem::replace(&mut self.lay.ed.doc.name, name.to_string());
        if let Some(i) = own {
            self.lay.ed.named[i].name = name.to_string();
        }
        self.status = format!("Layout: \"{old}\" renamed to \"{name}\".");
        Ok(())
    }

    /// Show another named layout. The one on the page keeps its changes under its name when it is a named layout;
    /// one that is not is left, and Ctrl+Z brings it back (the switch is one undo step).
    pub fn layout_switch(&mut self, name: &str) -> bool {
        let Some(next) = self.lay.ed.named.iter().find(|l| l.name.eq_ignore_ascii_case(name)).cloned() else { return false };
        if next.name.eq_ignore_ascii_case(&self.lay.ed.doc.name) {
            return true;
        }
        let kept = match self.shown_named() {
            Some(i) => {
                self.lay.ed.named[i] = self.lay.ed.doc.clone();
                true
            }
            None => false,
        };
        let unsaved = !kept && !self.lay.ed.doc.is_empty();
        let ed = &mut self.lay.ed;
        ed.doc = next;
        ed.selected = None;
        ed.guides.clear();
        ed.batch.clear();
        ed.batch_textures.clear();
        ed.preview = None;
        ed.notes.clear();
        self.status = format!("Layout: showing \"{}\".{}", self.lay.ed.doc.name, if unsaved { " The layout that was on the page was not a named layout: Ctrl+Z brings it back." } else { "" });
        true
    }

    /// Take the page's layout out of the named layouts. The page keeps showing it; Save as… keeps it again.
    pub fn layout_delete(&mut self) -> Result<(), String> {
        let i = self.shown_named().ok_or_else(|| format!("Layout: \"{}\" is not a named layout.", self.lay.ed.doc.name))?;
        let gone = self.lay.ed.named.remove(i);
        self.status = format!("Layout: deleted the named layout \"{}\". The page still shows it; Save as… keeps it again.", gone.name);
        Ok(())
    }

    /// The named layouts for the workspace file, with the page's current state written into its own entry.
    pub(super) fn named_layouts_for_save(&self) -> Vec<LayoutDoc> {
        let mut out = self.lay.ed.named.clone();
        if self.shown_named().is_some() {
            store_named(&mut out, &self.lay.ed.doc);
        }
        out
    }

    /// The editor's part of the Layout bar: Undo / Redo, and the Layout picker with Save as…, Rename… and Delete.
    pub(super) fn editor_bar(&mut self, ui: &mut egui::Ui) {
        let mut bar = Vec::new();
        ui.add_space(6.0);
        ui.separator();
        let (can_undo, can_redo) = (self.lay.ed.history.can_undo(), self.lay.ed.history.can_redo());
        let r = ui.add_enabled_ui(can_undo, |ui| super::icons::button(ui, super::icons::Icon::Undo, 26.0, false, "Undo the last change to the layout (Ctrl+Z)")).inner;
        bar.push(("undo", r.rect, can_undo));
        if r.clicked() {
            self.editor_undo(false);
        }
        let r = ui.add_enabled_ui(can_redo, |ui| super::icons::button(ui, super::icons::Icon::Redo, 26.0, false, "Redo (Ctrl+Y)")).inner;
        bar.push(("redo", r.rect, can_redo));
        if r.clicked() {
            self.editor_undo(true);
        }
        ui.separator();
        ui.label(RichText::new("Layout").color(theme::muted()));
        if let Some((what, mut text)) = self.lay.ed.naming.take() {
            // the name field replaces the picker until it is saved or cancelled
            let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(170.0).hint_text(if what == Naming::SaveAs { "Name of the new layout" } else { "New name" }));
            bar.push(("name", r.rect, true));
            if std::mem::take(&mut self.lay.ed.name_focus) {
                r.request_focus();
            }
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
            let ok = ui.add_enabled(!text.trim().is_empty(), egui::Button::new(if what == Naming::SaveAs { "Save" } else { "Rename" }).small());
            bar.push(("name_ok", ok.rect, !text.trim().is_empty()));
            let cancel = ui.add(egui::Button::new("Cancel").small());
            bar.push(("name_cancel", cancel.rect, true));
            if (ok.clicked() || enter) && !text.trim().is_empty() {
                let done = if what == Naming::SaveAs { self.layout_save_as(&text) } else { self.layout_rename(&text) };
                if let Err(e) = done {
                    self.fail(e);
                    self.lay.ed.naming = Some((what, text));
                }
            } else if !(cancel.clicked() || escape) {
                self.lay.ed.naming = Some((what, text));
            }
        } else {
            let shown = self.lay.ed.doc.name.clone();
            let saved = self.shown_named().is_some();
            let names: Vec<String> = self.lay.ed.named.iter().map(|l| l.name.clone()).collect();
            let mut pick: Option<String> = None;
            let r = theme::combo("led_named")
                .width(170.0)
                .selected_text(if saved { RichText::new(&shown) } else { RichText::new(&shown).italics() })
                .show_ui(ui, |ui| {
                    if !saved {
                        ui.add_enabled(false, egui::SelectableLabel::new(true, RichText::new(format!("{shown} (not saved)")).italics()));
                    }
                    if names.is_empty() {
                        ui.label(RichText::new("No named layouts yet: Save as… keeps this one.").size(11.0).color(theme::muted()));
                    }
                    for n in &names {
                        if ui.selectable_label(n.eq_ignore_ascii_case(&shown), n).clicked() {
                            pick = Some(n.clone());
                        }
                    }
                })
                .response
                .on_hover_text(if saved { "Named layouts are kept with the workspace. Pick one to show it; the one on the page keeps its changes." } else { "This layout is not saved as a named layout yet: Save as… keeps it with the workspace." });
            bar.push(("named", r.rect, true));
            if let Some(n) = pick {
                self.layout_switch(&n);
            }
            let r = ui.add(egui::Button::new("Save as…").small()).on_hover_text("Keep this layout under a name, with the workspace");
            bar.push(("save_as", r.rect, true));
            if r.clicked() {
                self.lay.ed.naming = Some((Naming::SaveAs, String::new()));
                self.lay.ed.name_focus = true;
            }
            let r = ui.add(egui::Button::new("Rename…").small());
            bar.push(("rename", r.rect, true));
            if r.clicked() {
                self.lay.ed.naming = Some((Naming::Rename, shown.clone()));
                self.lay.ed.name_focus = true;
            }
            let r = ui.add_enabled(saved, egui::Button::new("Delete").small()).on_hover_text("Take this layout out of the named layouts (the page keeps showing it)").on_disabled_hover_text("This layout is not a named layout");
            bar.push(("delete", r.rect, saved));
            if r.clicked() {
                if let Err(e) = self.layout_delete() {
                    self.fail(e);
                }
            }
        }
        self.lay.ed.bar = bar;
    }

    /// The fields of what is selected: a plot's sample and population, its place and size on the page (in % of the
    /// page, "(snapped)" when it lines up with a page or tile edge or centre), or a text box's text and place.
    fn selection_summary(&mut self, ui: &mut egui::Ui) {
        let doc = &self.lay.ed.doc;
        let p = doc.page();
        let pct = |v: f32, of: f32| format!("{:.0} %", 100.0 * v / of);
        let rows: Vec<(&str, String)> = match self.lay.ed.selected {
            Some(Sel::Tile(id)) => {
                let Some(t) = doc.tile(id) else { return theme::caption(ui, "Select a plot or text on the page to edit it.") };
                let names: Vec<String> = self.session.samples().iter().map(|s| s.name.clone()).collect();
                let short = super::cross_view::short_all(&names);
                let sample = t.layers.first().map(|l| names.iter().position(|n| *n == l.sample).map_or_else(|| l.sample.trim_end_matches(".fcs").to_string(), |i| short[i].clone())).unwrap_or_else(|| "no sample".into());
                let more = if t.layers.len() > 1 { format!(" (+{} overlaid)", t.layers.len() - 1) } else { String::new() };
                let snapped = !doc.snap_tile(id, t.x, t.y, 0.01).1.is_empty();
                vec![
                    ("Plot", format!("{sample}{more} · {}", pop_label(&t.population))),
                    ("Position", format!("x {} · y {}{}", pct(t.x, p.width), pct(t.y, p.height), if snapped { " (snapped)" } else { "" })),
                    ("Size", format!("{} × {}", pct(t.w, p.width), pct(t.h, p.height))),
                ]
            }
            Some(Sel::Text(id)) => {
                let Some(t) = doc.texts.iter().find(|t| t.id == id) else { return theme::caption(ui, "Select a plot or text on the page to edit it.") };
                vec![("Text", t.text.lines().next().unwrap_or("").to_string()), ("Position", format!("x {} · y {}", pct(t.x, p.width), pct(t.y, p.height)))]
            }
            Some(Sel::Picture(id)) => {
                let Some(t) = doc.pictures.iter().find(|t| t.id == id) else { return };
                vec![
                    ("Picture", format!("{} × {} px, {:.0} dpi here", t.px.0, t.px.1, 72.0 * t.px.0 as f32 / t.w)),
                    ("Position", format!("x {} · y {}", pct(t.x, p.width), pct(t.y, p.height))),
                    ("Size", format!("{} × {}", pct(t.w, p.width), pct(t.h, p.height))),
                ]
            }
            None => return,
        };
        theme::section(ui, "Selection");
        egui::Grid::new("led_selection").num_columns(2).spacing([14.0, 4.0]).show(ui, |ui| {
            for (k, v) in rows {
                ui.label(RichText::new(k).color(theme::muted()));
                let mono = k == "Position" || k == "Size";
                ui.add(egui::Label::new(if mono { RichText::new(v).monospace() } else { RichText::new(v) }).wrap());
                ui.end_row();
            }
        });
    }

    /// Render every page of the batch and keep them for preview and saving.
    pub fn editor_run_batch(&mut self, ctx: Option<&egui::Context>) -> Result<usize, String> {
        let (pages, notes) = render_batch(&mut self.session, &self.lay.ed.doc)?;
        let n = pages.len();
        self.lay.ed.batch_textures = match ctx {
            Some(c) => pages.iter().enumerate().map(|(i, p)| textures_for(c, p, &format!("batch{i}_"))).collect(),
            None => vec![],
        };
        self.lay.ed.batch = pages;
        self.lay.ed.notes = notes;
        self.status = format!("Batch: {n} page(s){}.", if self.lay.ed.notes.is_empty() { String::new() } else { format!(", {} problem(s) listed", self.lay.ed.notes.len()) });
        Ok(n)
    }

    pub fn write_batch_pdf(&self, path: &std::path::Path) -> Result<(), String> {
        if self.lay.ed.batch.is_empty() {
            return Err("run the batch first".into());
        }
        std::fs::write(path, to_pdf(&self.lay.ed.batch, &self.lay.ed.doc.name)).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// A ready-made layout for demonstrations and the command line: a histogram of the first fluorescence channel
    /// with the first sample iterating over an "unstained" control, a two-channel plot, and a title with tokens.
    pub fn demo_layout(&mut self, keyword: Option<String>) {
        self.lay.tab = super::layout_view::LayTab::Editor;
        self.set_module(super::Module::Layout);
        let names: Vec<String> = self.session.samples().iter().map(|s| s.name.clone()).collect();
        let Some(first) = names.first().cloned() else { return };
        let control = names.iter().find(|n| n.to_lowercase().contains("unstained")).cloned();
        let chans = self.session.sample(0).channels.clone();
        let fluor: Vec<String> = chans.iter().filter(|c| !sf_core::paramclass::is_scatter(c) && c.as_str() != "Time" && !c.ends_with("-W") && !c.ends_with("-H") && !c.starts_with("Comp-") && !c.starts_with("Unmix-")).cloned().collect();
        let doc = &mut self.lay.ed.doc;
        *doc = LayoutDoc::new("Demo layout");
        let a = doc.add_tile((230.0, 270.0), 330.0, 300.0);
        if let Some(t) = doc.tile_mut(a) {
            t.x_chan = fluor.first().cloned().unwrap_or_default();
            t.kind = PlotKind::Histogram;
            t.add_layer(&first, LayerRole::Iterator);
            if let Some(c) = &control {
                t.add_layer(c, LayerRole::Control);
            }
        }
        let b = doc.add_tile((590.0, 270.0), 330.0, 300.0);
        if let Some(t) = doc.tile_mut(b) {
            t.x_chan = fluor.first().cloned().unwrap_or_default();
            t.y_chan = fluor.get(1).cloned().unwrap_or_default();
            t.add_layer(&first, LayerRole::Iterator);
        }
        doc.add_text((36.0, 26.0), "[File_Name] \u{2014} [Keyword]  (page [Page] of [Pages])");
        if let Some(t) = doc.texts.last_mut() {
            t.size = 15.0;
            t.bold = true;
        }
        if let Some(k) = keyword {
            doc.iterate = Iterate::Keyword(k);
        }
        self.lay.ed.selected = Some(Sel::Tile(a));
    }

    // ---- screen --------------------------------------------------------------------------------------------------

    pub(super) fn editor_screen(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.dock(ui, super::docks::Side::Left, 330.0, |app, ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| app.editor_panel(ui, ctx));
        });
        });
        egui::CentralPanel::default().frame(egui::Frame::none().inner_margin(egui::Margin::same(10.0))).show_inside(ui, |ui| self.editor_canvas(ui, ctx));
    }

    fn editor_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(RichText::new("Layout editor").strong().size(16.0));
        theme::caption(ui, "Drag a sample onto the page to make a plot. Drop another sample on a plot to overlay it. Right-click a plot to set a layer as a control.");
        ui.horizontal(|ui| {
            if ui.button("+ Text").clicked() {
                let id = self.lay.ed.doc.add_text((30.0, 24.0), "[File_Name]");
                self.lay.ed.selected = Some(Sel::Text(id));
            }
            if ui.button("Paste picture").on_hover_text("A plot copied anywhere in StreamFLOW, or a picture from another program (Ctrl+V)").clicked() {
                self.editor_paste();
            }
            if ui.add_enabled(self.lay.ed.selected.is_some(), egui::Button::new("Delete")).on_hover_text("Delete key").clicked() {
                self.editor_delete_selected();
            }
        });
        theme::section(ui, "Samples (drag onto the page)");
        let mut rows = Vec::new();
        let names: Vec<String> = self.session.samples().iter().map(|s| s.name.clone()).collect();
        let labels = super::cross_view::short_all(&names);
        egui::ScrollArea::vertical().id_salt("led_samples").max_height(180.0).show(ui, |ui| {
            for (n, l) in names.iter().zip(&labels) {
                let r = ui.add(egui::Label::new(RichText::new(format!("⠿  {l}")).size(12.5)).sense(Sense::drag()));
                r.dnd_set_drag_payload(n.clone());
                rows.push((n.clone(), r.rect));
            }
        });
        self.lay.ed.sample_rows = rows;
        // a label that follows the pointer while dragging
        if egui::DragAndDrop::has_payload_of_type::<String>(ctx) {
            if let (Some(p), Some(n)) = (ctx.pointer_latest_pos(), egui::DragAndDrop::payload::<String>(ctx)) {
                ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("led_ghost"))).text(p + egui::vec2(12.0, 10.0), egui::Align2::LEFT_TOP, n.trim_end_matches(".fcs"), egui::FontId::proportional(12.0), Color32::WHITE);
            }
        }
        self.selection_summary(ui);
        match self.lay.ed.selected {
            Some(Sel::Tile(id)) => self.tile_properties(ui, id),
            Some(Sel::Text(id)) => self.text_properties(ui, id),
            Some(Sel::Picture(_)) => {}
            None => theme::caption(ui, "Select a plot, text or picture on the page to edit it."),
        }
        theme::section(ui, "Page and batch");
        let doc = &mut self.lay.ed.doc;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut doc.a4, false, "Letter");
            ui.selectable_value(&mut doc.a4, true, "A4");
            ui.checkbox(&mut doc.landscape, "Landscape");
        });
        let by_kw = matches!(doc.iterate, Iterate::Keyword(_));
        ui.horizontal(|ui| {
            if ui.selectable_label(!by_kw, "One page per sample").clicked() {
                doc.iterate = Iterate::Sample;
            }
            if ui.selectable_label(by_kw, "One page per keyword value").clicked() && !by_kw {
                doc.iterate = Iterate::Keyword("$FIL".into());
            }
        });
        if let Iterate::Keyword(k) = &mut doc.iterate {
            let keys: Vec<String> = {
                let mut v: Vec<String> = self.session.samples().first().map(|s| s.keywords.keys().cloned().collect()).unwrap_or_default();
                v.sort();
                v
            };
            ui.horizontal(|ui| {
                ui.label("Keyword");
                ui.add(egui::TextEdit::singleline(k).desired_width(110.0));
                super::theme::combo("led_kw").width(24.0).selected_text("▾").show_ui(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        for key in &keys {
                            if ui.selectable_label(key == k, key).clicked() {
                                *k = key.clone();
                            }
                        }
                    });
                });
            });
            theme::caption(ui, "Each page overlays all samples that share the keyword's value.");
        }
        let n_all = self.session.samples().len();
        ui.horizontal(|ui| {
            let every = self.lay.ed.doc.samples.is_empty();
            ui.label(if every { format!("Batch over all {n_all} samples") } else { format!("Batch over {} chosen samples", self.lay.ed.doc.samples.len()) });
            if ui.small_button("All").clicked() {
                self.lay.ed.doc.samples.clear();
            }
        });
        egui::ScrollArea::vertical().id_salt("led_batch_samples").max_height(100.0).show(ui, |ui| {
            for n in &names {
                let mut on = self.lay.ed.doc.samples.is_empty() || self.lay.ed.doc.samples.contains(n);
                let was = on;
                ui.checkbox(&mut on, n.trim_end_matches(".fcs"));
                if on != was {
                    if self.lay.ed.doc.samples.is_empty() {
                        self.lay.ed.doc.samples = names.clone();
                    }
                    if on {
                        self.lay.ed.doc.samples.push(n.clone());
                        self.lay.ed.doc.samples.dedup();
                    } else {
                        self.lay.ed.doc.samples.retain(|x| x != n);
                    }
                }
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.add(egui::Button::new(RichText::new("Run batch").strong()).fill(theme::accent_dim())).clicked() {
                if let Err(e) = self.editor_run_batch(Some(ctx)) {
                    self.fail(e);
                } else {
                    self.lay.ed.preview = Some(0);
                }
            }
            let have = !self.lay.ed.batch.is_empty();
            if ui.add_enabled(have, egui::Button::new("Save PDF…")).clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name(format!("{}.pdf", self.lay.ed.doc.name)).save_file() {
                    self.status = match self.write_batch_pdf(&p) {
                        Ok(()) => format!("Saved {} page(s) to {}.", self.lay.ed.batch.len(), p.display()),
                        Err(e) => format!("Could not save: {e}"),
                    };
                }
            }
        });
        let (pages, cur) = (std::mem::take(&mut self.lay.ed.batch), self.lay.ed.preview.unwrap_or(0));
        let stem = self.lay.ed.doc.name.clone();
        self.page_image_row(ui, &pages, cur, &stem);
        self.lay.ed.batch = pages;
        if !self.lay.ed.notes.is_empty() {
            ui.label(RichText::new(format!("{} problem(s):", self.lay.ed.notes.len())).color(theme::warn()).size(12.0));
            egui::ScrollArea::vertical().id_salt("led_notes").max_height(110.0).show(ui, |ui| {
                for n in &self.lay.ed.notes {
                    theme::caption(ui, n.clone());
                }
            });
        }
    }

    fn text_properties(&mut self, ui: &mut egui::Ui, id: u32) {
        theme::section(ui, "Text");
        if let Some(t) = self.lay.ed.doc.texts.iter_mut().find(|t| t.id == id) {
            ui.add(egui::TextEdit::multiline(&mut t.text).desired_rows(2).desired_width(290.0));
            ui.horizontal(|ui| {
                ui.label("Size");
                ui.add(egui::DragValue::new(&mut t.size).range(6.0..=48.0));
                ui.checkbox(&mut t.bold, "Bold");
                ui.checkbox(&mut t.italic, "Italic");
            });
            theme::caption(ui, "Tokens: [File_Name] [Keyword] [Group_Size] [Population] [Page] [Pages] [KEYWORD:name] (any FCS keyword, e.g. [KEYWORD:$DATE])");
        }
    }

    fn tile_properties(&mut self, ui: &mut egui::Ui, id: u32) {
        let Some(tile) = self.lay.ed.doc.tile(id).cloned() else { return };
        let first = tile.layers.iter().find_map(|l| self.session.samples().iter().position(|s| s.name == l.sample)).unwrap_or(0);
        if self.session.samples().is_empty() {
            return;
        }
        let chans = self.session.sample(first).channels.clone();
        let paths: Vec<Vec<String>> = self.session.tree(first).self_and_descendants(GateTree::ROOT).unwrap_or_default().into_iter().skip(1).filter_map(|n| self.session.tree(first).path(n).ok()).collect();
        theme::section(ui, "Plot");
        let mut t = tile.clone();
        super::theme::combo("led_pop").width(280.0).selected_text(format!("Population: {}", pop_label(&t.population))).show_ui(ui, |ui| {
            if ui.selectable_label(t.population.is_empty(), "All Events").clicked() {
                t.population.clear();
            }
            for p in paths {
                if ui.selectable_label(t.population == p, p.join(" ▸ ")).clicked() {
                    t.population = p;
                }
            }
        });
        let shown = |c: &str, fallback: &str| if c.is_empty() { fallback.to_string() } else { c.to_string() };
        for (id_s, label, which) in [("led_x", "X", 0), ("led_y", "Y", 1)] {
            ui.horizontal(|ui| {
                ui.label(label);
                let cur = if which == 0 { shown(&t.x_chan, "FSC-A") } else { shown(&t.y_chan, "SSC-A") };
                super::theme::combo(id_s).width(150.0).selected_text(cur.clone()).show_ui(ui, |ui| {
                    let q = super::theme::param_search(ui, "layout_chan", chans.len(), true);
                    for c in chans.iter().filter(|c| super::theme::param_matches(&q, &[c.as_str()])) {
                        if ui.selectable_label(*c == cur, c.as_str()).clicked() {
                            if which == 0 {
                                t.x_chan = c.clone();
                                t.x_scale = None;
                            } else {
                                t.y_chan = c.clone();
                                t.y_scale = None;
                            }
                        }
                    }
                });
            });
        }
        super::theme::combo("led_kind").width(190.0).selected_text(format!("Plot type: {}", t.kind.label())).show_ui(ui, |ui| {
            for k in PlotKind::ALL {
                ui.selectable_value(&mut t.kind, k, k.label());
            }
        });
        egui::CollapsingHeader::new("Plot style").default_open(false).show(ui, |ui| {
            super::plot_style_ui::plot_style_controls(ui, t.kind, &mut t.style, "led_style");
        });
        let mut lock = t.view == ViewMode::Lock;
        if ui.checkbox(&mut lock, "Same view on every page").on_hover_text("Locks the axes to the union of everything the batch shows, so pages are comparable").changed() {
            t.view = if lock { ViewMode::Lock } else { ViewMode::Fixed(crate::density::Range { x0: 0.0, x1: 262_144.0, y0: 0.0, y1: 262_144.0 }) };
        }
        ui.horizontal(|ui| {
            ui.checkbox(&mut t.show_gates, "Gates");
            ui.checkbox(&mut t.show_fmo, "FMO");
            ui.checkbox(&mut t.legend, "Legend");
        });
        ui.label(RichText::new("Title").size(11.5).color(theme::muted()));
        ui.add(egui::TextEdit::singleline(&mut t.title).desired_width(290.0));
        theme::section(ui, "Layers");
        let mut remove: Option<usize> = None;
        for (i, l) in t.layers.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                let c = PALETTE[l.color % PALETTE.len()];
                ui.label(RichText::new("■").color(Color32::from_rgb(c[0], c[1], c[2])));
                let name = l.sample.trim_end_matches(".fcs").to_string();
                ui.label(if l.role == LayerRole::Control { RichText::new(name).italics() } else { RichText::new(name) });
                let control = l.role == LayerRole::Control;
                if ui.small_button(if control { "control" } else { "iterates" }).on_hover_text("A control stays the same on every page; an iterating layer is replaced by each page's sample").clicked() {
                    l.role = if control { LayerRole::Iterator } else { LayerRole::Control };
                }
                if ui.small_button("✕").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            t.layers.remove(i);
        }
        if t != tile {
            if let Some(slot) = self.lay.ed.doc.tile_mut(id) {
                *slot = t;
            }
        }
    }

    fn editor_canvas(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // a batch page being previewed replaces the editor view
        if let Some(i) = self.lay.ed.preview.filter(|i| *i < self.lay.ed.batch.len()) {
            ui.horizontal(|ui| {
                if ui.add_enabled(i > 0, egui::Button::new("◀")).clicked() {
                    self.lay.ed.preview = Some(i - 1);
                }
                ui.label(format!("Batch page {} of {}", i + 1, self.lay.ed.batch.len()));
                if ui.add_enabled(i + 1 < self.lay.ed.batch.len(), egui::Button::new("▶")).clicked() {
                    self.lay.ed.preview = Some(i + 1);
                }
                if ui.button("Back to editing").clicked() {
                    self.lay.ed.preview = None;
                }
            });
            let fig = self.lay.ed.batch[i].clone();
            let avail = ui.available_size();
            let scale = (avail.x / fig.width).min((avail.y - 6.0).max(100.0) / fig.height);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(fig.width * scale, fig.height * scale), Sense::hover());
            let tex = self.lay.ed.batch_textures.get(i).cloned().unwrap_or_default();
            paint_figure(&ui.painter_at(rect), rect, &fig, &tex);
            super::picture::mark(ui, "layout page", format!("{} page {}", self.lay.ed.doc.name, i + 1), rect, 0, super::picture::What::Made(std::sync::Arc::new(move |_| fig.clone())), false);
            return;
        }
        // the editor view: the document as the first page would be drawn, refreshed when anything changes
        let key = hash_of((self.lay.ed.doc.outline().write(), self.lay.ed.doc.pictures.iter().map(|p| (p.id, [p.x, p.y, p.w, p.h].map(f32::to_bits), std::sync::Arc::as_ptr(&p.rgb) as usize)).collect::<Vec<_>>(), (0..self.session.samples().len()).map(|i| self.session.version(i)).sum::<u64>(), format!("{:?}", self.session.fmo_all())));
        if self.lay.ed.fig.as_ref().map_or(true, |(k, _)| *k != key) {
            let (fig, notes) = render_page(&mut self.session, &self.lay.ed.doc, None, &HashMap::new(), 1, 1);
            self.lay.ed.textures = textures_for(ctx, &fig, "editor");
            self.lay.ed.fig = Some((key, fig));
            if self.lay.ed.batch.is_empty() {
                self.lay.ed.notes = notes;
            }
        }
        let fig = self.lay.ed.fig.as_ref().map(|(_, f)| f.clone()).unwrap();
        let avail = ui.available_size();
        let scale = (avail.x / fig.width).min((avail.y - 6.0).max(100.0) / fig.height);
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(fig.width * scale, fig.height * scale), Sense::click_and_drag());
        self.lay.ed.canvas = Some((rect, scale));
        let tex = self.lay.ed.textures.clone();
        paint_figure(&ui.painter_at(rect), rect, &fig, &tex);
        let painter = ui.painter_at(rect);
        let to_page = |p: Pos2| ((p.x - rect.left()) / scale, (p.y - rect.top()) / scale);
        let to_screen = |x: f32, y: f32| Pos2::new(rect.left() + x * scale, rect.top() + y * scale);
        let doc_tiles: Vec<Tile> = self.lay.ed.doc.tiles.clone();
        // selection frame and resize handle
        if let Some(Sel::Tile(id)) = self.lay.ed.selected {
            if let Some(t) = doc_tiles.iter().find(|t| t.id == id) {
                // on whole physical pixels, so the frame and the handle are sharp at any display scale
                let ppp = ctx.pixels_per_point();
                let w_px = (1.5 * ppp).round().max(1.0);
                let (a, b) = (to_screen(t.x, t.y), to_screen(t.x + t.w, t.y + t.h));
                let r = Rect::from_min_max(Pos2::new(on_pixels(a.x, ppp, w_px), on_pixels(a.y, ppp, w_px)), Pos2::new(on_pixels(b.x, ppp, w_px), on_pixels(b.y, ppp, w_px)));
                painter.rect_stroke(r, 0.0, Stroke::new(w_px / ppp, theme::accent()));
                let side = (9.0 * ppp).round() / ppp;
                let corner = Pos2::new(((b.x - side / 2.0) * ppp).round() / ppp, ((b.y - side / 2.0) * ppp).round() / ppp);
                painter.rect_filled(Rect::from_min_size(corner, egui::vec2(side, side)), 1.0, theme::accent());
            }
        }
        if let Some(Sel::Picture(id)) = self.lay.ed.selected {
            if let Some(t) = self.lay.ed.doc.pictures.iter().find(|t| t.id == id) {
                painter.rect_stroke(Rect::from_min_max(to_screen(t.x, t.y), to_screen(t.x + t.w, t.y + t.h)), 0.0, Stroke::new(1.5_f32, theme::accent()));
                painter.rect_filled(Rect::from_center_size(to_screen(t.x + t.w, t.y + t.h) - egui::vec2(4.5, 4.5), egui::vec2(9.0, 9.0)), 1.0, theme::accent());
            }
        }
        if let Some(Sel::Text(id)) = self.lay.ed.selected {
            if let Some(t) = self.lay.ed.doc.texts.iter().find(|t| t.id == id) {
                let w = crate::figure::text_width(&t.text, t.size, t.bold).max(20.0);
                painter.rect_stroke(Rect::from_min_size(to_screen(t.x, t.y), egui::vec2(w * scale, t.size * 1.2 * scale)).expand(2.0), 0.0, Stroke::new(1.2_f32, theme::accent()));
            }
        }
        // dropping a sample: highlight the tile it would join, or the page it would create a tile on
        if resp.dnd_hover_payload::<String>().is_some() {
            if let Some(p) = ui.input(|i| i.pointer.hover_pos()) {
                let at = to_page(p);
                match self.lay.ed.doc.tile_at(at).and_then(|id| doc_tiles.iter().find(|t| t.id == id)) {
                    Some(t) => painter.rect_stroke(Rect::from_min_size(to_screen(t.x, t.y), egui::vec2(t.w * scale, t.h * scale)), 0.0, Stroke::new(3.0_f32, Color32::from_rgb(40, 120, 255))),
                    None => painter.rect_stroke(rect.shrink(1.0), 0.0, Stroke::new(2.0_f32, Color32::from_rgb(40, 120, 255))),
                };
            }
        }
        if let Some(name) = resp.dnd_release_payload::<String>() {
            if let Some(p) = ui.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos())) {
                self.editor_drop(&name, to_page(p));
            }
        }
        // select, move, resize
        if resp.drag_started() {
            if let Some(o) = ui.input(|i| i.pointer.press_origin()) {
                let at = to_page(o);
                let origin_of = |s: Sel| match s {
                    Sel::Tile(id) => doc_tiles.iter().find(|t| t.id == id).map_or((0.0, 0.0), |t| (t.x, t.y)),
                    Sel::Text(_) | Sel::Picture(_) => (0.0, 0.0),
                };
                let handle = match self.lay.ed.selected {
                    Some(Sel::Tile(id)) => doc_tiles.iter().find(|t| t.id == id).filter(|t| (to_screen(t.x + t.w, t.y + t.h) - o).length() <= 9.0).map(|_| Drag { sel: Sel::Tile(id), resize: true, origin: origin_of(Sel::Tile(id)), press: o }),
                    Some(Sel::Picture(id)) => self.lay.ed.doc.pictures.iter().find(|t| t.id == id).filter(|t| (to_screen(t.x + t.w, t.y + t.h) - o).length() <= 12.0).map(|_| Drag { sel: Sel::Picture(id), resize: true, origin: (0.0, 0.0), press: o }),
                    _ => None,
                };
                self.lay.ed.drag = handle.or_else(|| self.hit(at).map(|s| Drag { sel: s, resize: false, origin: origin_of(s), press: o }));
                if let Some(d) = self.lay.ed.drag {
                    self.lay.ed.selected = Some(d.sel);
                    if let Sel::Tile(id) = d.sel {
                        self.lay.ed.doc.raise(id);
                    }
                }
            }
        }
        if let (true, Some(d)) = (resp.dragged(), self.lay.ed.drag) {
            let dl = resp.drag_delta() / scale;
            match (d.sel, d.resize) {
                (Sel::Tile(id), false) => {
                    // placed from the whole drag so far, then snapped (Alt held: placed freely)
                    let now = resp.interact_pointer_pos().unwrap_or(d.press);
                    let total = (now - d.press) / scale;
                    let free = ui.input(|i| i.modifiers.alt);
                    // a negative reach matches nothing: the tile is only kept on the page
                    let ((x, y), guides) = self.lay.ed.doc.snap_tile(id, d.origin.0 + total.x, d.origin.1 + total.y, if free { -1.0 } else { SNAP_PT });
                    if let Some(t) = self.lay.ed.doc.tile_mut(id) {
                        (t.x, t.y) = (x, y);
                    }
                    self.lay.ed.guides = guides;
                }
                (Sel::Tile(id), true) => self.lay.ed.doc.resize_tile(id, dl.x, dl.y),
                (Sel::Picture(id), resize) => {
                    if let Some(t) = self.lay.ed.doc.pictures.iter_mut().find(|t| t.id == id) {
                        if resize {
                            // the shape stays
                            let k = ((t.w + dl.x) / t.w).max((t.h + dl.y) / t.h).max(12.0 / t.w.min(t.h));
                            (t.w, t.h) = (t.w * k, t.h * k);
                        } else {
                            (t.x, t.y) = (t.x + dl.x, t.y + dl.y);
                        }
                    }
                }
                (Sel::Text(id), _) => {
                    if let Some(t) = self.lay.ed.doc.texts.iter_mut().find(|t| t.id == id) {
                        t.x += dl.x;
                        t.y += dl.y;
                    }
                }
            }
        }
        if resp.drag_stopped() || !ui.input(|i| i.pointer.any_down()) {
            self.lay.ed.drag = None;
            self.lay.ed.guides.clear();
        }
        // the snapping guides of a tile being dragged: dashed accent lines across the page, on whole pixels, and a
        // note of what snapped to what beside the tile
        if let (Some(Drag { sel: Sel::Tile(id), resize: false, .. }), false) = (self.lay.ed.drag, self.lay.ed.guides.is_empty()) {
            let ppp = ctx.pixels_per_point();
            let w_px = ppp.round().max(1.0);
            let width = w_px / ppp;
            let stroke = Stroke::new(width, theme::accent());
            for g in &self.lay.ed.guides {
                // a guide on a page edge is drawn just inside the page, where it can be seen
                let (a, b) = if g.vertical {
                    let x = on_pixels((rect.left() + g.at * scale).clamp(rect.left() + width / 2.0, rect.right() - width / 2.0), ppp, w_px);
                    (Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom()))
                } else {
                    let y = on_pixels((rect.top() + g.at * scale).clamp(rect.top() + width / 2.0, rect.bottom() - width / 2.0), ppp, w_px);
                    (Pos2::new(rect.left(), y), Pos2::new(rect.right(), y))
                };
                painter.extend(egui::Shape::dashed_line(&[a, b], stroke, 4.0, 3.0));
            }
            if let Some(t) = self.lay.ed.doc.tile(id) {
                let note = snap_note(&self.lay.ed.doc, t, &self.lay.ed.guides);
                let font = egui::FontId::proportional(11.5);
                let galley = painter.layout_no_wrap(note, font, Color32::WHITE);
                let pad = egui::vec2(6.0, 2.0);
                let size = galley.size() + pad * 2.0;
                let top = to_screen(t.x, t.y);
                // above the tile, or inside its top edge when the tile is at the top of the page
                let y = if top.y - size.y - 4.0 >= rect.top() { top.y - size.y - 4.0 } else { top.y + 4.0 };
                let x = top.x.min(rect.right() - size.x).max(rect.left());
                let min = Pos2::new((x * ppp).round() / ppp, (y * ppp).round() / ppp);
                let pill = Rect::from_min_size(min, size);
                painter.rect_filled(pill, 3.0, theme::accent());
                let ink = if theme::is_dark() { Color32::from_rgb(0x06, 0x22, 0x2E) } else { Color32::WHITE };
                painter.galley(min + pad, galley, ink);
            }
        }
        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                self.lay.ed.selected = self.hit(to_page(p));
            }
        }
        if resp.secondary_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                self.lay.ed.ctx_tile = self.lay.ed.doc.tile_at(to_page(p));
                if let Some(id) = self.lay.ed.ctx_tile {
                    self.lay.ed.selected = Some(Sel::Tile(id));
                }
            }
        }
        let ctx_tile = self.lay.ed.ctx_tile;
        resp.context_menu(|ui| match ctx_tile.and_then(|id| self.lay.ed.doc.tile(id).cloned()) {
            Some(t) => {
                ui.label(RichText::new("Layers").strong());
                for (i, l) in t.layers.iter().enumerate() {
                    let control = l.role == LayerRole::Control;
                    let name = l.sample.trim_end_matches(".fcs");
                    if ui.button(if control { format!("Let {name} iterate") } else { format!("Set {name} as control") }).clicked() {
                        if let Some(tm) = self.lay.ed.doc.tile_mut(t.id) {
                            tm.set_control(i, !control);
                        }
                        ui.close_menu();
                    }
                }
                ui.separator();
                if ui.button("Bring to front").clicked() {
                    self.lay.ed.doc.raise(t.id);
                    ui.close_menu();
                }
                if ui.button("Delete plot").clicked() {
                    self.lay.ed.doc.remove_tile(t.id);
                    self.lay.ed.selected = None;
                    ui.close_menu();
                }
            }
            None => {
                ui.label(RichText::new("Drop a sample here to make a plot").color(theme::muted()));
            }
        });
        if ctx.input(|i| i.key_pressed(egui::Key::Delete)) && !ctx.wants_keyboard_input() {
            self.editor_delete_selected();
        }
        self.editor_clipboard(ctx, &fig);
        // undo / redo of the document: one step per settled change (a whole drag, a whole typed title)
        let typing = ctx.wants_keyboard_input();
        self.lay.ed.history.observe(&self.lay.ed.doc, self.lay.ed.drag.is_none() && !typing);
        if !typing && self.lay.ed.drag.is_none() {
            let (undo, redo) = ctx.input_mut(|i| {
                let z = i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z);
                let y = i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y);
                (i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z), y || z)
            });
            // the layout's own history: a sample's gating is never undone from here (that is the Workstation's Ctrl+Z)
            if undo || redo {
                self.editor_undo(!undo);
            }
        }
        if self.lay.ed.doc.is_empty() {
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, "Drag a sample from the list onto the page", egui::FontId::proportional(15.0), Color32::from_gray(150));
        }
        let _ = MIN_TILE;
    }

    /// What is under a page point: a tile, or a text box.
    fn hit(&self, at: (f32, f32)) -> Option<Sel> {
        if let Some(t) = self.lay.ed.doc.texts.iter().rev().find(|t| {
            let w = crate::figure::text_width(&t.text, t.size, t.bold).max(20.0);
            at.0 >= t.x - 2.0 && at.0 <= t.x + w + 2.0 && at.1 >= t.y - 2.0 && at.1 <= t.y + t.size * 1.2 + 2.0
        }) {
            return Some(Sel::Text(t.id));
        }
        self.lay.ed.doc.tile_at(at).map(Sel::Tile).or_else(|| self.lay.ed.doc.pictures.iter().rev().find(|t| t.contains(at)).map(|t| Sel::Picture(t.id)))
    }

    /// Ctrl+C copies what is selected on the page, or the page; Ctrl+V puts the picture on the clipboard on the page.
    fn editor_clipboard(&mut self, ctx: &egui::Context, page: &crate::figure::Figure) {
        if ctx.wants_keyboard_input() {
            return;
        }
        if ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy))) {
            self.pic.gate_took = true;
            let doc = &self.lay.ed.doc;
            let part = match self.lay.ed.selected {
                Some(Sel::Tile(id)) => doc.tile(id).map(|t| (t.x, t.y, t.w, t.h)),
                Some(Sel::Picture(id)) => doc.pictures.iter().find(|t| t.id == id).map(|t| (t.x, t.y, t.w, t.h)),
                _ => None,
            };
            let (what, fig) = match part {
                Some((x, y, w, h)) => {
                    let mut f = crate::figure::Figure::new(w, h);
                    f.place(page.clone(), -x, -y);
                    ("the plot", f)
                }
                None => ("the page", page.clone()),
            };
            let (set, name) = (self.picture_set(), doc.name.clone());
            self.status = match self.copy_figure(&fig, &set, &name) {
                Ok(how) => format!("Copied {what} {how}."),
                Err(e) => format!("Could not copy: {e}"),
            };
        }
        // the program hears of Ctrl+V only when the clipboard holds text; with a picture on it, all that arrives is
        // the V key going up without having gone down
        let id = egui::Id::new("V went down");
        let mut down = ctx.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
        let mut paste = false;
        ctx.input(|i| {
            for e in &i.events {
                if let egui::Event::Key { key: egui::Key::V, pressed, .. } = e {
                    paste |= !pressed && !down;
                    down = *pressed;
                }
            }
        });
        ctx.data_mut(|d| d.insert_temp(id, down));
        if paste {
            self.editor_paste();
        }
    }

    pub(crate) fn editor_paste(&mut self) {
        let Some(c) = self.clipboard_picture() else {
            self.status = "There is no picture on the clipboard. Click a plot anywhere in StreamFLOW and press Ctrl+C.".into();
            return;
        };
        let id = self.lay.ed.doc.add_picture(c.px, c.rgb, c.size);
        self.lay.ed.selected = Some(Sel::Picture(id));
        self.status = "Pasted the picture on the page. Drag it, or its corner to change its size; Delete removes it.".into();
    }
}

/// A screen coordinate moved onto the physical pixel grid for a line `w_px` physical pixels wide: an odd width is
/// centred on a pixel, an even one on the boundary between two, so the line covers whole pixels and stays sharp.
fn on_pixels(v: f32, ppp: f32, w_px: f32) -> f32 {
    let off = if (w_px as i32) % 2 == 1 { 0.5 } else { 0.0 };
    ((v * ppp - off).round() + off) / ppp
}

/// What a dragged tile snapped to, in words: "top edge to the plots' top edge · right edge to the page edge".
pub fn snap_note(doc: &LayoutDoc, t: &Tile, guides: &[Guide]) -> String {
    let p = doc.page();
    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
    let parts: Vec<String> = guides
        .iter()
        .map(|g| {
            let (start, size, page) = if g.vertical { (t.x, t.w, p.width) } else { (t.y, t.h, p.height) };
            let (lo, hi) = if g.vertical { ("left edge", "right edge") } else { ("top edge", "bottom edge") };
            let mine = if near(g.at, start) { lo } else if near(g.at, start + size) { hi } else { "centre" };
            let target = if near(g.at, 0.0) || near(g.at, page) {
                "the page edge".to_string()
            } else if near(g.at, page / 2.0) {
                "the page centre".to_string()
            } else {
                // the other tiles with a line there, and which of their lines it is
                let hits: Vec<&str> = doc
                    .tiles
                    .iter()
                    .filter(|o| o.id != t.id)
                    .filter_map(|o| {
                        let (s, z) = if g.vertical { (o.x, o.w) } else { (o.y, o.h) };
                        if near(g.at, s) {
                            Some(lo)
                        } else if near(g.at, s + z) {
                            Some(hi)
                        } else if near(g.at, s + z / 2.0) {
                            Some("centre")
                        } else {
                            None
                        }
                    })
                    .collect();
                match hits.as_slice() {
                    [one] => format!("a plot's {one}"),
                    [first, rest @ ..] if rest.iter().all(|r| r == first) => format!("the plots' {first}"),
                    _ => "the plots beside it".to_string(),
                }
            };
            format!("{mine} to {target}")
        })
        .collect();
    format!("Snapped: {}", parts.join(" · "))
}
