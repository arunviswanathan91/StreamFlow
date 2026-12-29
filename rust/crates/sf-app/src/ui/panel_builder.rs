//! The Panel Builder screen: plan a panel from nothing, before the experiment, for one cytometer.
//!
//! Setup dock: the instrument (lasers, power, detectors, filters, dichroics; an example, edited by hand, or read from
//! an FCS file's keywords), species, the vendors to buy from. Panel tab: the result drawn as the instrument with its
//! quality and the selected row (`panel_result`), then one row per antigen, viability dye, dump channel, detector
//! kept free or reporter dye with its class (primary, secondary, tertiary: the antigen's density), priority,
//! inside-the-cell flag and the antigens on the same cells; typing an antigen suggests names from
//! `sf_core::antigens` with their starting values. Each antibody can be searched for on the web
//! (`crate::web_search`). Panels save and open as files, and the last one comes back when the app starts
//! (`sf_core::panelfile`). Picking an alternative, or dragging a row to another detector, keeps it and fits the rest
//! around it. Two markers in one colour, room for one more, the control tubes with the Fc block, and brightness from
//! the user's tubes are in `panel_room`. Similarity and the panel's spectra laser by laser follow. Spectra viewer: any fluorochrome of the
//! StreamFLOW dye database. Order list: the CSV to buy from.
//!
//! The maths is `sf_core::panelbuild`; the spectra are the user's dye library (`crate::dye_library`), the products
//! the user's product lists (`crate::antibody_products`). In the screen the dye data is "the StreamFLOW dye
//! database" and fluorochromes are called by name. Rehearse two colours is
//! `rehearse_view`. The last tab, From controls, is the Panel Designer that assigns
//! a workspace's single-stain controls (`panel_view`).

use super::docks::Side;
use super::icons::{self, Icon};
use super::panel_result::{card, seg, seg_width, TryMove};
use super::{theme, App};
use eframe::egui::{self, Align, Color32, Layout, Pos2, Rect, RichText, Stroke, Vec2};
use sf_core::antibodies::{Product, Products};
use sf_core::antigens;
use sf_core::dyelib::DyeLibrary;
use sf_core::panelbuild::{self as pb, Cytometer, Density, Filter, Kind, Marker, Priority, Suggestion};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Panel,
    /// The control tubes the panel needs (`panel_room`).
    Tubes,
    /// Double stains from the workspace's single stains (`rehearse_view`).
    Rehearse,
    Viewer,
    Order,
    Controls,
}

impl Tab {
    pub const ALL: [Tab; 6] = [Tab::Panel, Tab::Tubes, Tab::Rehearse, Tab::Viewer, Tab::Order, Tab::Controls];
    pub fn label(self) -> &'static str {
        match self {
            Tab::Panel => "Panel",
            Tab::Tubes => "Tubes to stain",
            Tab::Rehearse => "Rehearse",
            Tab::Viewer => "Spectra viewer",
            Tab::Order => "Order list",
            Tab::Controls => "From controls",
        }
    }
    fn tip(self) -> &'static str {
        match self {
            Tab::Panel => "Antigens, the suggested fluorochromes and antibodies, checks and spectra",
            Tab::Tubes => "The control tubes this panel needs: single stains, FMO, and what to do about Fc receptors",
            Tab::Rehearse => "See any two of your single stains together, at the brightness of the real markers, before staining them",
            Tab::Viewer => "Excitation and emission of any fluorochrome in the StreamFLOW dye database",
            Tab::Order => "The antibodies to order, as CSV",
            Tab::Controls => "Assign this workspace's single-stain controls to its markers (the Panel Designer)",
        }
    }
}

/// A fluorochrome whose availability (see `Products::availability`) is below this gets a note in the checks.
pub(super) const RARELY_SOLD: f64 = 0.4;

/// What the screen derived from its inputs; rebuilt when they change.
#[derive(Default)]
pub(super) struct Derived {
    key: String,
    /// Fluorochromes on offer per antigen.
    pub(super) offers: Vec<Vec<String>>,
    /// The product list has nothing for the antigen in this species, whichever vendors are selected.
    unlisted: Vec<bool>,
    /// The antigen has no product for this species, so its offers are the database's best per detector.
    from_db: Vec<bool>,
    /// (vendor, products for this species), most first.
    vendors: Vec<(String, usize)>,
    /// Antigens in the product list for this species, not yet in the panel.
    antigens: Vec<String>,
    /// How widely each fluorochrome is sold (0 to 1) for this species by the selected vendors: the suggester
    /// prefers the common ones.
    common: pb::Sold,
}

pub struct State {
    pub tab: Tab,
    pub species: String,
    pub cyt_index: usize,
    pub cyt: Cytometer,
    pub markers: Vec<Marker>,
    /// Vendors left out (every other vendor is selected).
    pub excluded: BTreeSet<String>,
    pub pairs: Vec<(String, String)>,
    /// Antigens without any product for this species get the database's best fluorochromes per detector (they always
    /// do without a product list).
    pub any_dye: bool,
    /// The last suggestion and the inputs it was made from.
    pub result: Option<(String, Suggestion)>,
    /// The antibody chosen per antigen (its RRID).
    pub product: std::collections::BTreeMap<String, String>,
    /// Set when an antigen was added: the add field is emptied on the next frame.
    clear_add: bool,
    /// CSV waiting to go to the clipboard.
    copy: Option<String>,
    /// The row shown in Selected row.
    pub sel: Option<usize>,
    /// The instrument shows the spread each detector receives.
    pub show_spread: bool,
    pub(crate) try_move: Option<TryMove>,
    /// The row whose cell is being dragged.
    pub(crate) drag: Option<usize>,
    /// Shared colours, room for more, control tubes, own brightness.
    pub full: super::panel_room::Full,
    pub reh: super::rehearse_view::Rehearsal,
    pub all_alts: bool,
    /// The spread of `result`'s panel, and how long the fit took.
    pub spread: Option<pb::Spread>,
    pub ms: u128,
    /// The dock shows the instrument's editor.
    pub edit_cyt: bool,
    pub all_vendors: bool,
    /// The panel replaced by the last starting list.
    pub(super) previous: Option<sf_core::panelfile::PanelDoc>,
    pub viewer: Vec<String>,
    pub viewer_query: String,
    pub viewer_ex: bool,
    pub viewer_em: bool,
    pub viewer_cyt: bool,
    pub(super) derived: Derived,
    db_offers: Option<(String, Vec<String>)>,
    /// The dye database's fixable viability dyes, every viability dye and reporter dyes, for one cytometer.
    specials: Option<(String, [Vec<String>; 3])>,
    /// Keep the panel in the user folder as it changes (set when the app starts, never in tests), and the inputs
    /// last kept.
    pub autosave: bool,
    saved: String,
    /// Whether `result` was made from the inputs as they are now: checked once per frame, not per cell.
    fresh: bool,
    /// Fluorochrome colours by name, for the library `derived` was made from.
    colours: std::cell::RefCell<std::collections::HashMap<String, Color32>>,
    /// Prepared curves by fluorochrome name, for the same library: built once, not on every frame.
    curves: std::cell::RefCell<std::collections::HashMap<String, Option<std::sync::Arc<pb::Curves>>>>,
}

const START: [(&str, Density); 12] = [
    ("CD45", Density::Bright),
    ("CD3", Density::Bright),
    ("CD4", Density::Bright),
    ("CD8", Density::Bright),
    ("CD45RA", Density::Medium),
    ("CCR7", Density::Dim),
    ("CD27", Density::Medium),
    ("CD25", Density::Dim),
    ("CD127", Density::Medium),
    ("HLA-DR", Density::Medium),
    ("CD38", Density::Medium),
    ("PD-1", Density::Dim),
];
const PAIRS: [(&str, &str); 8] = [("CD3", "CD4"), ("CD3", "CD8"), ("CD45RA", "CCR7"), ("CCR7", "CD27"), ("CD4", "CD25"), ("CD25", "CD127"), ("HLA-DR", "CD38"), ("PD-1", "HLA-DR")];

impl Default for State {
    fn default() -> Self {
        State {
            tab: Tab::Panel,
            species: "human".into(),
            cyt_index: 0,
            cyt: pb::example_cytometers().remove(0),
            markers: START.iter().map(|&(n, d)| Marker { density: d, ..row_for(n) }).collect(),
            excluded: BTreeSet::new(),
            pairs: PAIRS.iter().map(|&(a, b)| (a.to_string(), b.to_string())).collect(),
            any_dye: false,
            result: None,
            product: Default::default(),
            clear_add: false,
            copy: None,
            sel: None,
            show_spread: false,
            try_move: None,
            drag: None,
            full: Default::default(),
            reh: Default::default(),
            all_alts: false,
            spread: None,
            ms: 0,
            edit_cyt: false,
            all_vendors: false,
            previous: None,
            viewer: ["Brilliant Violet 421", "FITC", "PE", "PE-Cy7", "APC"].map(String::from).to_vec(),
            viewer_query: String::new(),
            viewer_ex: true,
            viewer_em: true,
            viewer_cyt: true,
            derived: Derived::default(),
            db_offers: None,
            specials: None,
            autosave: false,
            saved: String::new(),
            fresh: false,
            colours: Default::default(),
            curves: Default::default(),
        }
    }
}

/// Every change the screen asks for, applied after drawing.
pub(crate) enum Act {
    Species(String),
    Cyt(usize),
    ResetCyt,
    Cytometer(Cytometer, String),
    Vendor(String, bool),
    VendorsAll,
    VendorsNone,
    AnyDye(bool),
    /// Two antigens are (or are no longer) on the same cells.
    Pair(String, String, bool),
    Select(Option<usize>),
    ShowSpread(bool),
    AllAlts(bool),
    AllVendors(bool),
    Drag(Option<usize>),
    TryOn(usize, pb::DetRef),
    Untry,
    Kind(usize, Kind),
    Rename(usize, String),
    /// Start from one of `antigens::STARTING_LISTS`.
    Start(usize),
    Previous,
    EditCyt(bool),
    ReadFcs,
    Density(usize, Density),
    Key(usize, bool),
    Priority(usize, Priority),
    Inside(usize, bool),
    AddRow(Kind),
    Fixable(usize, bool),
    InDump(usize, bool),
    DumpMembers(usize, String),
    Reserve(usize, Option<pb::DetRef>),
    Search(String),
    RmMarker(usize),
    AddMarker(String),
    Lock(usize, Option<String>),
    Product(String, String),
    Suggest,
    ViewerAdd(String),
    ViewerRm(usize),
    ViewerPanel,
    ViewerClear,
    SaveCsv,
    CopyCsv,
    /// Two rows read in one colour, and the row that tells them apart.
    Share(usize, usize, usize),
    Unshare(usize),
    ShareBy(String),
    /// Pick up a row that has no detector, to click where it goes.
    Hold(Option<usize>),
    /// Show an empty detector in Selected row.
    Room(Option<pb::DetRef>),
    /// Add an antigen and keep it in this detector.
    AddAt(String, pb::DetRef),
    FcBlock(bool),
    Isotypes(bool),
    /// Stain a row's FMO tube, or not.
    Fmo(usize),
    CopyTubes,
    Own(bool),
    OwnTubes(Vec<(String, f64)>),
    OpenAssays,
    Go(Tab),
    /// Look at two single stains together: the first beside the second.
    Rehearse(String, String),
    /// Rehearse a dye at this share of its tube's signal.
    Dim(String, f64),
}

const ORDER_COLS: [&str; 12] = ["Antigen", "Density", "Fluorochrome", "Laser", "Detector", "Filter", "Reactivity", "Vendor", "Catalogue number", "Clone", "Product", "RRID"];

pub(super) fn colour(nm: f64) -> Color32 {
    let [r, g, b] = pb::nm_colour(nm);
    Color32::from_rgb(r, g, b)
}

pub(super) fn pct(x: f64) -> String {
    format!("{}%", (100.0 * x).round())
}

impl State {
    /// The colour of a fluorochrome: its emission maximum. Looked up once per name (a lookup scans the database).
    pub(super) fn colour(&self, lib: &DyeLibrary, name: &str) -> Color32 {
        *self.colours.borrow_mut().entry(name.to_string()).or_insert_with(|| lib.get(name).and_then(|d| d.em_max_nm.or_else(|| pb::Curves::of(d).map(|c| c.em_peak))).map(colour).unwrap_or_else(theme::faint))
    }

    /// How widely a fluorochrome is sold (0 to 1); `None` when no selected vendor sells it, or without a list.
    pub(super) fn derived_common(&self, dye: &str) -> Option<f64> {
        self.derived.common.get(dye).copied()
    }

    /// A row name no other row has: `base`, or `base 2`, `base 3`...
    pub(super) fn unique_name(&self, base: &str) -> String {
        let taken = |n: &str| self.markers.iter().any(|m| m.name == n);
        if !taken(base) {
            return base.into();
        }
        (2..).map(|k| format!("{base} {k}")).find(|n| !taken(n)).unwrap_or_default()
    }

    /// A fluorochrome's emission from 400 to 850 nm, small, the same scale for every one: the outline is all of its
    /// light, the filled part what the filter of `det` lets through.
    pub(super) fn draw_emission(&self, p: &egui::Painter, rect: Rect, lib: &DyeLibrary, dye: &str, det: pb::DetRef) {
        let (x0, x1) = (400.0, 850.0);
        let at = |nm: f64| rect.left() + ((nm - x0) / (x1 - x0)) as f32 * rect.width();
        p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0_f32, theme::line()));
        let Some(c) = self.curves_of(lib, dye) else { return };
        let ink = colour(c.em_peak);
        let y = |v: f64| rect.bottom() - v.clamp(0.0, 1.0) as f32 * (rect.height() - 2.0);
        // the curve's height at any wavelength, between its samples
        let height = |nm: f64| {
            let k = c.emission.partition_point(|q| q.0 < nm);
            match (k.checked_sub(1).and_then(|k| c.emission.get(k)), c.emission.get(k)) {
                (Some(a), Some(b)) if b.0 > a.0 => a.1 + (b.1 - a.1) * (nm - a.0) / (b.0 - a.0),
                (None, Some(b)) if b.0 == nm => b.1,
                _ => 0.0,
            }
        };
        let (lo, hi) = self.cyt.detector(det).filter.band();
        let (lo, hi) = (lo.max(x0), hi.min(x1));
        if hi > lo {
            let mut m = egui::Mesh::default();
            for k in 0..=12u32 {
                let nm = lo + (hi - lo) * f64::from(k) / 12.0;
                m.colored_vertex(Pos2::new(at(nm), y(height(nm))), ink);
                m.colored_vertex(Pos2::new(at(nm), rect.bottom()), ink);
                if k > 0 {
                    let v = 2 * k;
                    m.add_triangle(v - 2, v - 1, v);
                    m.add_triangle(v - 1, v, v + 1);
                }
            }
            p.add(egui::Shape::mesh(m));
        }
        let pts: Vec<Pos2> = c.emission.iter().filter(|q| q.0 >= x0 && q.0 <= x1).map(|q| Pos2::new(at(q.0), y(q.1))).collect();
        p.add(egui::Shape::line(pts, Stroke::new(1.0_f32, theme::muted())));
    }

    /// A fluorochrome's prepared curves (`None` without both spectra), built once per name for this library.
    fn curves_of(&self, lib: &DyeLibrary, name: &str) -> Option<std::sync::Arc<pb::Curves>> {
        self.curves.borrow_mut().entry(name.to_string()).or_insert_with(|| lib.get(name).and_then(pb::Curves::of).map(std::sync::Arc::new)).clone()
    }
}

/// A fluorochrome's name as it is written on a tube, for places too narrow for the whole of it: cutting "Brilliant
/// Violet 421" at the end would drop the only part that tells it from "Brilliant Violet 510".
pub(super) fn short_dye(name: &str) -> String {
    let mut t = name.to_string();
    for (long, short) in [("Brilliant Ultraviolet ", "BUV"), ("Brilliant Violet ", "BV"), ("Brilliant Blue ", "BB"), ("Alexa Fluor ", "AF")] {
        t = t.replace(long, short);
    }
    t
}

pub(super) fn swatch(ui: &mut egui::Ui, c: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
    ui.painter().circle_filled(r.center(), 4.5, c);
}

/// A fixed-width cell: its content cannot widen the row.
pub(super) fn cell<R>(ui: &mut egui::Ui, w: f32, f: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.allocate_ui_with_layout(Vec2::new(w, 0.0), Layout::top_down(Align::Min), |ui| {
        ui.set_width(w);
        ui.spacing_mut().item_spacing.y = 1.0;
        f(ui)
    })
    .inner
}

/// The width left in a name cell.
fn wa_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() - 4.0).max(80.0)
}

pub(super) fn sub(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    ui.add(egui::Label::new(RichText::new(text.into()).size(11.0).color(theme::muted())).truncate())
}

/// Download data (or, with data in place, Check for newer data), and what the download is doing: the data pack
/// comes from GitHub on request (see [`crate::data_pack`]); the loaders pick the files up by themselves.
fn data_pack_button(ui: &mut egui::Ui, missing: bool) {
    use crate::data_pack::Status;
    let st = crate::data_pack::status();
    if let Status::Running(t) = &st {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.add(egui::Label::new(RichText::new(t.as_str()).size(11.0).color(theme::muted())).truncate());
        });
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        return;
    }
    let b = if missing { egui::Button::new(RichText::new("Download data").strong()).fill(theme::accent_dim()) } else { egui::Button::new("Check for newer data") };
    if ui.add(b).on_hover_text("The StreamFLOW dye database and antibody product list (about 1.5 MB) from StreamFLOW's GitHub releases, checked before they are installed in Documents\\StreamFLOW").clicked() {
        crate::data_pack::start();
    }
    match st {
        Status::Done(t) => theme::caption(ui, t),
        Status::Failed(e) => {
            ui.add(egui::Label::new(RichText::new(e).size(11.0).color(theme::warn())).wrap());
        }
        _ => {}
    }
}

/// In a `horizontal_wrapped` row, a frame (a chip) is not wrapped like a widget: start the next line by hand when a
/// chip `w` points wide would not fit.
fn chip_break(ui: &mut egui::Ui, w: f32) {
    if ui.available_size_before_wrap().x < w && ui.cursor().min.x > ui.max_rect().min.x + 1.0 {
        ui.end_row();
    }
}

pub(super) fn text_w(ui: &egui::Ui, t: &str, size: f32) -> f32 {
    ui.fonts(|f| f.layout_no_wrap(t.to_string(), egui::FontId::proportional(size), theme::text()).size().x)
}

/// The class of an antigen, after Mahnke and Roederer (2007): how the screen names the three densities.
pub(super) fn class_label(d: Density) -> &'static str {
    match d {
        Density::Bright => "Primary",
        Density::Medium => "Secondary",
        Density::Dim => "Tertiary",
    }
}

const CLASS_TIP: &str = "Primary: clear on/off, bright. Secondary: several levels. Tertiary: dim or critical; gets the brightest fluorochrome and the detector with the least spread.";

/// A text field that keeps what is typed while it has the cursor and reports each parseable value.
fn edit_field<T>(ui: &mut egui::Ui, id: egui::Id, shown: String, w: f32, hint: &str, parse: impl Fn(&str) -> Option<T>) -> Option<T> {
    let mut text: String = ui.data_mut(|d| d.get_temp::<String>(id)).unwrap_or(shown);
    let bad = parse(&text).is_none() && !text.trim().is_empty();
    let r = ui.add(egui::TextEdit::singleline(&mut text).id(id.with("te")).desired_width(w).hint_text(hint).text_color(if bad { theme::warn() } else { theme::text() }));
    let mut out = None;
    if r.changed() {
        out = parse(&text);
        ui.data_mut(|d| d.insert_temp(id, text));
    }
    if r.lost_focus() {
        ui.data_mut(|d| d.remove::<String>(id));
    }
    out
}

/// A 1-5 brightness rating as five dots, or "not rated".
fn bright_dots(ui: &mut egui::Ui, b: Option<u8>) {
    match b {
        Some(b) => {
            let (r, resp) = ui.allocate_exact_size(Vec2::new(46.0, 12.0), egui::Sense::hover());
            for k in 0..5 {
                let c = Pos2::new(r.left() + 4.0 + k as f32 * 9.0, r.center().y);
                if (k as u8) < b {
                    ui.painter().circle_filled(c, 3.2, theme::text());
                } else {
                    ui.painter().circle_stroke(c, 3.0, Stroke::new(1.0_f32, theme::faint()));
                }
            }
            resp.on_hover_text(format!("Brightness {b} of 5"));
        }
        None => {
            ui.label(RichText::new("not rated").size(11.0).color(theme::muted())).on_hover_text("Not rated: counted as 3 of 5");
        }
    }
}

fn reacts(p: &Product, species: &str) -> bool {
    p.reacts_with(species)
}

/// A new antigen row with the starting values the antigen table has for it (density, priority, inside the cell).
pub(crate) fn row_for(name: &str) -> Marker {
    match antigens::find(name) {
        Some(a) => Marker { name: name.into(), density: a.density, priority: a.priority, intracellular: a.intracellular, ..Marker::default() },
        None => Marker::new(name, Density::Medium),
    }
}

/// The products for an antigen under any of its names (`CD279` finds those listed as `PD-1`).
pub(super) fn products_for<'a>(prods: &'a Products, name: &str) -> Vec<&'a Product> {
    let mut out: Vec<&Product> = Vec::new();
    for n in antigens::names(name) {
        for p in prods.for_antigen(&n) {
            if !out.iter().any(|q| std::ptr::eq(*q, p)) {
                out.push(p);
            }
        }
    }
    out
}

impl App {
    fn pb_inputs_key(&self) -> String {
        let s = &self.pb;
        let own = if s.full.own { &s.full.tubes[..] } else { &[] };
        format!("{}|{:?}|{:?}|{:?}|{:?}|{}|{:?}|{own:?}", s.species, s.cyt, s.markers, s.excluded, s.pairs, s.any_dye, s.full.shares)
    }

    /// Everything a panel file keeps: the inputs, and the choices that change no fit.
    fn pb_kept_key(&self) -> String {
        let f = &self.pb.full;
        format!("{}|{}|{}|{:?}|{}|{:?}", self.pb_inputs_key(), f.fc_block, f.isotypes, f.fmo, f.own, f.tubes)
    }

    /// Checks once whether the suggestion still matches the inputs; drawing reads the answer through `pb_current`.
    fn pb_refresh(&mut self) {
        let key = self.pb_inputs_key();
        self.pb.fresh = self.pb.result.as_ref().is_some_and(|(k, _)| *k == key);
    }

    /// The suggestion, when it was made from the inputs as they are now.
    pub(super) fn pb_current(&self) -> Option<&Suggestion> {
        self.pb.result.as_ref().filter(|_| self.pb.fresh).map(|(_, s)| s)
    }

    /// `lib_id` / `prod_id`: the generations the caller got `lib` and `prods` with (each loader numbers its
    /// reloads), so derived offers are made again exactly when either was read again.
    fn pb_derive(&mut self, lib: &DyeLibrary, lib_id: u64, prods: &Products, prod_id: u64) {
        let names: Vec<&str> = self.pb.markers.iter().map(|m| m.name.as_str()).collect();
        let kinds: Vec<&Kind> = self.pb.markers.iter().map(|m| &m.kind).collect();
        let key = format!("{lib_id}|{prod_id}|{}|{:?}|{:?}|{:?}|{}|{:?}", self.pb.species, names, kinds, self.pb.excluded, self.pb.any_dye, self.pb.cyt);
        if self.pb.derived.key == key {
            return;
        }
        let species = self.pb.species.clone();
        let mut known: std::collections::HashMap<String, bool> = Default::default();
        let mut is_known = |d: &str| *known.entry(d.to_string()).or_insert_with(|| lib.get(d).is_some_and(|r| r.excitation.len() > 1 && r.emission.len() > 1));
        let mut offers = Vec::new();
        let mut from_db = Vec::new();
        let mut unlisted = Vec::new();
        let db_key = format!("{lib_id}|{:?}", self.pb.cyt);
        let needs_special = self.pb.markers.iter().any(|m| matches!(m.kind, Kind::Viability { .. } | Kind::Reporter));
        if needs_special && self.pb.specials.as_ref().is_none_or(|(k, _)| *k != db_key) {
            let c = &self.pb.cyt;
            self.pb.specials = Some((db_key.clone(), [pb::special_dyes(c, lib, pb::Special::FixableViability), pb::special_dyes(c, lib, pb::Special::AnyViability), pb::special_dyes(c, lib, pb::Special::Reporter)]));
        }
        let specials = self.pb.specials.as_ref().map(|(_, s)| s.clone()).unwrap_or_default();
        let special = |k: usize| specials[k].clone();
        let excluded = self.pb.excluded.clone();
        let cyt = self.pb.cyt.clone();
        let any_dye = self.pb.any_dye || prods.is_empty();
        let mut sold = |name: &str| -> Vec<String> {
            let mut v: Vec<String> = Vec::new();
            for p in products_for(prods, name).into_iter().filter(|p| !p.discontinued && reacts(p, &species) && !excluded.contains(&p.vendor)) {
                if !v.contains(&p.dye) && is_known(&p.dye) {
                    v.push(p.dye.clone());
                }
            }
            v
        };
        let listed = |name: &str| products_for(prods, name).iter().any(|p| reacts(p, &species));
        // how widely each fluorochrome is sold; also what an antigen the list lacks is offered (fluorochromes that
        // antibodies are really sold on, see `fallback_offers`)
        let common = prods.availability(|p| reacts(p, &species) && !excluded.contains(&p.vendor));
        let any_key = format!("{db_key}|{prod_id}|{species}|{excluded:?}");
        let db = |me: &mut Option<(String, Vec<String>)>| -> Vec<String> {
            if me.as_ref().is_none_or(|(k, _)| *k != any_key) {
                *me = Some((any_key.clone(), pb::fallback_offers(&cyt, lib, &common, 3)));
            }
            me.as_ref().map(|(_, o)| o.clone()).unwrap_or_default()
        };
        let mut db_cache = self.pb.db_offers.take();
        for m in &self.pb.markers {
            let (v, db_used) = match &m.kind {
                Kind::Antigen => {
                    let v = sold(&m.name);
                    if v.is_empty() && !listed(&m.name) && any_dye {
                        let d = db(&mut db_cache);
                        let used = !d.is_empty();
                        (d, used)
                    } else {
                        (v, false)
                    }
                }
                Kind::Dump(members) => {
                    // one fluorochrome for every antigen in it: what is sold for all of those the list has
                    let with: Vec<&String> = members.iter().filter(|a| listed(a)).collect();
                    if with.is_empty() {
                        let d = if any_dye { db(&mut db_cache) } else { Vec::new() };
                        let used = !d.is_empty();
                        (d, used)
                    } else {
                        let mut v = sold(with[0]);
                        for a in &with[1..] {
                            let o = sold(a);
                            v.retain(|d| o.contains(d));
                        }
                        (v, false)
                    }
                }
                Kind::Viability { fixable, .. } => (special(if *fixable { 0 } else { 1 }), true),
                Kind::Reporter => (special(2), true),
                Kind::Reserved(_) => (Vec::new(), false),
            };
            from_db.push(db_used);
            unlisted.push(m.kind == Kind::Antigen && !listed(&m.name));
            offers.push(v);
        }
        self.pb.db_offers = db_cache;
        let mut count: std::collections::BTreeMap<&str, usize> = Default::default();
        for p in prods.by_antigen.values().flatten().filter(|p| !p.discontinued && reacts(p, &species)) {
            *count.entry(p.vendor.as_str()).or_default() += 1;
        }
        let mut vendors: Vec<(String, usize)> = count.into_iter().map(|(v, n)| (v.to_string(), n)).collect();
        vendors.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let antigens = prods.by_antigen.iter().filter(|(a, rows)| !names.iter().any(|n| antigens::same(n, a)) && rows.iter().any(|p| reacts(p, &species))).map(|(a, _)| a.clone()).collect();
        self.pb.derived = Derived { key, offers, unlisted, from_db, vendors, antigens, common };
        self.pb.colours.borrow_mut().clear();
        self.pb.curves.borrow_mut().clear();
    }

    /// The products of antigen `name` on `dye`, from the selected vendors, for this species.
    pub(super) fn pb_products(&self, prods: &Products, name: &str, dye: &str) -> Vec<Product> {
        let mut v: Vec<Product> = products_for(prods, name).into_iter().filter(|p| !p.discontinued && p.dye == dye && reacts(p, &self.pb.species) && !self.pb.excluded.contains(&p.vendor)).cloned().collect();
        v.sort_by(|a, b| a.vendor.cmp(&b.vendor).then(a.catalogue.cmp(&b.catalogue)));
        v
    }

    pub(crate) fn pb_suggest(&mut self) {
        let (lib, lib_id) = crate::dye_library::get_with_generation();
        let (prods, prod_id) = crate::antibody_products::get_with_generation();
        self.pb_derive(&lib, lib_id, &prods.products, prod_id);
        if lib.is_empty() {
            self.status = "No dye database yet: Download data in the Setup panel (Data).".into();
            return;
        }
        // the user's own brightness ratings, where they measured them
        let lib = match self.pb_mine(&lib, lib_id) {
            Some(Ok((_, own))) => own,
            _ => lib,
        };
        let dropped = self.pb_prune_shares();
        let t0 = std::time::Instant::now();
        let fit = sf_core::panelroom::suggest_shared(&self.pb.markers, &self.pb.derived.offers, &self.pb.pairs, &self.pb_shares(), &lib, &self.pb.cyt, pb::Options::default(), &self.pb.derived.common);
        let res = match fit {
            Ok(mut r) => {
                // a gap in the list is not the vendors' doing
                for (i, why) in &mut r.unplaced {
                    if self.pb.derived.unlisted.get(*i) == Some(&true) && why.starts_with("no selected vendor") {
                        *why = "the product list has no antibody to it for this species; Any fluorochrome takes one from the dye database".into();
                    }
                }
                r
            }
            Err(e) => {
                self.status = format!("Not fitted: {e}.");
                return;
            }
        };
        let ms = t0.elapsed().as_millis();
        let mut keep: Vec<(String, Option<String>)> = Vec::new();
        for (i, m) in self.pb.markers.iter().enumerate() {
            if m.kind != Kind::Antigen {
                continue;
            }
            let list = res.assign[i].as_ref().map(|d| self.pb_products(&prods.products, &m.name, d)).unwrap_or_default();
            if !list.iter().any(|p| Some(&p.rrid) == self.pb.product.get(&m.name)) {
                keep.push((m.name.clone(), list.first().map(|p| p.rrid.clone())));
            }
        }
        for (m, r) in keep {
            match r {
                Some(r) => self.pb.product.insert(m, r),
                None => self.pb.product.remove(&m),
            };
        }
        let how = match res.method {
            pb::Method::Exact => "every valid panel was checked",
            pb::Method::Annealing => "seeded search, checked to a local optimum",
        };
        self.status = if res.check.is_empty() {
            format!("Suggested {} of {} fluorochromes in {ms} ms ({how}).", res.placed(), self.pb.markers.iter().filter(|m| m.kind.takes_dye()).count())
        } else {
            format!("The suggestion broke a rule: {}. Please report this.", res.check.join("; "))
        };
        if !dropped.is_empty() {
            self.status = format!("{} {}", dropped.join(" "), self.status);
        }
        let common = std::mem::take(&mut self.pb.derived.common);
        self.pb_measure(&res, &lib, &common);
        self.pb.derived.common = common;
        self.pb.spread = Some(pb::spread(&self.pb.markers, &res.assign, &self.pb.pairs, &lib, &self.pb.cyt));
        self.pb.ms = ms;
        self.pb.try_move = None;
        self.pb.result = Some((self.pb_inputs_key(), res));
        self.pb.fresh = true;
    }

    /// The order list, one row per antigen (each antigen of a dump channel on a row of its own; a detector kept free
    /// has none), in [`ORDER_COLS`] order.
    pub(crate) fn pb_order_rows(&self) -> Vec<[String; 12]> {
        let prods = crate::antibody_products::get();
        let res = self.pb_current();
        self.pb
            .markers
            .iter()
            .enumerate()
            .flat_map(|(i, m)| -> Vec<(usize, String)> {
                match &m.kind {
                    Kind::Reserved(_) => Vec::new(),
                    Kind::Dump(members) if !members.is_empty() => members.iter().map(|a| (i, a.clone())).collect(),
                    _ => vec![(i, m.name.clone())],
                }
            })
            .map(|(i, name)| {
                let m = &self.pb.markers[i];
                let d = res.and_then(|r| r.assign[i].clone()).unwrap_or_default();
                let w = res.and_then(|r| r.why[i].as_ref());
                let antibody = matches!(m.kind, Kind::Antigen | Kind::Dump(_));
                let p = if d.is_empty() || !antibody {
                    None
                } else {
                    let list = self.pb_products(&prods.products, &name, &d);
                    let picked = list.iter().position(|p| Some(&p.rrid) == self.pb.product.get(&name));
                    picked.or(if m.kind == Kind::Antigen { None } else { Some(0) }).and_then(|k| list.into_iter().nth(k))
                };
                let (laser, det, filt) = match w {
                    Some(w) => {
                        let l = &self.pb.cyt.lasers[w.detector.0];
                        let dt = &l.detectors[w.detector.1];
                        (format!("{:.0} nm", l.nm), dt.name.clone(), dt.filter.label())
                    }
                    None => Default::default(),
                };
                let p = p.as_ref();
                [
                    if matches!(m.kind, Kind::Dump(_)) && name != m.name { format!("{name} ({})", m.name) } else { name },
                    m.density.word().into(),
                    d,
                    laser,
                    det,
                    filt,
                    p.map(|p| p.species.join("/")).unwrap_or_default(),
                    p.map(|p| p.vendor.clone()).unwrap_or_default(),
                    p.map(|p| p.catalogue.clone()).unwrap_or_default(),
                    p.map(|p| p.clone.clone()).unwrap_or_default(),
                    p.map(|p| p.name.clone()).unwrap_or_default(),
                    p.map(|p| format!("RRID:{}", p.rrid)).unwrap_or_default(),
                ]
            })
            .collect()
    }

    pub(crate) fn pb_csv(&self) -> String {
        let cell = |v: &str| if v.contains([',', '"', '\n']) { format!("\"{}\"", v.replace('"', "\"\"")) } else { v.to_string() };
        let mut out = ORDER_COLS.join(",") + "\r\n";
        for r in self.pb_order_rows() {
            out += &(r.iter().map(|v| cell(v)).collect::<Vec<_>>().join(",") + "\r\n");
        }
        out
    }

    pub(crate) fn pb_apply(&mut self, acts: Vec<Act>) {
        let mut suggest = false;
        let mut released: Vec<String> = Vec::new();
        for a in acts {
            match a {
                Act::Species(s) => {
                    let swap: &[(&str, &str)] = if s == "mouse" { &[("HLA-DR", "MHC II")] } else { &[("MHC II", "HLA-DR")] };
                    for m in &mut self.pb.markers {
                        if let Some((_, to)) = swap.iter().find(|(f, _)| *f == m.name) {
                            m.name = to.to_string();
                            m.lock = None;
                        }
                    }
                    for p in &mut self.pb.pairs {
                        for (f, to) in swap {
                            if p.0 == *f {
                                p.0 = to.to_string();
                            }
                            if p.1 == *f {
                                p.1 = to.to_string();
                            }
                        }
                    }
                    for n in self.pb.full.shares.iter_mut().flatten() {
                        if let Some((_, to)) = swap.iter().find(|(f, _)| f == n) {
                            *n = to.to_string();
                        }
                    }
                    self.status = format!("Species: {s}.");
                    self.pb.species = s;
                }
                Act::Cyt(i) => {
                    if let Some(c) = pb::example_cytometers().into_iter().nth(i) {
                        self.status = format!("Cytometer: {}.", c.name);
                        self.pb.cyt = c;
                        self.pb.cyt_index = i;
                    }
                }
                Act::ResetCyt => {
                    if let Some(c) = pb::example_cytometers().into_iter().nth(self.pb.cyt_index) {
                        self.pb.cyt = c;
                        self.status = "Cytometer back to the saved configuration.".into();
                    }
                }
                Act::Cytometer(c, msg) => {
                    self.pb.cyt = c;
                    if !msg.is_empty() {
                        self.status = msg;
                    }
                }
                Act::Vendor(v, on) => {
                    if on {
                        self.pb.excluded.remove(&v);
                    } else {
                        self.pb.excluded.insert(v);
                    }
                }
                Act::VendorsAll => self.pb.excluded.clear(),
                Act::VendorsNone => self.pb.excluded = self.pb.derived.vendors.iter().map(|(v, _)| v.clone()).collect(),
                Act::AnyDye(on) => {
                    let had = self.pb.result.is_some();
                    self.pb.any_dye = on;
                    suggest |= had;
                }
                Act::Pair(a, b, on) => {
                    self.pb.pairs.retain(|(x, y)| !((*x == a && *y == b) || (*x == b && *y == a)));
                    if on && a != b {
                        self.pb.pairs.push((a, b));
                    }
                }
                Act::Select(i) => {
                    self.pb.sel = i;
                    self.pb.full.sel_room = None;
                }
                Act::ShowSpread(on) => self.pb.show_spread = on,
                Act::AllAlts(on) => self.pb.all_alts = on,
                Act::AllVendors(on) => self.pb.all_vendors = on,
                Act::Drag(i) => {
                    self.pb.drag = i;
                    self.pb.full.hold = None;
                }
                Act::TryOn(i, d) => {
                    self.pb.full.hold = None;
                    self.pb.full.sel_room = None;
                    self.pb.full.by = self.pb_teller(i, d);
                    self.pb_try_on(i, d);
                }
                Act::Share(a, b, by) => self.pb_do_share(a, b, by),
                Act::Unshare(i) => {
                    if let Some(s) = self.pb_share_of(i) {
                        let (a, b) = (self.pb.markers[s.a].name.clone(), self.pb.markers[s.b].name.clone());
                        self.pb.full.shares.retain(|x| x[0] != a || x[1] != b);
                        self.pb_suggest();
                        self.status = format!("{a} and {b} each have a colour of their own again. {}", self.status);
                    }
                }
                Act::ShareBy(n) => self.pb.full.by = Some(n),
                Act::Hold(i) => self.pb.full.hold = i,
                Act::Room(d) => {
                    self.pb.full.sel_room = d;
                    if d.is_some() {
                        self.pb.sel = None;
                    }
                }
                Act::AddAt(n, d) => self.pb_add_at(n, d),
                Act::FcBlock(on) => {
                    self.pb.full.fc_block = on;
                    self.status = if on { "Fc block added.".into() } else { "No Fc block: antibodies can stick to Fc receptors.".into() };
                }
                Act::Isotypes(on) => {
                    self.pb.full.isotypes = on;
                    self.status = if on { "Isotype controls added, to check for sticking only.".into() } else { "Isotype controls left out.".into() };
                }
                Act::Fmo(i) => self.pb_fmo_toggle(i),
                Act::CopyTubes => {
                    let l = self.pb_tube_list();
                    self.status = format!("{} control tubes copied, one per line.", l.len());
                    self.pb.copy = Some(l.join("\n"));
                }
                Act::Own(on) => {
                    self.pb.full.own = on;
                    if on && self.pb.full.tubes.is_empty() {
                        self.pb.full.tubes = self.pb_assay_tubes(&crate::dye_library::get());
                    }
                    suggest |= self.pb.result.is_some() && (!on || !self.pb.full.tubes.is_empty());
                }
                Act::OwnTubes(v) => {
                    self.pb.full.tubes = v;
                    suggest |= self.pb.result.is_some();
                }
                Act::OpenAssays => {
                    self.assays.tab = super::assays_view::Tab::Brightness;
                    self.set_module(super::Module::Assays);
                }
                Act::Go(t) => self.pb.tab = t,
                Act::Rehearse(a, b) => {
                    self.pb.tab = Tab::Rehearse;
                    self.rh_pick(&a, &b);
                }
                Act::Dim(n, f) => self.rh_dim(&n, f),
                Act::Untry => {
                    self.pb.try_move = None;
                    self.status = "Put back.".into();
                }
                Act::Kind(i, kind) => self.pb_set_kind(i, kind),
                Act::Rename(i, name) => self.pb_rename(i, name.trim()),
                Act::Start(k) => {
                    let Some((_, title, names)) = antigens::STARTING_LISTS.get(k) else { continue };
                    self.pb.previous = Some(self.pb_doc());
                    self.pb_start(names);
                    self.pb_suggest();
                    self.status = format!("Started from the {title} list. {}", self.status);
                }
                Act::Previous => {
                    if let Some(d) = self.pb.previous.take() {
                        self.pb_set_doc(d);
                        self.status = "The panel before the starting list is back.".into();
                    }
                }
                Act::EditCyt(on) => self.pb.edit_cyt = on,
                Act::ReadFcs => self.pb_read_fcs_dialog(),
                Act::Density(i, d) => self.pb.markers[i].density = d,
                Act::Key(i, k) => self.pb.markers[i].key = k,
                Act::Priority(i, p) => self.pb.markers[i].priority = p,
                Act::Inside(i, v) => self.pb.markers[i].intracellular = v,
                Act::AddRow(kind) => {
                    let (name, density, priority) = match &kind {
                        Kind::Viability { .. } => ("Viability", Density::Bright, Priority::Must),
                        Kind::Dump(_) => ("Dump", Density::Bright, Priority::Wanted),
                        Kind::Reserved(_) => ("Kept free", Density::Medium, Priority::Must),
                        Kind::Reporter => ("Reporter", Density::Medium, Priority::Wanted),
                        Kind::Antigen => ("Antigen", Density::Medium, Priority::Wanted),
                    };
                    let name = self.pb.unique_name(name);
                    // a viability dye must survive fixation when anything is stained inside the cell
                    let kind = match kind {
                        Kind::Viability { in_dump, .. } => Kind::Viability { fixable: self.pb.markers.iter().any(|m| m.intracellular), in_dump },
                        other => other,
                    };
                    self.status = format!("Added a row: {} ({}).", name, kind.label().to_lowercase());
                    self.pb.markers.push(Marker { name, density, priority, kind, ..Marker::default() });
                }
                Act::Fixable(i, v) => {
                    if let Kind::Viability { fixable, .. } = &mut self.pb.markers[i].kind {
                        *fixable = v;
                        self.pb.markers[i].lock = None;
                    }
                }
                Act::InDump(i, v) => {
                    if let Kind::Viability { in_dump, .. } = &mut self.pb.markers[i].kind {
                        *in_dump = v;
                    }
                }
                Act::DumpMembers(i, text) => {
                    if let Kind::Dump(members) = &mut self.pb.markers[i].kind {
                        let mut v: Vec<String> = Vec::new();
                        for a in text.split([',', ';']).map(str::trim).filter(|a| !a.is_empty()) {
                            if !v.iter().any(|x| antigens::same(x, a)) {
                                v.push(a.to_string());
                            }
                        }
                        *members = v;
                    }
                }
                Act::Reserve(i, d) => {
                    if let Kind::Reserved(r) = &mut self.pb.markers[i].kind {
                        *r = d;
                    }
                }
                Act::Search(q) => {
                    self.status = match crate::web_search::open(&q) {
                        Ok(m) => m,
                        Err(e) => e,
                    };
                }
                Act::RmMarker(i) => {
                    let m = self.pb.markers.remove(i);
                    self.pb.sel = match self.pb.sel {
                        Some(s) if s == i => None,
                        Some(s) if s > i => Some(s - 1),
                        s => s,
                    };
                    self.status = format!("Removed {}.", m.name);
                }
                Act::AddMarker(v) => {
                    let v = v.trim().to_string();
                    if v.is_empty() {
                        continue;
                    }
                    if let Some(m) = self.pb.markers.iter().find(|m| antigens::same(&m.name, &v)) {
                        self.status = if m.name == v { format!("{v} is already in the panel.") } else { format!("{v} is already in the panel, as {}.", m.name) };
                        continue;
                    }
                    let row = row_for(&v);
                    // pairs usually on the same cells as antigens already in the panel
                    let mut with: Vec<String> = Vec::new();
                    for m in &self.pb.markers {
                        if m.kind == Kind::Antigen && antigens::co_expressed(&m.name, &v) && !self.pb.pairs.iter().any(|(a, b)| (antigens::same(a, &v) && antigens::same(b, &m.name)) || (antigens::same(b, &v) && antigens::same(a, &m.name))) {
                            self.pb.pairs.push((m.name.clone(), v.clone()));
                            with.push(m.name.clone());
                        }
                    }
                    let known = antigens::find(&v).map(|a| format!(" ({}{})", if a.name != v { format!("{}; ", a.name) } else { String::new() }, a.cells)).unwrap_or_default();
                    self.status = format!(
                        "Added {v}{known}: {}, {}{}{}.",
                        row.density.word(),
                        row.priority.label().to_lowercase(),
                        if row.intracellular { ", inside the cell" } else { "" },
                        if with.is_empty() { String::new() } else { format!("; on the same cells as {}", with.join(", ")) }
                    );
                    self.pb.markers.push(row);
                    self.pb.clear_add = true;
                }
                Act::Lock(i, d) => {
                    let picked = d.is_some();
                    // a shared colour is chosen once, on the first of its two rows
                    let i = self.pb_lead(i);
                    self.pb.markers[i].lock = d;
                    if picked {
                        released.extend(self.pb_release_clashing_locks(i));
                    }
                    suggest = true;
                }
                Act::Product(m, rrid) => {
                    self.pb.product.insert(m, rrid);
                }
                Act::Suggest => suggest = true,
                Act::ViewerAdd(n) => {
                    if !self.pb.viewer.contains(&n) {
                        self.pb.viewer.push(n);
                    }
                    self.pb.viewer_query.clear();
                }
                Act::ViewerRm(i) => {
                    if i < self.pb.viewer.len() {
                        self.pb.viewer.remove(i);
                    }
                }
                Act::ViewerPanel => {
                    if let Some(r) = self.pb_current() {
                        self.pb.viewer = r.assign.iter().flatten().cloned().collect();
                    }
                }
                Act::ViewerClear => self.pb.viewer.clear(),
                Act::CopyCsv => {
                    self.pb.copy = Some(self.pb_csv());
                    self.status = "Order list copied as CSV.".into();
                }
                Act::SaveCsv => {
                    if let Some(p) = rfd::FileDialog::new().add_filter("CSV", &["csv"]).set_file_name("panel order list.csv").save_file() {
                        self.status = match std::fs::write(&p, self.pb_csv()) {
                            Ok(()) => format!("Order list saved: {}", p.display()),
                            Err(e) => format!("Could not save the order list: {e}"),
                        };
                    }
                }
            }
        }
        let dropped = self.pb_prune_shares();
        if suggest {
            self.pb_suggest();
        }
        if !dropped.is_empty() {
            self.status = format!("{} {}", self.status, dropped.join(" "));
        }
        if !released.is_empty() {
            self.status = format!("Your new choice clashes with {} (same fluorochrome or detector), so that choice was let go. {}", released.join(" and "), self.status);
        }
    }

    /// The rows of a starting list: each antigen with its starting values, the pairs usually on the same cells, and a
    /// fixable viability dye.
    pub(crate) fn pb_start(&mut self, names: &[&str]) {
        let mut markers: Vec<Marker> = names.iter().map(|n| row_for(n)).collect();
        markers.push(Marker { name: "Viability".into(), density: Density::Bright, priority: Priority::Must, kind: Kind::Viability { fixable: true, in_dump: false }, ..Marker::default() });
        let mut pairs = Vec::new();
        for (i, a) in names.iter().enumerate() {
            for b in names[i + 1..].iter().filter(|b| antigens::co_expressed(a, b)) {
                pairs.push((a.to_string(), b.to_string()));
            }
        }
        self.pb.markers = markers;
        self.pb.pairs = pairs;
        self.pb.product.clear();
        self.pb.result = None;
        self.pb.sel = None;
        self.pb.try_move = None;
        self.pb.full.shares.clear();
        self.pb.full.fmo = None;
    }

    /// Change what row `i` is. An antigen made a dump channel is its first antigen; a dump channel made antigens gives
    /// one row for each of its antigens not yet in the panel.
    fn pb_set_kind(&mut self, i: usize, kind: Kind) {
        let old = self.pb.markers[i].clone();
        if std::mem::discriminant(&old.kind) == std::mem::discriminant(&kind) {
            return;
        }
        self.pb.sel = Some(i);
        if kind == Kind::Antigen {
            let members = if let Kind::Dump(v) = &old.kind { v.clone() } else { Vec::new() };
            let mut rows: Vec<Marker> = members.iter().filter(|a| !self.pb.markers.iter().any(|m| m.kind == Kind::Antigen && antigens::same(&m.name, a))).map(|a| row_for(a)).collect();
            if rows.is_empty() {
                rows.push(Marker::new(&self.pb.unique_name("Antigen"), Density::Medium));
                self.status = "Type the antigen's name in Selected row.".into();
            }
            self.pb.markers.splice(i..=i, rows);
            return;
        }
        let (name, kind) = match kind {
            Kind::Viability { .. } => ("Viability", Kind::Viability { fixable: self.pb.markers.iter().any(|m| m.intracellular), in_dump: false }),
            Kind::Dump(_) => ("Dump", Kind::Dump(if old.kind == Kind::Antigen { vec![old.name.clone()] } else { Vec::new() })),
            Kind::Reserved(_) => ("Kept free", Kind::Reserved(None)),
            _ => ("Reporter", Kind::Reporter),
        };
        let name = self.pb.unique_name(name);
        self.pb.markers[i] = Marker { name, kind, lock: None, intracellular: false, ..old };
    }

    fn pb_rename(&mut self, i: usize, name: &str) {
        let old = self.pb.markers[i].name.clone();
        if name.is_empty() || name == old {
            return;
        }
        if let Some(m) = self.pb.markers.iter().enumerate().find(|(k, m)| *k != i && antigens::same(&m.name, name)).map(|(_, m)| m) {
            self.status = format!("{name} is already in the panel{}.", if m.name == name { String::new() } else { format!(", as {}", m.name) });
            return;
        }
        for p in &mut self.pb.pairs {
            for side in [&mut p.0, &mut p.1] {
                if *side == old {
                    *side = name.to_string();
                }
            }
        }
        for n in self.pb.full.shares.iter_mut().flatten().filter(|n| **n == old) {
            *n = name.to_string();
        }
        if let Some(p) = self.pb.full.fmo.as_mut() {
            if p.remove(&old) {
                p.insert(name.to_string());
            }
        }
        self.pb.product.remove(&old);
        let m = &mut self.pb.markers[i];
        m.name = name.to_string();
        if m.kind == Kind::Antigen {
            // the old antigen's fluorochrome may not be sold for the new one
            m.lock = None;
        }
        self.status = format!("{old} is now {name}.");
    }

    fn pb_read_fcs_dialog(&mut self) {
        let Some(p) = rfd::FileDialog::new().add_filter("FCS", &["fcs", "lmd"]).pick_file() else { return };
        if let Err(e) = self.pb_read_fcs(&p) {
            self.status = format!("Instrument not read: {e}.");
        }
    }

    /// Take the lasers, detectors and filters an FCS file records as the instrument.
    pub(crate) fn pb_read_fcs(&mut self, path: &std::path::Path) -> Result<(), String> {
        let s = crate::sample::LoadedSample::from_fcs(path)?;
        let name = s.keywords.get("$CYT").map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| "From an FCS file".into());
        let (c, left) = pb::cytometer_from_keywords(&name, |k| s.keywords.get(k).cloned())?;
        self.status = format!("Instrument read from {}: {} lasers, {} detectors{}.", s.name, c.lasers.len(), c.detector_count(), if left.is_empty() { String::new() } else { format!("; left out: {}", left.join(", ")) });
        // a detector kept free belongs to the instrument before
        for m in &mut self.pb.markers {
            if let Kind::Reserved(d) = &mut m.kind {
                *d = None;
            }
        }
        self.pb.cyt = c;
        Ok(())
    }

    /// The newest choice wins: release every other antigen's chosen fluorochrome that cannot stay beside antigen
    /// `i`'s (the same dye, or the same primary detector). Returns "CD3's FITC" for each one released.
    pub(crate) fn pb_release_clashing_locks(&mut self, i: usize) -> Vec<String> {
        let lib = crate::dye_library::get();
        let mut out = Vec::new();
        loop {
            let conflicts = pb::lock_conflicts(&self.pb.markers, &lib, &self.pb.cyt);
            let Some(other) = conflicts.iter().find_map(|c| if c.later == i { Some(c.earlier) } else if c.earlier == i { Some(c.later) } else { None }) else { break };
            if let Some(l) = self.pb.markers[other].lock.take() {
                out.push(format!("{}'s {l}", self.pb.markers[other].name));
            }
        }
        out
    }

    // ---------------------------------------------------------------- toolbar and screen

    pub(super) fn pb_tools(&mut self, ui: &mut egui::Ui, busy: bool) {
        self.pb_refresh();
        if self.pb.tab == Tab::Controls {
            self.pd_tools(ui, busy);
            return;
        }
        let r = ui.add_enabled(!busy && !self.pb.markers.is_empty(), egui::Button::new(RichText::new("Suggest fluorochromes").strong()).fill(theme::accent_dim()));
        if r.on_hover_text("One fluorochrome per row for this cytometer, from what the selected vendors sell").clicked() {
            self.pb_suggest();
        }
        let mut acts = Vec::new();
        ui.menu_button("Start from…", |ui| {
            ui.set_min_width(300.0);
            for (k, (_, title, names)) in antigens::STARTING_LISTS.iter().enumerate() {
                if ui.button(format!("{title} · {} rows", names.len() + 1)).on_hover_text(names.join(", ")).clicked() {
                    acts.push(Act::Start(k));
                    ui.close_menu();
                }
            }
            if self.pb.previous.is_some() {
                ui.separator();
                if ui.button("Back to the panel before").clicked() {
                    acts.push(Act::Previous);
                    ui.close_menu();
                }
            }
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new("Everyday starting lists, written for StreamFLOW. Each row takes its class, priority and partners from the antigen table; change any of them. The panel you have now can be brought back.").size(11.0).color(theme::muted())).wrap());
        })
        .response
        .on_hover_text("Start from a ready list of antigens");
        ui.separator();
        if icons::button(ui, Icon::Open, 22.0, false, "Open a panel file").clicked() {
            self.pb_open_dialog();
        }
        if icons::button(ui, Icon::Save, 22.0, false, "Save this panel as a file").clicked() {
            self.pb_save_dialog();
        }
        ui.separator();
        let modes = [("Only what I can buy", "Each antigen gets a fluorochrome a selected vendor sells conjugated to it"), ("Any fluorochrome", "Antigens the product list lacks take any fluorochrome of the dye database; find the conjugate yourself")];
        if let Some(k) = seg(ui, &modes, usize::from(self.pb.any_dye)) {
            acts.push(Act::AnyDye(k == 1));
        }
        self.pb_apply(acts);
    }

    // ---------------------------------------------------------------- panel files

    pub(crate) fn pb_doc(&self) -> sf_core::panelfile::PanelDoc {
        sf_core::panelfile::PanelDoc {
            species: self.pb.species.clone(),
            cytometer: self.pb.cyt.clone(),
            cytometer_example: self.pb.cyt_index,
            markers: self.pb.markers.clone(),
            pairs: self.pb.pairs.clone(),
            excluded: self.pb.excluded.iter().cloned().collect(),
            any_dye: self.pb.any_dye,
            shared: self.pb.full.shares.clone(),
            fc_block: self.pb.full.fc_block,
            isotype_check: self.pb.full.isotypes,
            fmo: self.pb.full.fmo.as_ref().map(|p| p.iter().cloned().collect()),
            tubes: self.pb.full.tubes.clone(),
            own_brightness: self.pb.full.own,
        }
    }

    pub(crate) fn pb_set_doc(&mut self, d: sf_core::panelfile::PanelDoc) {
        self.pb.species = d.species;
        self.pb.cyt = d.cytometer;
        self.pb.cyt_index = d.cytometer_example.min(pb::example_cytometers().len() - 1);
        self.pb.markers = d.markers;
        self.pb.pairs = d.pairs;
        self.pb.excluded = d.excluded.into_iter().collect();
        self.pb.any_dye = d.any_dye;
        self.pb.full = super::panel_room::Full { shares: d.shared, fc_block: d.fc_block, isotypes: d.isotype_check, fmo: d.fmo.map(|v| v.into_iter().collect()), tubes: d.tubes, own: d.own_brightness, ..Default::default() };
        self.pb.result = None;
        self.pb.sel = None;
        self.pb.try_move = None;
        self.pb.product.clear();
    }

    /// Read a panel file into the screen.
    pub(crate) fn pb_open_path(&mut self, path: &std::path::Path) -> Result<(), String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let doc = sf_core::json::Json::parse(&text).map_err(|e| e.to_string())?;
        let d = sf_core::panelfile::from_json(&doc)?;
        self.pb_set_doc(d);
        Ok(())
    }

    fn pb_open_dialog(&mut self) {
        let Some(p) = rfd::FileDialog::new().add_filter("StreamFLOW panel", &["sfpanel", "json"]).pick_file() else { return };
        self.status = match self.pb_open_path(&p) {
            Ok(()) => format!("Panel opened: {}. Suggest fluorochromes to fit it to the current data.", p.display()),
            Err(e) => format!("Could not open the panel: {e}"),
        };
    }

    fn pb_save_dialog(&mut self) {
        let Some(p) = rfd::FileDialog::new().add_filter("StreamFLOW panel", &["sfpanel"]).set_file_name("panel.sfpanel").save_file() else { return };
        self.status = match std::fs::write(&p, sf_core::panelfile::to_json(&self.pb_doc()).write()) {
            Ok(()) => format!("Panel saved: {}", p.display()),
            Err(e) => format!("Could not save the panel: {e}"),
        };
    }

    /// The file the last panel is kept in: `%APPDATA%\StreamFLOW\panel-builder-last.sfpanel`.
    fn pb_last_path() -> Option<std::path::PathBuf> {
        crate::assist::user_dir().map(|d| d.join("panel-builder-last.sfpanel"))
    }

    /// At start-up: bring back the last panel, and keep it from now on as it changes. Never called in tests.
    pub fn pb_restore_last(&mut self) {
        if let Some(p) = Self::pb_last_path().filter(|p| p.is_file()) {
            if let Err(e) = self.pb_open_path(&p) {
                eprintln!("last panel not read ({}): {e}", p.display());
            }
        }
        self.pb.autosave = true;
        self.pb.saved = self.pb_kept_key();
    }

    /// Keep the panel when its inputs changed since it was last kept.
    fn pb_autosave(&mut self) {
        if !self.pb.autosave {
            return;
        }
        let key = self.pb_kept_key();
        if key == self.pb.saved {
            return;
        }
        self.pb.saved = key;
        if let Some(p) = Self::pb_last_path() {
            let _ = p.parent().map(std::fs::create_dir_all);
            if let Err(e) = std::fs::write(&p, sf_core::panelfile::to_json(&self.pb_doc()).write()) {
                eprintln!("last panel not kept ({}): {e}", p.display());
            }
        }
    }

    pub(super) fn pb_screen(&mut self, ui: &mut egui::Ui) {
        if self.pb.tab == Tab::Controls {
            egui::TopBottomPanel::top("pb_tabs").frame(egui::Frame::none().inner_margin(egui::Margin::symmetric(14.0, 6.0))).show_inside(ui, |ui| self.pb_title_bar(ui, "This workspace's single-stain controls"));
            self.pd_screen(ui);
            return;
        }
        let (lib, lib_id) = crate::dye_library::get_with_generation();
        let (prods, prod_id) = crate::antibody_products::get_with_generation();
        self.pb_derive(&lib, lib_id, &prods.products, prod_id);
        self.pb_refresh();
        self.rh_refresh();
        if !self.pb.fresh {
            self.pb.try_move = None;
            self.pb.drag = None;
            self.pb.full.hold = None;
            self.pb.full.sel_room = None;
        }
        self.pb.sel = self.pb.sel.filter(|&i| i < self.pb.markers.len());
        let mut acts = Vec::new();
        if self.pb.try_move.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            acts.push(Act::Untry);
        }
        if self.pb.full.hold.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            acts.push(Act::Hold(None));
        }
        self.dock(ui, Side::Left, 300.0, |app, ui| app.pb_setup(ui, &lib, lib_id, &prods, &mut acts));
        egui::CentralPanel::default().frame(egui::Frame::none().inner_margin(egui::Margin::same(14.0))).show_inside(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| {
                self.pb_head(ui, &lib, &prods.products);
                match self.pb.tab {
                    Tab::Panel => self.pb_panel(ui, &lib, &prods.products, &mut acts),
                    Tab::Tubes => self.pb_tubes(ui, &lib, &mut acts),
                    Tab::Rehearse => self.rh_view(ui, &mut acts),
                    Tab::Viewer => self.pb_viewer(ui, &lib, &mut acts),
                    Tab::Order => self.pb_order(ui, &prods.products, &mut acts),
                    Tab::Controls => {}
                }
            });
        });
        self.pb_apply(acts);
        self.pb_autosave();
        self.pb_refresh();
        if let Some(t) = self.pb.copy.take() {
            ui.ctx().copy_text(t);
        }
        if std::mem::take(&mut self.pb.clear_add) {
            ui.data_mut(|d| d.remove::<String>(egui::Id::new("pb_add_text")));
        }
    }

    /// The screen's title, what it is about, and its tabs at the right.
    fn pb_title_bar(&mut self, ui: &mut egui::Ui, about: &str) {
        let items: Vec<(&str, &str)> = Tab::ALL.iter().map(|t| (t.label(), t.tip())).collect();
        let tw = seg_width(ui, &items.iter().map(|i| i.0).collect::<Vec<_>>());
        ui.horizontal(|ui| {
            let left = (ui.available_width() - tw - 12.0).max(60.0);
            ui.allocate_ui_with_layout(Vec2::new(left, 24.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_width(left);
                ui.add(egui::Label::new(RichText::new("Panel Builder").strong().size(15.0)).truncate());
                ui.add(egui::Label::new(RichText::new(about).color(theme::muted())).truncate());
            });
            let on = Tab::ALL.iter().position(|t| *t == self.pb.tab).unwrap_or(0);
            if let Some(k) = seg(ui, &items, on) {
                self.pb.tab = Tab::ALL[k];
            }
        });
    }

    fn pb_head(&mut self, ui: &mut egui::Ui, lib: &DyeLibrary, prods: &Products) {
        let sp = if self.pb.species == "mouse" { "Mouse" } else { "Human" };
        let vendors = self.pb.derived.vendors.iter().filter(|(v, _)| !self.pb.excluded.contains(v)).count();
        let mut parts = vec![sp.to_string(), self.pb.cyt.name.clone(), format!("{} rows", self.pb.markers.len())];
        if !prods.is_empty() {
            parts.push(format!("{vendors} vendors"));
        }
        self.pb_title_bar(ui, &parts.join(" · "));
        if lib.is_empty() {
            ui.add_space(6.0);
            egui::Frame::none().fill(theme::warn_bg()).rounding(4.0_f32).inner_margin(egui::Margin::symmetric(8.0, 6.0)).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("No dye database yet. The StreamFLOW dye database and antibody product list download separately, so the app itself stays small.").color(theme::warn()));
                    data_pack_button(ui, true);
                });
            });
        }
        if self.pb.result.is_some() && self.pb_current().is_none() && self.pb.tab != Tab::Viewer {
            ui.add_space(6.0);
            egui::Frame::none().fill(theme::warn_bg()).rounding(4.0_f32).inner_margin(egui::Margin::symmetric(8.0, 4.0)).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                    icons::paint(ui.painter(), r, Icon::Refresh, theme::warn());
                    ui.label(RichText::new("The inputs changed since the last suggestion: Suggest fluorochromes again.").color(theme::warn()));
                });
            });
        }
        ui.add_space(8.0);
    }

    // ---------------------------------------------------------------- the Setup dock

    fn pb_setup(&mut self, ui: &mut egui::Ui, lib: &std::sync::Arc<DyeLibrary>, lib_id: u64, prods: &crate::antibody_products::Loaded, acts: &mut Vec<Act>) {
        // the dock scrolls both ways, so a row wider than the dock widens everything after it: the content is held to
        // what the dock shows (its clip rect, which no child can widen), less the 10-point margins and the scroll bar
        let w = (ui.clip_rect().width() - 20.0 - ui.spacing().scroll.allocated_width()).max(160.0);
        egui::Frame::none().inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
            ui.set_width(w);
            {
                theme::section(ui, "Instrument");
                self.pb_cytometer(ui, acts);
                ui.add_space(8.0);
                theme::section(ui, "Species and Fc block");
                if let Some(k) = seg(ui, &[("Human", "Anti-human antibodies"), ("Mouse", "Anti-mouse antibodies")], usize::from(self.pb.species == "mouse")) {
                    acts.push(Act::Species(if k == 1 { "mouse" } else { "human" }.into()));
                }
                self.pb_fc_setup(ui, acts);
                ui.add_space(8.0);
                self.pb_brightness_setup(ui, lib, lib_id, acts);
                ui.add_space(8.0);
                theme::section(ui, "Vendors");
                self.pb_vendors(ui, prods, acts);
                ui.add_space(8.0);
                theme::section(ui, "Data");
                let spectra = lib.dyes.iter().filter(|d| d.has_spectra()).count();
                theme::caption(ui, if lib.is_empty() { "StreamFLOW dye database: not found.".to_string() } else { format!("StreamFLOW dye database: {spectra} fluorochromes with spectra.") });
                let p = &prods.products;
                theme::caption(
                    ui,
                    if p.is_empty() {
                        format!("Antibody products: none found in {}.", crate::antibody_products::where_text())
                    } else {
                        format!("Antibody products: {} records for {} antigens, from {}{}.", p.by_antigen.values().map(Vec::len).sum::<usize>(), p.by_antigen.len(), p.source, if p.retrieved.is_empty() { String::new() } else { format!(", retrieved {}", p.retrieved) })
                    },
                );
                for e in &prods.problems {
                    ui.label(RichText::new(e.as_str()).size(11.0).color(theme::warn()));
                }
                ui.add_space(4.0);
                data_pack_button(ui, lib.is_empty() || p.is_empty());
            }
        });
    }

    fn pb_cytometer(&self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let examples = pb::example_cytometers();
        let base = &examples[self.pb.cyt_index.min(examples.len() - 1)];
        let edited = base.lasers != self.pb.cyt.lasers;
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 52.0).max(120.0);
            theme::combo("pb_cyt").width(w).selected_text(self.pb.cyt.name.as_str()).show_ui(ui, |ui| {
                for (i, c) in examples.iter().enumerate() {
                    if ui.selectable_label(i == self.pb.cyt_index, c.name.as_str()).clicked() {
                        acts.push(Act::Cyt(i));
                    }
                }
            });
            if ui.add(egui::Button::new(if self.pb.edit_cyt { "Done" } else { "Edit" })).on_hover_text("Lasers, power, detectors and filters").clicked() {
                acts.push(Act::EditCyt(!self.pb.edit_cyt));
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button("Read from an FCS file…").on_hover_text("Takes the detectors, lasers and filters the file records").clicked() {
                acts.push(Act::ReadFcs);
            }
            if edited && ui.button("Reset").on_hover_text(format!("Back to {}", base.name)).clicked() {
                acts.push(Act::ResetCyt);
            }
        });
        if !self.pb.edit_cyt {
            self.pb_laser_list(ui);
        }
        let note = if self.pb.cyt.name == base.name { &base.note } else { &self.pb.cyt.note };
        theme::caption(ui, format!("{} lasers, {} detectors{}. {}.", self.pb.cyt.lasers.len(), self.pb.cyt.detector_count(), if edited { " · edited" } else { "" }, note));
        if !self.pb.edit_cyt {
            return;
        }
        ui.add_space(4.0);
        let cyt = &self.pb.cyt;
        for (li, l) in cyt.lasers.iter().enumerate() {
            egui::Frame::none().stroke(Stroke::new(1.0_f32, theme::line())).rounding(4.0_f32).inner_margin(egui::Margin::same(6.0)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    swatch(ui, colour(l.nm));
                    if let Some(nm) = edit_field(ui, egui::Id::new(("pb_nm", li)), format!("{:.0}", l.nm), 36.0, "nm", |t| t.trim().parse::<f64>().ok().filter(|v| (300.0..=900.0).contains(v))) {
                        let mut c = cyt.clone();
                        c.lasers[li].nm = nm;
                        acts.push(Act::Cytometer(c, String::new()));
                    }
                    ui.label(RichText::new("nm").size(11.0).color(theme::muted()));
                    let sp = ui.spacing().item_spacing.x;
                    let mw = ui.fonts(|f| f.layout_no_wrap("mW".into(), egui::FontId::proportional(11.0), theme::muted()).size().x);
                    // power field (32 + 8 margin), "mW", the 24-point remove button, and the spaces between them
                    let right = 24.0 + mw + 40.0 + 3.0 * sp;
                    let nw = (ui.available_width() - right).max(24.0);
                    // centred on the row like the fields beside it (a top-down cell sat the name below them)
                    ui.allocate_ui_with_layout(Vec2::new(nw, ui.spacing().interact_size.y), Layout::left_to_right(Align::Center), |ui| {
                        ui.set_width(nw);
                        ui.add(egui::Label::new(RichText::new(l.name.as_str())).truncate());
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icons::button(ui, Icon::Trash, 20.0, false, &format!("Remove the {} laser and its detectors", l.name)).clicked() {
                            let mut c = cyt.clone();
                            c.lasers.remove(li);
                            acts.push(Act::Cytometer(c, format!("Removed the {} laser.", l.name)));
                        }
                        ui.label(RichText::new("mW").size(11.0).color(theme::muted()));
                        let shown = l.power_mw.map(|p| format!("{p:.0}")).unwrap_or_default();
                        if let Some(p) = edit_field(ui, egui::Id::new(("pb_pw", li)), shown, 32.0, "—", |t| if t.trim().is_empty() { Some(None) } else { t.trim().parse::<f64>().ok().filter(|v| *v > 0.0).map(Some) }) {
                            let mut c = cyt.clone();
                            c.lasers[li].power_mw = p;
                            acts.push(Act::Cytometer(c, String::new()));
                        }
                    });
                });
                let sp = ui.spacing().item_spacing.x;
                let fw = ((ui.available_width() - 34.0 - 24.0 - 3.0 * sp) / 2.0).floor().clamp(40.0, 110.0);
                ui.horizontal(|ui| {
                    cell(ui, 34.0, |ui| sub(ui, "Det."));
                    cell(ui, fw, |ui| sub(ui, "Filter"));
                    cell(ui, fw, |ui| sub(ui, "Dichroic"));
                });
                for (di, d) in l.detectors.iter().enumerate() {
                    ui.horizontal(|ui| {
                        cell(ui, 34.0, |ui| ui.add(egui::Label::new(RichText::new(d.name.as_str()).strong().size(12.0)).truncate()));
                        if let Some(f) = edit_field(ui, egui::Id::new(("pb_f", li, di)), d.filter.label(), fw - 8.0, "450/50", Filter::parse) {
                            let mut c = cyt.clone();
                            c.lasers[li].detectors[di].filter = f;
                            acts.push(Act::Cytometer(c, String::new()));
                        }
                        let shown = d.dichroic.map(|x| format!("{x:.0} LP")).unwrap_or_default();
                        let parse = |t: &str| {
                            let t = t.trim();
                            if t.is_empty() || t.eq_ignore_ascii_case("none") {
                                return Some(None);
                            }
                            match Filter::parse(t).or_else(|| Filter::parse(&format!("{t} LP"))) {
                                Some(Filter::LongPass { edge }) => Some(Some(edge)),
                                _ => None,
                            }
                        };
                        if let Some(x) = edit_field(ui, egui::Id::new(("pb_d", li, di)), shown, fw - 8.0, "none", parse) {
                            let mut c = cyt.clone();
                            c.lasers[li].detectors[di].dichroic = x;
                            acts.push(Act::Cytometer(c, String::new()));
                        }
                        if icons::close_button(ui, &format!("Remove {}", d.name)).clicked() {
                            let mut c = cyt.clone();
                            c.lasers[li].detectors.remove(di);
                            acts.push(Act::Cytometer(c, format!("Removed {}.", d.name)));
                        }
                    });
                }
                if ui.small_button("+ Detector").on_hover_text(format!("Add a detector on the {} laser", l.name)).clicked() {
                    let mut c = cyt.clone();
                    let pre: String = l.detectors.first().map(|d| d.name.trim_end_matches(|ch: char| ch.is_ascii_digit()).to_string()).unwrap_or_else(|| l.name.chars().next().unwrap_or('D').to_uppercase().to_string());
                    let mut n = l.detectors.len() + 1;
                    while l.detectors.iter().any(|d| d.name == format!("{pre}{n}")) {
                        n += 1;
                    }
                    let edge = (l.nm + 40.0).min(880.0);
                    c.lasers[li].detectors.push(pb::Detector { name: format!("{pre}{n}"), filter: Filter::BandPass { centre: edge, width: 30.0 }, dichroic: None });
                    acts.push(Act::Cytometer(c, format!("Added {pre}{n}: set its filter.")));
                }
            });
            ui.add_space(4.0);
        }
        ui.horizontal(|ui| {
            let name_id = egui::Id::new("pb_new_laser_name");
            let nm_id = egui::Id::new("pb_new_laser_nm");
            let mut name: String = ui.data_mut(|d| d.get_temp(name_id)).unwrap_or_default();
            let mut nm: String = ui.data_mut(|d| d.get_temp(nm_id)).unwrap_or_default();
            // the name field takes what the nm field (34 + 8 margin), the button and two spaces leave
            let sp = ui.spacing().item_spacing.x;
            let btn = ui.fonts(|f| f.layout_no_wrap("+ Laser".into(), egui::TextStyle::Button.resolve(ui.style()), theme::text()).size().x) + 2.0 * ui.spacing().button_padding.x;
            let name_w = (ui.available_width() - 42.0 - btn - 2.0 * sp - 8.0).floor().max(60.0);
            ui.add(egui::TextEdit::singleline(&mut name).desired_width(name_w).hint_text("Laser name"));
            ui.add(egui::TextEdit::singleline(&mut nm).desired_width(34.0).hint_text("nm"));
            let v = nm.trim().parse::<f64>().ok().filter(|v| (300.0..=900.0).contains(v));
            if ui.add_enabled(v.is_some(), egui::Button::new("+ Laser")).clicked() {
                let mut c = cyt.clone();
                let label = if name.trim().is_empty() { format!("{:.0} nm", v.unwrap()) } else { name.trim().to_string() };
                c.lasers.push(pb::Laser { name: label.clone(), nm: v.unwrap(), power_mw: None, detectors: Vec::new() });
                acts.push(Act::Cytometer(c, format!("Added the {label} laser: add its detectors.")));
                name.clear();
                nm.clear();
            }
            ui.data_mut(|d| {
                d.insert_temp(name_id, name);
                d.insert_temp(nm_id, nm);
            });
        });
        theme::caption(ui, "Filters as 450/50 (band-pass), 750 LP or 500 SP. The dichroic is kept with the detector; the prediction uses the filter alone.");
    }

    fn pb_vendors(&self, ui: &mut egui::Ui, prods: &crate::antibody_products::Loaded, acts: &mut Vec<Act>) {
        let p = &prods.products;
        if p.is_empty() {
            theme::caption(ui, format!("No product list: fluorochromes come from the dye database. Put product lists in {}.", crate::antibody_products::where_text()));
        } else {
            let all = self.pb.derived.vendors.len();
            for (v, n) in self.pb.derived.vendors.iter().take(if self.pb.all_vendors { all } else { 12 }) {
                ui.horizontal(|ui| {
                    let mut on = !self.pb.excluded.contains(v);
                    let w = ui.available_width() - 40.0;
                    ui.allocate_ui_with_layout(Vec2::new(w, 18.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.set_width(w);
                        if ui.checkbox(&mut on, "").changed() {
                            acts.push(Act::Vendor(v.clone(), on));
                        }
                        ui.add(egui::Label::new(v.as_str()).truncate());
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new(n.to_string()).size(11.0).color(theme::muted())));
                });
            }
            ui.horizontal(|ui| {
                if ui.small_button("All").clicked() {
                    acts.push(Act::VendorsAll);
                }
                if ui.small_button("None").clicked() {
                    acts.push(Act::VendorsNone);
                }
                if all > 12 && ui.small_button(if self.pb.all_vendors { "Show 12".to_string() } else { format!("Show all {all}") }).clicked() {
                    acts.push(Act::AllVendors(!self.pb.all_vendors));
                }
            });
            let sp = if self.pb.species == "mouse" { "Anti-mouse" } else { "Anti-human" };
            theme::caption(ui, format!("{sp} conjugates, cross-reactive clones included.{} Source: {}{}.", if self.pb.any_dye { " Used for the antigens the list has; the others take any fluorochrome." } else { " Common fluorochromes are preferred when the panel is about as good." }, p.source, if p.retrieved.is_empty() { String::new() } else { format!(", {}", p.retrieved) }));
        }
    }

    // ---------------------------------------------------------------- the Panel tab

    fn pb_panel(&mut self, ui: &mut egui::Ui, lib: &DyeLibrary, prods: &Products, acts: &mut Vec<Act>) {
        self.pb_sum_bar(ui, acts);
        if self.pb_current().is_none() && self.pb.try_move.is_none() {
            // nothing is placed yet: the rows are the work to do, so they come first and the empty instrument after
            self.pb_sheet(ui, lib, prods, acts);
        }
        let ready = self.pb_current().is_some() || self.pb.try_move.is_some();
        let w = ui.available_width();
        let side_w = 320.0;
        // beside the instrument when there is room, else the two under it
        if w >= 900.0 {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let mw = w - side_w - 8.0;
                ui.allocate_ui_with_layout(Vec2::new(mw, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(mw);
                    self.pb_imap(ui, lib, acts);
                    if ready {
                        self.pb_sheet(ui, lib, prods, acts);
                    }
                });
                ui.allocate_ui_with_layout(Vec2::new(side_w, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(side_w);
                    // what was just clicked is answered at the top, not below the fold
                    self.pb_selected(ui, lib, prods, acts);
                    self.pb_checks(ui, lib, acts);
                });
            });
        } else {
            self.pb_imap(ui, lib, acts);
            self.pb_selected(ui, lib, prods, acts);
            if ready {
                self.pb_sheet(ui, lib, prods, acts);
            }
            self.pb_checks(ui, lib, acts);
        }
        if let Some((list, p)) = self.pb_placed(lib).filter(|(l, _)| l.len() >= 2) {
            // one per detector: a viability dye in the dump channel is read together with the dump
            let first: Vec<usize> = (0..list.len()).filter(|&j| !p.primary[..j].contains(&p.primary[j])).collect();
            let names: Vec<String> = first.iter().map(|&j| list[j].1.clone()).collect();
            let sig: Vec<Vec<f64>> = first.iter().map(|&j| p.signature(j)).collect();
            let d = sig[0].len();
            let m: Vec<f64> = (0..d).flat_map(|i| sig.iter().map(move |s| s[i])).collect();
            card(ui, "Spread of the negatives, alone and in the panel", |_| {}, |ui| super::measure_view::spread_widths(ui, "builder", &names, &m, d));
        }
        self.pb_similarity(ui, lib);
        self.pb_spectra(ui, lib);
    }

    fn pb_sheet(&self, ui: &mut egui::Ui, lib: &DyeLibrary, prods: &Products, acts: &mut Vec<Act>) {
        let rows = format!("{} rows · {} detectors", self.pb.markers.len(), self.pb.cyt.detector_count());
        card(
            ui,
            "Panel",
            |ui| theme::caption(ui, rows),
            |ui| {
                let w = ui.available_width();
                ui.spacing_mut().item_spacing.x = 6.0;
                let sp = 6.0;
                // adding comes first: under a long panel it was a scroll away from the suggestions it opens
                ui.horizontal_wrapped(|ui| {
                    let mut t: String = ui.data_mut(|d| d.get_temp(egui::Id::new("pb_add_text"))).unwrap_or_default();
                    let r = ui.add(egui::TextEdit::singleline(&mut t).desired_width(220.0).hint_text("Antigen: type CD279 or PD-1"));
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.button("+ Antigen").clicked() || enter {
                        acts.push(Act::AddMarker(t.clone()));
                    }
                    ui.data_mut(|d| d.insert_temp(egui::Id::new("pb_add_text"), t));
                    let has_dump = self.pb.markers.iter().any(|m| matches!(m.kind, Kind::Dump(_)));
                    if ui.button("+ Viability").on_hover_text("A dead-cell stain: fixable when anything is stained inside the cell; it can share the dump channel").clicked() {
                        acts.push(Act::AddRow(Kind::Viability { fixable: false, in_dump: has_dump }));
                    }
                    if ui.add_enabled(!has_dump, egui::Button::new("+ Dump")).on_hover_text("Several exclusion antibodies (such as CD14, CD19, CD56) on one fluorochrome, in one detector").on_disabled_hover_text("The panel has a dump channel: add antigens to it").clicked() {
                        acts.push(Act::AddRow(Kind::Dump(Vec::new())));
                    }
                    if ui.button("+ Keep a detector free").on_hover_text("For a fluorescent protein, beads, or simply empty: no fluorochrome is put there").clicked() {
                        acts.push(Act::AddRow(Kind::Reserved(None)));
                    }
                    if ui.button("+ Reporter").on_hover_text("A fluorescent protein (GFP, mCherry…) or a proliferation dye (CFSE, CellTrace…)").clicked() {
                        acts.push(Act::AddRow(Kind::Reporter));
                    }
                });
                let q = ui.data_mut(|d| d.get_temp::<String>(egui::Id::new("pb_add_text"))).unwrap_or_default();
                self.pb_add_suggestions(ui, prods, &q, acts);
                ui.add_space(6.0);
                // one line per row: all of it when it fits; beside the selected row's card, which has the antigens on
                // the same cells and the products, without those two; in a narrow window two lines
                let (wk, wc, wp, wi, wr) = (88.0, 94.0, 94.0, 42.0, 24.0);
                let (mut ws, mut wf, mut wt, mut wb) = (150.0, 160.0, 88.0, 130.0);
                let fixed = wk + wc + wp + wi + wr;
                let wide = w >= fixed + 120.0 + ws + wf + wt + wb + 9.0 * sp;
                let (short_f, short_t) = (150.0, 74.0);
                let short = !wide && w >= fixed + 100.0 + short_f + short_t + 7.0 * sp;
                let wn = if short {
                    let spare = w - (fixed + 100.0 + short_f + short_t + 7.0 * sp);
                    (wf, wt) = (short_f + spare * 0.5, short_t);
                    100.0 + spare * 0.5
                } else if wide {
                    let spare = w - (fixed + 120.0 + ws + wf + wt + wb + 9.0 * sp);
                    ws += spare * 0.3;
                    wf += spare * 0.25;
                    wb += spare * 0.1;
                    120.0 + spare * 0.35
                } else {
                    let rest = w - wt - 3.0 * sp;
                    wf = rest * 0.4;
                    ws = rest * 0.3;
                    wb = rest * 0.3;
                    (w - fixed - 5.0 * sp).max(90.0)
                };
                let head = |ui: &mut egui::Ui, w: f32, t: &str| cell(ui, w, |ui| ui.add(egui::Label::new(RichText::new(t).size(11.5).color(theme::muted())).truncate()));
                ui.horizontal(|ui| {
                    head(ui, wk, "Kind");
                    head(ui, wn, "Row");
                    head(ui, wc, "Class").on_hover_text(CLASS_TIP);
                    head(ui, wp, "Priority").on_hover_text("When not every row fits, the lowest priority gives way first");
                    head(ui, wi, "Inside").on_hover_text("Stained inside the cell, after fixation and permeabilization");
                    if wide {
                        head(ui, ws, "Same cells as");
                        head(ui, wf, "Fluorochrome");
                        head(ui, wt, "Detector");
                        head(ui, wb, "Sold");
                    } else if short {
                        head(ui, wf, "Fluorochrome");
                        head(ui, wt, "Detector").on_hover_text("With what it collects of the fluorochrome");
                    }
                });
                theme::rule(ui);
                for (i, m) in self.pb.markers.iter().enumerate() {
                    let offers = self.pb.derived.offers.get(i).map(Vec::len).unwrap_or(0);
                    let from_db = self.pb.derived.from_db.get(i).copied().unwrap_or(false);
                    let first = |ui: &mut egui::Ui, acts: &mut Vec<Act>| {
                        cell(ui, wk, |ui| {
                            theme::combo(("pb_kind", i)).width(wk - 2.0).selected_text(RichText::new(m.kind.label()).size(12.0)).show_ui(ui, |ui| {
                                for k in [Kind::Antigen, Kind::Viability { fixable: false, in_dump: false }, Kind::Dump(Vec::new()), Kind::Reserved(None), Kind::Reporter] {
                                    let on = std::mem::discriminant(&k) == std::mem::discriminant(&m.kind);
                                    if ui.selectable_label(on, k.label()).clicked() && !on {
                                        acts.push(Act::Kind(i, k));
                                    }
                                }
                            });
                        });
                        cell(ui, wn, |ui| {
                            self.pb_name_cell(ui, i, offers, from_db, acts);
                            self.pb_shared_sub(ui, i);
                        });
                        cell(ui, wc, |ui| {
                            if !m.kind.takes_dye() {
                                return;
                            }
                            theme::combo(("pb_class", i)).width(wc - 2.0).selected_text(RichText::new(class_label(m.density)).size(12.0)).show_ui(ui, |ui| {
                                for d in [Density::Bright, Density::Medium, Density::Dim] {
                                    if ui.selectable_label(m.density == d, format!("{} ({})", class_label(d), d.word())).clicked() && m.density != d {
                                        acts.push(Act::Density(i, d));
                                    }
                                }
                                ui.set_max_width(260.0);
                                theme::caption(ui, CLASS_TIP);
                            });
                        });
                        cell(ui, wp, |ui| {
                            if !m.kind.takes_dye() {
                                return;
                            }
                            theme::combo(("pb_prio", i)).width(wp - 2.0).selected_text(RichText::new(m.priority.label()).size(12.0)).show_ui(ui, |ui| {
                                for p in Priority::ALL {
                                    let tip = match p {
                                        Priority::Must => "Lineage and backbone: left out only when nothing else can give way",
                                        Priority::Wanted => "Left out after everything optional, before any must have",
                                        Priority::Optional => "Left out first when not every row fits",
                                    };
                                    if ui.selectable_label(m.priority == p, p.label()).on_hover_text(tip).clicked() && m.priority != p {
                                        acts.push(Act::Priority(i, p));
                                    }
                                }
                            });
                        });
                        cell(ui, wi, |ui| {
                            if !matches!(m.kind, Kind::Antigen | Kind::Dump(_)) {
                                return;
                            }
                            let mut v = m.intracellular;
                            if ui.checkbox(&mut v, "").on_hover_text("Stained inside the cell, after fixation and permeabilization: tandem dyes and viability dyes are checked for it").changed() {
                                acts.push(Act::Inside(i, v));
                            }
                        });
                    };
                    let got = |ui: &mut egui::Ui, acts: &mut Vec<Act>| {
                        cell(ui, wf, |ui| self.pb_fluor_cell(ui, lib, i, wf, acts));
                        cell(ui, wt, |ui| self.pb_det_cell(ui, i));
                        cell(ui, wb, |ui| self.pb_sold_cell(ui, prods, i, acts));
                    };
                    let same = |ui: &mut egui::Ui, acts: &mut Vec<Act>| {
                        cell(ui, ws, |ui| self.pb_same_cell(ui, i, ws, acts));
                    };
                    let remove = |ui: &mut egui::Ui, acts: &mut Vec<Act>| {
                        if icons::close_button(ui, &format!("Remove {}", m.name)).clicked() {
                            acts.push(Act::RmMarker(i));
                        }
                    };
                    // the selected row's fill goes under what is drawn after it
                    let under = ui.painter().add(egui::Shape::Noop);
                    let top = ui.cursor().top();
                    ui.add_space(3.0);
                    if wide {
                        ui.horizontal_top(|ui| {
                            first(ui, acts);
                            same(ui, acts);
                            got(ui, acts);
                            remove(ui, acts);
                        });
                    } else if short {
                        ui.horizontal_top(|ui| {
                            first(ui, acts);
                            cell(ui, wf, |ui| self.pb_fluor_cell(ui, lib, i, wf, acts));
                            cell(ui, wt, |ui| self.pb_det_short(ui, i));
                            remove(ui, acts);
                        });
                    } else {
                        ui.horizontal_top(|ui| {
                            first(ui, acts);
                            remove(ui, acts);
                        });
                        ui.horizontal_top(|ui| {
                            got(ui, acts);
                            same(ui, acts);
                        });
                    }
                    ui.add_space(3.0);
                    if self.pb.sel == Some(i) {
                        let r = Rect::from_min_max(Pos2::new(ui.min_rect().left() - 4.0, top), Pos2::new(ui.min_rect().left() + w + 4.0, ui.cursor().top()));
                        ui.painter().set(under, egui::Shape::rect_filled(r, 3.0_f32, theme::accent_dim()));
                    }
                    theme::rule(ui);
                }
            },
        );
    }

    /// What the user is typing, matched against the antigen table (names, CD numbers, other names, cell types) and
    /// the product list: one line each, with what it marks and how many fluorochromes are sold for it.
    fn pb_add_suggestions(&self, ui: &mut egui::Ui, prods: &Products, q: &str, acts: &mut Vec<Act>) {
        if q.trim().is_empty() {
            return;
        }
        let in_panel = |n: &str| self.pb.markers.iter().any(|m| antigens::same(&m.name, n));
        let sold = |n: &str| {
            let mut d: Vec<&str> = products_for(prods, n).into_iter().filter(|p| !p.discontinued && reacts(p, &self.pb.species)).map(|p| p.dye.as_str()).collect();
            d.sort_unstable();
            d.dedup();
            d.len()
        };
        let mut rows: Vec<(String, String, String)> = Vec::new();
        for a in antigens::search(q, 8) {
            if in_panel(a.name) {
                continue;
            }
            rows.push((a.name.to_string(), a.aliases.iter().take(3).copied().collect::<Vec<_>>().join(" · "), a.cells.to_string()));
        }
        let ql = antigens::key(q);
        for a in self.pb.derived.antigens.iter().filter(|a| antigens::key(a).contains(&ql) && antigens::find(a).is_none()).take(4) {
            rows.push((a.clone(), String::new(), "in the product list".into()));
        }
        if rows.is_empty() {
            theme::caption(ui, format!("Not in the antigen table: + Add puts {} in as typed.", q.trim()));
            return;
        }
        egui::Frame::none().fill(theme::input()).stroke(Stroke::new(1.0_f32, theme::line())).rounding(4.0_f32).inner_margin(egui::Margin::symmetric(6.0, 4.0)).show(ui, |ui| {
            for (name, other, cells) in rows {
                let n = sold(&name);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let b = ui.add(egui::Button::new(RichText::new(name.as_str()).strong()).small()).on_hover_text(format!("Add {name}"));
                    if !other.is_empty() {
                        ui.label(RichText::new(other).size(11.0).color(theme::muted()));
                    }
                    ui.add(egui::Label::new(RichText::new(cells).size(11.0).color(theme::muted())).truncate());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let t = if n > 0 { format!("{n} fluorochromes sold") } else { "not in the product list".into() };
                        ui.label(RichText::new(t).size(11.0).color(if n > 0 { theme::muted() } else { theme::faint() }));
                    });
                    if b.clicked() {
                        acts.push(Act::AddMarker(name.clone()));
                    }
                });
            }
        });
    }

    /// The first cell of a row: its name and, by kind, what it holds and its own settings.
    fn pb_name_cell(&self, ui: &mut egui::Ui, i: usize, offers: usize, from_db: bool, acts: &mut Vec<Act>) {
        let m = &self.pb.markers[i];
        let known = antigens::find(&m.name);
        let left_out = self.pb_current().is_some_and(|r| r.unplaced.iter().any(|u| u.0 == i));
        let text = RichText::new(m.name.as_str()).strong();
        let name = ui.add(egui::Label::new(if left_out { text.color(theme::warn()) } else { text }).truncate().selectable(false).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
        if name.clicked() {
            acts.push(Act::Select(Some(i)));
        }
        if let Some(a) = known.filter(|_| m.kind == Kind::Antigen) {
            let other = if a.name != m.name { format!("{} · ", a.name) } else { String::new() };
            name.on_hover_text(format!("{other}{}{}", a.cells, if a.aliases.is_empty() { String::new() } else { format!("\nAlso: {}", a.aliases.join(", ")) }));
        }
        match &m.kind {
            Kind::Antigen => {
                let offer = if from_db { format!("{offers} fluorochromes on offer from the dye database: no product for this species is in the list. Search the web to check one is sold.") } else { format!("{offers} fluorochromes the selected vendors sell conjugated to it") };
                sub(ui, known.map_or_else(|| format!("{offers} fluorochromes on offer"), |a| a.cells.to_string())).on_hover_text(offer);
            }
            Kind::Viability { fixable, in_dump } => {
                sub(ui, format!("{offers} viability dyes"));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let mut f = *fixable;
                    if ui.checkbox(&mut f, RichText::new("fixable").size(11.0)).on_hover_text("An amine-reactive dye that survives fixation; otherwise DNA dyes such as 7-AAD and DAPI are offered too").changed() {
                        acts.push(Act::Fixable(i, f));
                    }
                    let mut d = *in_dump;
                    if ui.checkbox(&mut d, RichText::new("in dump").size(11.0)).on_hover_text("Read in the dump channel's detector: one channel for dead cells and excluded lineages").changed() {
                        acts.push(Act::InDump(i, d));
                    }
                });
            }
            Kind::Dump(members) => {
                let id = egui::Id::new(("pb_dump", i));
                let mut t: String = ui.data_mut(|d| d.get_temp(id)).unwrap_or_else(|| members.join(", "));
                let r = ui.add(egui::TextEdit::singleline(&mut t).desired_width(ui.available_width()).hint_text("CD14, CD19, CD56").font(egui::TextStyle::Small));
                if r.lost_focus() {
                    acts.push(Act::DumpMembers(i, t.clone()));
                    ui.data_mut(|d| d.remove::<String>(id));
                } else if r.has_focus() {
                    ui.data_mut(|d| d.insert_temp(id, t));
                }
                r.on_hover_text("The antigens excluded together, separated by commas: one fluorochrome sold for all of them");
                sub(ui, if from_db { format!("{offers} from the dye database") } else { format!("{offers} sold for all of them") });
            }
            Kind::Reserved(at) => {
                let label = at.and_then(|(l, d)| self.pb.cyt.lasers.get(l).and_then(|x| x.detectors.get(d)).map(|x| format!("{} {}", x.name, x.filter.label()))).unwrap_or_else(|| "Choose the detector".into());
                theme::combo(("pb_free", i)).width(wa_width(ui)).selected_text(RichText::new(label).size(11.0)).show_ui(ui, |ui| {
                    for (l, laser) in self.pb.cyt.lasers.iter().enumerate() {
                        for (d, x) in laser.detectors.iter().enumerate() {
                            if ui.selectable_label(*at == Some((l, d)), format!("{} {} ({:.0} nm)", x.name, x.filter.label(), laser.nm)).clicked() {
                                acts.push(Act::Reserve(i, Some((l, d))));
                            }
                        }
                    }
                });
            }
            Kind::Reporter => {
                sub(ui, format!("{offers} fluorescent proteins and proliferation dyes")).on_hover_text("Click its fluorochrome to choose the one you use");
            }
        }
    }

    fn pb_fluor_cell(&self, ui: &mut egui::Ui, lib: &DyeLibrary, i: usize, w: f32, acts: &mut Vec<Act>) {
        let m = &self.pb.markers[i];
        let lock = &self.pb.markers[self.pb_lead(i)].lock;
        let res = self.pb_current();
        if let Kind::Reserved(at) = m.kind {
            let why = res.and_then(|r| r.unplaced.iter().find(|u| u.0 == i).map(|u| u.1.clone()));
            match (at, why) {
                (_, Some(why)) => ui.label(RichText::new(why).size(11.5).color(theme::warn())),
                (Some(_), None) => ui.label(RichText::new("kept free").color(theme::muted())),
                (None, None) => ui.label(RichText::new("—").color(theme::faint())),
            };
            return;
        }
        let (label, col, warn) = match (res, lock) {
            (Some(r), _) => match &r.assign[i] {
                Some(d) => (d.clone(), Some(self.pb.colour(lib, d)), false),
                None => ("Not placed".to_string(), None, true),
            },
            (None, Some(l)) => (l.clone(), Some(self.pb.colour(lib, l)), false),
            (None, None) => {
                ui.label(RichText::new("—").color(theme::faint()));
                return;
            }
        };
        let popup = egui::Id::new(("pb_alts", i));
        let resp = egui::Frame::none().fill(theme::input()).stroke(Stroke::new(1.0_f32, if lock.is_some() { theme::accent() } else { theme::line() })).rounding(4.0_f32).inner_margin(egui::Margin::symmetric(6.0, 2.0)).show(ui, |ui| {
            ui.set_width(w - 14.0);
            ui.horizontal(|ui| {
                if lock.is_some() {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
                    icons::paint(ui.painter(), r, Icon::Lock, theme::accent());
                }
                match col {
                    Some(c) => swatch(ui, c),
                    None => {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
                        icons::paint(ui.painter(), r, Icon::Warning, theme::warn());
                    }
                }
                let whole = text_w(ui, &label, 13.0) <= ui.available_width();
                let label = if whole { label.clone() } else { short_dye(&label) };
                ui.add(egui::Label::new(RichText::new(label.as_str()).color(if warn { theme::warn() } else { theme::text() })).truncate().selectable(false));
            });
        });
        let resp = ui.interact(resp.response.rect, popup.with("btn"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let tip = match res.and_then(|r| r.unplaced.iter().find(|u| u.0 == i)) {
            Some((_, why)) => format!("Not placed: {why}. Click for every fluorochrome on offer."),
            None => format!("{}Other fluorochromes for {}", if lock.is_some() { "Chosen by you. " } else { "" }, m.name),
        };
        let resp = resp.on_hover_text(tip);
        if resp.clicked() {
            if res.is_none() {
                acts.push(Act::Suggest);
            } else {
                acts.push(Act::Select(Some(i)));
                ui.memory_mut(|mem| mem.toggle_popup(popup));
            }
        }
        let Some(r) = res else { return };
        egui::popup_below_widget(ui, popup, &resp, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            ui.set_min_width(580.0);
            let alts = &r.alternatives[i];
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} · {} · {} fluorochromes on offer", m.name, m.density.word(), alts.len())).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| theme::caption(ui, "best first"));
            });
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                egui::Grid::new(("pb_alt_grid", i)).num_columns(7).spacing([12.0, 3.0]).striped(true).show(ui, |ui| {
                    for (h, tip) in [
                        ("Fluorochrome", ""),
                        ("Emission", "Its light from 400 to 850 nm. Filled: what the filter of its detector lets through"),
                        ("Detector", ""),
                        ("Signal", "What this laser and filter collect of it"),
                        ("Brightness", ""),
                        ("vs. panel", "How the panel score changes with it; −0 is as good"),
                        ("", ""),
                    ] {
                        let r = ui.label(RichText::new(h).size(11.5).color(theme::muted()));
                        if !tip.is_empty() {
                            r.on_hover_text(tip);
                        }
                    }
                    ui.end_row();
                    if alts.is_empty() {
                        ui.label(RichText::new("No selected vendor sells this antigen conjugated.").color(theme::muted()));
                        ui.end_row();
                    }
                    for a in alts {
                        let now = r.assign[i].as_deref() == Some(a.dye.as_str());
                        let l = &self.pb.cyt.lasers[a.detector.0];
                        let d = &l.detectors[a.detector.1];
                        let row = ui.horizontal(|ui| {
                            swatch(ui, self.pb.colour(lib, &a.dye));
                            ui.add(egui::SelectableLabel::new(now, a.dye.as_str()))
                        });
                        let (er, _) = ui.allocate_exact_size(Vec2::new(92.0, 20.0), egui::Sense::hover());
                        if ui.is_rect_visible(er) {
                            self.pb.draw_emission(ui.painter(), er, lib, &a.dye, a.detector);
                        }
                        ui.label(format!("{} {}", d.name, d.filter.label()));
                        ui.label(RichText::new(pct(a.signal)).color(if a.weak { theme::warn() } else { theme::text() }));
                        bright_dots(ui, a.brightness);
                        let why = if now {
                            "in the panel".to_string()
                        } else if let Some(k) = a.clash {
                            format!("moves {}", self.pb.markers[k].name)
                        } else if a.weak {
                            "weak signal".into()
                        } else {
                            match a.delta {
                                Some(x) if x >= -0.005 => "as good".into(),
                                Some(x) => format!("−{:.2}", -x),
                                None => String::new(),
                            }
                        };
                        ui.label(RichText::new(why).size(11.5).color(theme::muted()));
                        if matches!(m.kind, Kind::Antigen | Kind::Dump(_)) {
                            if icons::button(ui, Icon::Search, 16.0, false, &format!("Search the web for {} on {}", m.name, a.dye)).clicked() {
                                acts.push(Act::Search(self.pb_query(i, &a.dye)));
                            }
                        } else {
                            ui.label("");
                        }
                        ui.end_row();
                        let hover = format!("{} on {}{}", a.dye, d.name, a.clash.map(|k| format!(": {} is on this fluorochrome or detector and would move", self.pb.markers[k].name)).unwrap_or_default());
                        if row.inner.on_hover_text(hover).clicked() {
                            if !(now && lock.is_some()) {
                                acts.push(Act::Lock(i, Some(a.dye.clone())));
                            }
                            ui.memory_mut(|mem| mem.close_popup());
                        }
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                theme::caption(ui, format!("Picking one keeps it for {} and fits the rest around it.", m.name));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_enabled(lock.is_some(), egui::Button::new("Let StreamFLOW choose")).clicked() {
                        acts.push(Act::Lock(i, None));
                        ui.memory_mut(|mem| mem.close_popup());
                    }
                });
            });
        });
    }

    /// The detector and what it collects, on one short line.
    fn pb_det_short(&self, ui: &mut egui::Ui, i: usize) {
        let kept = if let Kind::Reserved(at) = self.pb.markers[i].kind { at } else { None };
        let why = self.pb_current().and_then(|r| r.why[i].as_ref());
        let Some(det) = why.map(|w| w.detector).or(kept).filter(|d| self.pb.cyt.lasers.get(d.0).is_some_and(|l| d.1 < l.detectors.len())) else {
            ui.label(RichText::new("—").color(theme::faint()));
            return;
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.label(RichText::new(self.pb.cyt.detector(det).name.as_str()).strong());
            if let Some(w) = why {
                ui.label(RichText::new(pct(w.signal)).size(11.0).color(if w.signal < 0.5 { theme::warn() } else { theme::muted() }));
            }
        })
        .response
        .on_hover_text(self.pb_det_text(det));
    }

    fn pb_det_cell(&self, ui: &mut egui::Ui, i: usize) {
        if let Kind::Reserved(Some((l, d))) = self.pb.markers[i].kind {
            if let Some(x) = self.pb.cyt.lasers.get(l).and_then(|x| x.detectors.get(d)) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(RichText::new(x.name.as_str()).strong());
                    ui.label(RichText::new(x.filter.label()).color(theme::muted()));
                });
                sub(ui, format!("{:.0} nm · nothing placed here", self.pb.cyt.lasers[l].nm));
                return;
            }
        }
        let Some(w) = self.pb_current().and_then(|r| r.why[i].as_ref()) else {
            ui.label(RichText::new("—").color(theme::faint()));
            return;
        };
        let l = &self.pb.cyt.lasers[w.detector.0];
        let d = &l.detectors[w.detector.1];
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(RichText::new(d.name.as_str()).strong());
            ui.add(egui::Label::new(RichText::new(d.filter.label()).color(theme::muted())).truncate());
        });
        let t = RichText::new(format!("{:.0} nm · signal {}", l.nm, pct(w.signal))).size(11.0).color(if w.signal < 0.5 { theme::warn() } else { theme::muted() });
        ui.add(egui::Label::new(t).truncate()).on_hover_text("What this laser and filter collect of the fluorochrome, against a standard set-up (full excitation, a 40 nm band at its emission peak); laser power is left out, as the brightness rating already describes it");
    }

    /// The web search for row `i` on `dye`: its antigen (each antigen of a dump channel), the dye, the species.
    pub(super) fn pb_query(&self, i: usize, dye: &str) -> String {
        let m = &self.pb.markers[i];
        let names: Vec<&str> = match &m.kind {
            Kind::Dump(members) if !members.is_empty() => members.iter().map(String::as_str).collect(),
            _ => vec![m.name.as_str()],
        };
        crate::web_search::query(&names, dye, &self.pb.species)
    }

    pub(super) fn pb_prod_cell(&self, ui: &mut egui::Ui, prods: &Products, i: usize, w: f32, acts: &mut Vec<Act>) {
        let m = &self.pb.markers[i];
        let search = |ui: &mut egui::Ui, acts: &mut Vec<Act>, dye: &str| {
            let tip = if dye.is_empty() { format!("Search the web for anti-{} {} antibodies", self.pb.species, m.name) } else { format!("Search the web for anti-{} {} on {dye}: check it is sold", self.pb.species, m.name) };
            if icons::button(ui, Icon::Search, 18.0, false, &tip).clicked() {
                acts.push(Act::Search(self.pb_query(i, dye)));
            }
        };
        match &m.kind {
            Kind::Reserved(_) => return,
            Kind::Viability { .. } | Kind::Reporter => {
                sub(ui, if self.pb_current().and_then(|r| r.assign[i].as_ref()).is_some() { "a dye, not an antibody" } else { "—" });
                return;
            }
            Kind::Antigen | Kind::Dump(_) => {}
        }
        let Some(d) = self.pb_current().and_then(|r| r.assign[i].clone()) else {
            if m.kind != Kind::Antigen {
                sub(ui, "—");
                return;
            }
            let any = products_for(prods, &m.name).iter().any(|p| reacts(p, &self.pb.species));
            ui.horizontal(|ui| {
                search(ui, acts, "");
                sub(ui, if any || self.pb_current().is_none() { "—".to_string() } else { format!("no anti-{} product found", self.pb.species) });
            });
            return;
        };
        if let Kind::Dump(members) = &m.kind {
            let n = members.iter().filter(|a| !self.pb_products(prods, a, &d).is_empty()).count();
            ui.horizontal(|ui| {
                search(ui, acts, &d);
                sub(ui, if members.is_empty() { "add the antigens it excludes".to_string() } else { format!("{n} of {} antigens sold on {d}", members.len()) });
            });
            return;
        }
        if self.pb.derived.from_db.get(i).copied().unwrap_or(false) {
            ui.horizontal(|ui| {
                search(ui, acts, &d);
                sub(ui, "not in the product list: search the web").on_hover_text("This antigen is not in the product list, so its fluorochromes come from the dye database. Search the web to check this conjugate is sold.");
            });
            return;
        }
        let list = self.pb_products(prods, &m.name, &d);
        if list.is_empty() {
            ui.horizontal(|ui| {
                search(ui, acts, &d);
                ui.label(RichText::new("none from the selected vendors").size(12.0).color(theme::warn()));
            });
            return;
        }
        let cur = self.pb.product.get(&m.name).and_then(|r| list.iter().find(|p| &p.rrid == r)).unwrap_or(&list[0]);
        let text = |p: &Product| {
            let cross: Vec<&String> = p.species.iter().filter(|s| !s.eq_ignore_ascii_case(&self.pb.species)).collect();
            let mut t = format!("{} · {}", p.vendor, p.catalogue);
            if !p.clone.is_empty() {
                t += &format!(" · {}", p.clone);
            }
            if !cross.is_empty() {
                t += &format!(" · also {}", cross.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "));
            }
            t
        };
        ui.horizontal(|ui| {
            search(ui, acts, &d);
            theme::combo(("pb_prod", i)).width(w - 30.0).selected_text(text(cur)).show_ui(ui, |ui| {
                for p in &list {
                    if ui.selectable_label(p.rrid == cur.rrid, text(p)).on_hover_text(format!("{} · RRID:{}", p.name, p.rrid)).clicked() {
                        acts.push(Act::Product(m.name.clone(), p.rrid.clone()));
                    }
                }
            });
        });
        let cross: Vec<&String> = cur.species.iter().filter(|s| !s.eq_ignore_ascii_case(&self.pb.species)).collect();
        let mut t = format!("{} product{} · RRID:{}", list.len(), if list.len() > 1 { "s" } else { "" }, cur.rrid);
        if !cross.is_empty() {
            t += &format!(" · cross-reacts: {}", cross.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "));
        }
        sub(ui, t).on_hover_text(cur.name.as_str());
    }

    // ---------------------------------------------------------------- checks

    /// (antigen index, fluorochrome) of every placed antigen, with the prediction of those fluorochromes.
    fn pb_placed(&self, lib: &DyeLibrary) -> Option<(Vec<(usize, String)>, pb::Prediction)> {
        let r = self.pb_current()?;
        // a colour two markers share is one fluorochrome: listed at the first of the pair
        let list: Vec<(usize, String)> = r.assign.iter().enumerate().filter(|(i, _)| self.pb_lead(*i) == *i).filter_map(|(i, d)| d.clone().map(|d| (i, d))).collect();
        let curves: Vec<std::sync::Arc<pb::Curves>> = list.iter().filter_map(|(_, d)| self.pb.curves_of(lib, d)).collect();
        if curves.len() != list.len() || list.is_empty() {
            return None;
        }
        Some((list, pb::predict(&self.pb.cyt, &curves.iter().map(|c| c.as_ref()).collect::<Vec<_>>())))
    }

    fn pb_checks(&self, ui: &mut egui::Ui, lib: &DyeLibrary, acts: &mut Vec<Act>) {
        card(ui, "Panel quality", |_| {}, |ui| {
            let Some(r) = self.pb_current() else {
                theme::caption(ui, if self.pb.result.is_some() { "The inputs changed: suggest again." } else { "No suggestion yet. Press Suggest fluorochromes." });
                return;
            };
            let placed = self.pb_placed(lib);
            let names = |i: usize| self.pb.markers[i].name.as_str();
            let cos = match &placed {
                Some((list, p)) => {
                    let sig: Vec<Vec<f64>> = (0..list.len()).map(|j| p.signature(j)).collect();
                    let cos: Vec<Vec<f64>> = sig.iter().map(|a| sig.iter().map(|b| pb::cosine(a, b)).collect()).collect();
                    cos
                }
                None => Vec::new(),
            };
            let list = placed.as_ref().map(|p| p.0.clone()).unwrap_or_default();
            let takes = self.pb.markers.iter().filter(|m| m.kind.takes_dye()).count();
            let dim: f64 = self.pb.markers.iter().enumerate().filter(|(i, m)| m.density == Density::Dim && r.assign[*i].is_some()).map(|(i, _)| self.pb_received(i)).sum();
            let rare = list.iter().filter(|(i, d)| self.pb.markers[*i].kind == Kind::Antigen && !self.pb.derived.from_db.get(*i).copied().unwrap_or(false) && self.pb.derived_common(d).is_some_and(|a| a < RARELY_SOLD)).count();
            let unrated = list.iter().filter(|(i, _)| r.why[*i].as_ref().is_some_and(|w| w.brightness.is_none())).count();
            let cx = self.pb.spread.as_ref().map_or(1.0, |s| s.complexity);
            let row = |ui: &mut egui::Ui, k: &str, v: String, warn: bool, tip: &str| {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let t = RichText::new(v).size(12.0).strong();
                        ui.label(if warn { t.color(theme::warn()) } else { t });
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let r = ui.add(egui::Label::new(RichText::new(k).size(12.0).color(theme::muted())).truncate());
                            if !tip.is_empty() {
                                r.on_hover_text(tip);
                            }
                        });
                    });
                });
            };
            row(ui, "Rows with a fluorochrome", format!("{} of {takes}", r.placed()), r.placed() < takes, "");
            row(ui, "Spread into tertiary detectors", format!("{dim:.2}"), false, "The sum of what the panel spreads into the detectors of tertiary antigens, as the panel score counts it");
            row(ui, "Complexity index", if cx.is_finite() { format!("{cx:.1}") } else { "∞".into() }, false, "How alike the fluorochromes look to the detectors together (condition number of the predicted signatures): lower is easier to compensate or unmix");
            row(ui, "Rarely sold fluorochromes", rare.to_string(), rare > 0, "Sold for few antigens or by one vendor");
            row(ui, "Not rated for brightness", unrated.to_string(), false, "Counted as 3 of 5");
            ui.add_space(6.0);
            // a warning about one row (`at`): pointing at it lights its detector on the instrument, a click selects it
            let mut go = None;
            let mut line = |ui: &mut egui::Ui, ok: bool, t: String, at: Option<usize>| {
                let under = ui.painter().add(egui::Shape::Noop);
                let r = ui.horizontal_top(|ui| {
                    let (rr, _) = ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                    icons::paint(ui.painter(), rr, if ok { Icon::Check } else { Icon::Warning }, if ok { theme::good() } else { theme::warn() });
                    ui.add(egui::Label::new(RichText::new(t.as_str()).size(12.0).color(if ok { theme::text() } else { theme::warn() })).wrap().selectable(false));
                });
                if let Some(row) = at {
                    let resp = ui.interact(r.response.rect, ui.id().with(("pb_warns", row, t.len())), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.hovered() || resp.has_focus() {
                        ui.painter().set(under, egui::Shape::rect_filled(resp.rect.expand2(Vec2::new(4.0, 1.0)), 3.0_f32, theme::hover()));
                        ui.data_mut(|d| d.insert_temp(egui::Id::new("pb_pointed"), row));
                        ui.ctx().request_repaint();
                    }
                    if resp.clicked() {
                        go = Some(row);
                    }
                }
            };
            for e in &r.check {
                line(ui, false, format!("Rule broken: {e}"), None);
            }
            if r.check.is_empty() {
                let shared = self.pb_shares().len();
                line(ui, true, format!("Each fluorochrome is used once{}, each detector holds one (a viability dye may share the dump channel).", if shared > 0 { ", but for the colours you share" } else { "" }), None);
            }
            for (i, why) in &r.unplaced {
                line(ui, false, format!("{} not placed: {why}.", names(*i)), Some(*i));
            }
            for n in &r.notes {
                line(ui, false, n.clone(), None);
            }
            let co = |a: &str, b: &str| self.pb.pairs.iter().any(|(x, y)| (x == a && y == b) || (x == b && y == a));
            for a in 0..list.len() {
                for b in a + 1..list.len() {
                    if cos[a][b] >= 0.9 {
                        let (ma, mb) = (names(list[a].0), names(list[b].0));
                        line(ui, false, format!("{} ({ma}) and {} ({mb}) look alike (similarity {:.2}){}.", list[a].1, list[b].1, cos[a][b], if co(ma, mb) { ", and they are on the same cells" } else { "" }), Some(list[a].0));
                    }
                }
            }
            for (i, d) in &list {
                let m = &self.pb.markers[*i];
                let w = r.why[*i].as_ref();
                if let Some(b) = w.and_then(|w| w.brightness) {
                    if m.density == Density::Dim && b <= 2 {
                        line(ui, false, format!("{} is dim and {d} is rated {b} of 5: nothing brighter is on offer that fits.", m.name), Some(*i));
                    }
                }
                if let Some(w) = w {
                    if m.lock.is_some() && w.signal < pb::MIN_SIGNAL {
                        line(ui, false, format!("{d}, chosen for {}, gets only {} of its signal on this cytometer.", m.name, pct(w.signal)), Some(*i));
                    }
                    if let Some((v, k)) = w.spill_in {
                        if v >= 0.2 {
                            let det = &self.pb.cyt.detector(w.detector).name;
                            line(ui, false, format!("{} ({}) puts {} of its signal into {det}, the detector of {d} ({}, {}).", r.assign[k].clone().unwrap_or_default(), names(k), pct(v), m.name, m.density.word()), Some(*i));
                        }
                    }
                }
            }
            // a fluorochrome few sell: the suggester prefers common ones, so this one is clearly better here
            if !self.pb.derived.common.is_empty() {
                for (i, d) in &list {
                    let m = &self.pb.markers[*i];
                    if m.kind == Kind::Antigen && m.lock.is_none() && !self.pb.derived.from_db.get(*i).copied().unwrap_or(false) && self.pb.derived.common.get(d).copied().unwrap_or(0.0) < RARELY_SOLD {
                        line(ui, false, format!("{d} ({}) is sold for few antigens or by one vendor: check you can get it, or pick one of its alternatives.", m.name), Some(*i));
                    }
                }
            }
            if let Some(row) = go {
                acts.push(Act::Select(Some(row)));
            }
        });
    }

    /// How alike the placed fluorochromes look on this cytometer, pair by pair.
    fn pb_similarity(&self, ui: &mut egui::Ui, lib: &DyeLibrary) {
        let Some((list, p)) = self.pb_placed(lib).filter(|(l, _)| l.len() >= 2) else { return };
        let sig: Vec<Vec<f64>> = (0..list.len()).map(|j| p.signature(j)).collect();
        let cos: Vec<Vec<f64>> = sig.iter().map(|a| sig.iter().map(|b| pb::cosine(a, b)).collect()).collect();
        card(ui, "Similarity", |_| {}, |ui| self.pb_sim_matrix(ui, &list, &cos));
    }

    fn pb_sim_matrix(&self, ui: &mut egui::Ui, list: &[(usize, String)], cos: &[Vec<f64>]) {
        let n = list.len();
        let lab_w = 58.0;
        let cs = ((ui.available_width() - lab_w) / n as f32).clamp(8.0, 24.0);
        let head_h = 50.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(lab_w + cs * n as f32, head_h + cs * n as f32), egui::Sense::hover());
        super::picture::here(ui, "similarity", "Similarity of the dyes", rect);
        let p = ui.painter_at(rect);
        let font = egui::FontId::proportional(10.5);
        let o = rect.min + Vec2::new(lab_w, head_h);
        for (a, (i, _)) in list.iter().enumerate() {
            let name = theme::elide_middle(ui, &self.pb_label(*i), &font, lab_w - 6.0);
            p.text(Pos2::new(o.x - 4.0, o.y + (a as f32 + 0.5) * cs), egui::Align2::RIGHT_CENTER, name.clone(), font.clone(), theme::muted());
            // shortened first: elide_middle takes the font lock itself, and egui's lock is not re-entrant (taking it
            // inside `ui.fonts` froze the window)
            let short = theme::elide_middle(ui, &self.pb_label(*i), &font, head_h - 4.0);
            let g = ui.fonts(|f| f.layout_no_wrap(short, font.clone(), theme::muted()));
            let pos = Pos2::new(o.x + (a as f32 + 0.5) * cs - g.size().y / 2.0, o.y - 3.0);
            p.add(egui::epaint::TextShape::new(pos, g, theme::muted()).with_angle(-std::f32::consts::FRAC_PI_2));
        }
        let mut hover = None;
        for a in 0..n {
            for b in 0..a {
                let r = Rect::from_min_size(o + Vec2::new(b as f32 * cs, a as f32 * cs), Vec2::splat(cs)).shrink(0.5);
                let c = cos[a][b];
                let fill = if c >= 0.9 { theme::warn_bg() } else { theme::accent().gamma_multiply((c.max(0.0) * 0.45) as f32) };
                p.rect_filled(r, 1.0_f32, fill);
                if c >= 0.05 && cs >= 16.0 {
                    p.text(r.center(), egui::Align2::CENTER_CENTER, format!("{:.0}", c * 100.0), egui::FontId::proportional(9.5), if c >= 0.9 { theme::warn() } else { theme::text() });
                }
                if resp.hover_pos().is_some_and(|h| r.contains(h)) {
                    hover = Some((a, b, c));
                }
            }
            let r = Rect::from_min_size(o + Vec2::new(a as f32 * cs, a as f32 * cs), Vec2::splat(cs)).shrink(0.5);
            p.rect_filled(r, 1.0_f32, theme::raised());
        }
        if let Some((a, b, c)) = hover {
            resp.on_hover_text(format!("{} · {}: {c:.3}", list[a].1, list[b].1));
        }
        theme::caption(ui, "Similarity of the predicted signatures on this cytometer, x100 (90 and over: hard to separate).");
    }

    // ---------------------------------------------------------------- spectra

    fn pb_spectra(&self, ui: &mut egui::Ui, lib: &DyeLibrary) {
        let Some((list, pred)) = self.pb_placed(lib) else { return };
        let cyt = &self.pb.cyt;
        Self::qc_panel(ui, "Panel spectra on this cytometer", "", |ui| {
            let (x0, x1) = (350.0_f64, 820.0_f64);
            let w = ui.available_width();
            let (lw, row_h) = (78.0_f32, 112.0_f32);
            let h = cyt.lasers.len() as f32 * row_h + 18.0;
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::hover());
            super::picture::here(ui, "builder spectra", "Dyes over the detectors", rect);
            let p = ui.painter_at(rect);
            let sx = |nm: f64| rect.left() + lw + ((nm - x0) / (x1 - x0)) as f32 * (w - lw - 8.0);
            let small = egui::FontId::proportional(10.0);
            let curves: Vec<std::sync::Arc<pb::Curves>> = list.iter().filter_map(|(_, d)| self.pb.curves_of(lib, d)).collect();
            for (li, l) in cyt.lasers.iter().enumerate() {
                let y0 = rect.top() + li as f32 * row_h;
                let y1 = y0 + row_h - 16.0;
                let hgt = y1 - y0 - 18.0;
                p.text(Pos2::new(rect.left() + 2.0, y0 + 4.0), egui::Align2::LEFT_TOP, format!("{:.0} nm", l.nm), egui::FontId::proportional(13.0), theme::text());
                p.text(Pos2::new(rect.left() + 2.0, y0 + 22.0), egui::Align2::LEFT_TOP, theme::elide_middle(ui, &l.name, &small, lw - 6.0), small.clone(), theme::muted());
                p.line_segment([Pos2::new(sx(x0), y1), Pos2::new(sx(x1), y1)], Stroke::new(1.0_f32, theme::plot_axis()));
                for d in &l.detectors {
                    let (lo, hi) = d.filter.band();
                    let (a, b) = (lo.max(x0), hi.min(x1));
                    if b <= a {
                        continue;
                    }
                    let r = Rect::from_min_max(Pos2::new(sx(a), y0 + 4.0), Pos2::new(sx(b), y1));
                    p.rect_filled(r, 0.0_f32, colour((a + b) / 2.0).gamma_multiply(0.13));
                    p.text(Pos2::new(r.center().x, y1 + 2.0), egui::Align2::CENTER_TOP, d.name.as_str(), egui::FontId::proportional(9.5), theme::muted());
                }
                if (x0..=x1).contains(&l.nm) {
                    p.line_segment([Pos2::new(sx(l.nm), y0 + 4.0), Pos2::new(sx(l.nm), y1)], Stroke::new(2.0_f32, colour(l.nm)));
                }
                let mut labels: Vec<(f32, f32, String)> = Vec::new();
                for (j, c) in curves.iter().enumerate() {
                    let ex = c.excitation_at(l.nm);
                    let primary = pred.detectors[pred.primary[j]].0 == li;
                    if !primary && ex < 0.1 {
                        continue;
                    }
                    let pts: Vec<Pos2> = c.emission.iter().filter(|q| q.0 >= x0 && q.0 <= x1).map(|q| Pos2::new(sx(q.0), y1 - (q.1 * ex) as f32 * hgt)).collect();
                    if pts.len() < 2 {
                        continue;
                    }
                    let col = colour(c.em_peak);
                    if primary {
                        let mut mesh = egui::Mesh::default();
                        let fill = col.gamma_multiply(0.28);
                        for (k, q) in pts.iter().enumerate() {
                            mesh.colored_vertex(*q, fill);
                            mesh.colored_vertex(Pos2::new(q.x, y1), fill);
                            if k > 0 {
                                let v = (2 * k) as u32;
                                mesh.add_triangle(v - 2, v - 1, v);
                                mesh.add_triangle(v - 1, v, v + 1);
                            }
                        }
                        p.add(egui::Shape::mesh(mesh));
                        p.add(egui::Shape::line(pts.clone(), Stroke::new(1.5_f32, col)));
                        let top = pts.iter().copied().min_by(|a, b| a.y.total_cmp(&b.y)).unwrap_or(pts[0]);
                        labels.push((top.x.min(rect.right() - 20.0), top.y, self.pb_label(list[j].0)));
                    } else {
                        p.extend(egui::Shape::dashed_line(&pts, Stroke::new(1.2_f32, col), 4.0, 3.0));
                    }
                }
                labels.sort_by(|a, b| a.0.total_cmp(&b.0));
                let (mut last, mut bump) = (-1e9_f32, 0.0_f32);
                for (x, y, t) in labels {
                    bump = if x - last < 46.0 { bump + 1.0 } else { 0.0 };
                    last = x;
                    p.text(Pos2::new(x, (y - 4.0 - bump * 11.0).max(y0 + 12.0)), egui::Align2::CENTER_BOTTOM, t, egui::FontId::proportional(11.0), theme::text());
                }
            }
            for nm in (400..=800).step_by(50) {
                p.text(Pos2::new(sx(nm as f64), rect.bottom()), egui::Align2::CENTER_BOTTOM, format!("{nm}"), small.clone(), theme::muted());
            }
            theme::caption(ui, "Each fluorochrome's emission is filled in the row of the laser that reads it, its height the excitation by that laser; dashed where another laser also excites it (10% or more). Shaded bands are the detectors' filters. Predicted from spectra, not measured.");
        });
    }

    // ---------------------------------------------------------------- the Spectra viewer tab

    fn pb_viewer(&mut self, ui: &mut egui::Ui, lib: &DyeLibrary, acts: &mut Vec<Act>) {
        let placed = self.pb_current().is_some_and(|r| r.placed() > 0);
        Self::qc_panel(ui, "Spectra viewer", "", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.pb.viewer_query).desired_width(220.0).hint_text("Add a fluorochrome by name"));
                if ui.add_enabled(placed, egui::Button::new("Show this panel's")).clicked() {
                    acts.push(Act::ViewerPanel);
                }
                if ui.button("Clear").clicked() {
                    acts.push(Act::ViewerClear);
                }
                ui.checkbox(&mut self.pb.viewer_ex, "Excitation");
                ui.checkbox(&mut self.pb.viewer_em, "Emission");
                ui.checkbox(&mut self.pb.viewer_cyt, "Lasers and filters");
            });
            let q = self.pb.viewer_query.trim().to_lowercase();
            if !q.is_empty() {
                let mut seen = BTreeSet::new();
                let hits: Vec<&str> = lib.dyes.iter().filter(|d| d.has_spectra() && d.name.to_lowercase().contains(&q) && seen.insert(d.name.to_lowercase())).take(12).map(|d| d.name.as_str()).collect();
                ui.horizontal_wrapped(|ui| {
                    if hits.is_empty() {
                        theme::caption(ui, "No fluorochrome of that name in the StreamFLOW dye database.");
                    }
                    for h in hits {
                        if ui.small_button(h).clicked() {
                            acts.push(Act::ViewerAdd(h.to_string()));
                        }
                    }
                });
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if self.pb.viewer.is_empty() {
                    theme::caption(ui, "No fluorochrome shown.");
                }
                let sp = ui.spacing().item_spacing.x;
                for (k, n) in self.pb.viewer.iter().enumerate() {
                    let extra = match lib.get(n) {
                        Some(d) => d.ex_max_nm.zip(d.em_max_nm).map(|(x, m)| text_w(ui, &format!("{x:.0}/{m:.0}"), 11.0) + sp).unwrap_or(0.0),
                        None => text_w(ui, "not in the database", 11.0) + sp,
                    };
                    // margin 8, swatch, name, ex/em, the 24-point remove button, margin 2
                    chip_break(ui, 8.0 + 10.0 + sp + text_w(ui, n, 12.0) + sp + extra + 24.0 + 2.0);
                    egui::Frame::none().fill(theme::raised()).rounding(10.0_f32).inner_margin(egui::Margin { left: 8.0, right: 2.0, top: 1.0, bottom: 1.0 }).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            swatch(ui, self.pb.colour(lib, n));
                            ui.label(RichText::new(n.as_str()).size(12.0));
                            if let Some(d) = lib.get(n) {
                                if let (Some(x), Some(m)) = (d.ex_max_nm, d.em_max_nm) {
                                    ui.label(RichText::new(format!("{x:.0}/{m:.0}")).size(11.0).color(theme::muted()));
                                }
                            } else {
                                ui.label(RichText::new("not in the database").size(11.0).color(theme::warn()));
                            }
                            if icons::close_button(ui, &format!("Remove {n}")).clicked() {
                                acts.push(Act::ViewerRm(k));
                            }
                        });
                    });
                }
            });
            ui.add_space(6.0);
            let (x0, x1) = (350.0_f64, 820.0_f64);
            let w = ui.available_width();
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 300.0), egui::Sense::hover());
            super::picture::here(ui, "builder chart", "Panel", rect);
            let p = ui.painter_at(rect);
            let plot = Rect::from_min_max(rect.min + Vec2::new(34.0, 12.0), rect.max - Vec2::new(8.0, 22.0));
            let sx = |nm: f64| plot.left() + ((nm - x0) / (x1 - x0)) as f32 * plot.width();
            let sy = |v: f64| plot.bottom() - v.clamp(0.0, 1.0) as f32 * plot.height();
            let small = egui::FontId::proportional(10.0);
            for k in 0..=4 {
                let v = k as f64 * 0.25;
                p.line_segment([Pos2::new(plot.left(), sy(v)), Pos2::new(plot.right(), sy(v))], Stroke::new(1.0_f32, theme::plot_grid()));
                p.text(Pos2::new(plot.left() - 5.0, sy(v)), egui::Align2::RIGHT_CENTER, format!("{}", k * 25), small.clone(), theme::muted());
            }
            for nm in (400..=800).step_by(50) {
                p.text(Pos2::new(sx(nm as f64), rect.bottom()), egui::Align2::CENTER_BOTTOM, format!("{nm}"), small.clone(), theme::muted());
            }
            if self.pb.viewer_cyt {
                for l in &self.pb.cyt.lasers {
                    for d in &l.detectors {
                        let (lo, hi) = d.filter.band();
                        let (a, b) = (lo.max(x0), hi.min(x1));
                        if b > a {
                            p.rect_filled(Rect::from_min_max(Pos2::new(sx(a), plot.top()), Pos2::new(sx(b), plot.bottom())), 0.0, colour((a + b) / 2.0).gamma_multiply(0.08));
                        }
                    }
                    if (x0..=x1).contains(&l.nm) {
                        p.line_segment([Pos2::new(sx(l.nm), plot.top()), Pos2::new(sx(l.nm), plot.bottom())], Stroke::new(2.0_f32, colour(l.nm)));
                        p.text(Pos2::new(sx(l.nm) + 3.0, plot.top()), egui::Align2::LEFT_TOP, format!("{:.0}", l.nm), small.clone(), theme::muted());
                    }
                }
            }
            for n in &self.pb.viewer {
                let Some(d) = lib.get(n) else { continue };
                let col = self.pb.colour(lib, n);
                let path = |c: &[(f64, f64)]| c.iter().filter(|q| q.0 >= x0 && q.0 <= x1).map(|q| Pos2::new(sx(q.0), sy(q.1))).collect::<Vec<_>>();
                if self.pb.viewer_ex {
                    let ex = path(&d.excitation);
                    if ex.len() > 1 {
                        p.extend(egui::Shape::dashed_line(&ex, Stroke::new(1.3_f32, col), 4.0, 3.0));
                    }
                }
                if self.pb.viewer_em {
                    let em = path(&d.emission);
                    if em.len() > 1 {
                        let mut mesh = egui::Mesh::default();
                        let fill = col.gamma_multiply(0.22);
                        for (k, q) in em.iter().enumerate() {
                            mesh.colored_vertex(*q, fill);
                            mesh.colored_vertex(Pos2::new(q.x, plot.bottom()), fill);
                            if k > 0 {
                                let v = (2 * k) as u32;
                                mesh.add_triangle(v - 2, v - 1, v);
                                mesh.add_triangle(v - 1, v, v + 1);
                            }
                        }
                        p.add(egui::Shape::mesh(mesh));
                        p.add(egui::Shape::line(em, Stroke::new(1.6_f32, col)));
                    }
                }
            }
            let n = lib.dyes.iter().filter(|d| d.has_spectra()).count();
            theme::caption(ui, format!("Emission filled, excitation dashed, each curve scaled to its own peak (100). {n} fluorochromes in the StreamFLOW dye database."));
        });
    }

    // ---------------------------------------------------------------- the Order list tab

    fn pb_order(&self, ui: &mut egui::Ui, prods: &Products, acts: &mut Vec<Act>) {
        let rows = self.pb_order_rows();
        let ready = self.pb_current().is_some();
        Self::qc_panel(ui, "Order list", "", |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Copy").on_hover_text("Copy the order list as CSV").clicked() {
                    acts.push(Act::CopyCsv);
                }
                let r = ui.add_enabled(ready, egui::Button::new(RichText::new("Save CSV…").strong()).fill(theme::accent_dim()));
                if r.on_disabled_hover_text("Suggest fluorochromes first").clicked() {
                    acts.push(Act::SaveCsv);
                }
                let missing = rows.iter().filter(|r| r[11].is_empty()).count();
                if missing > 0 {
                    ui.label(RichText::new(format!("{missing} antigen{} no product yet.", if missing > 1 { "s have" } else { " has" })).size(12.0).color(theme::warn()));
                }
            });
            ui.add_space(6.0);
            // column widths by weight, so the twelve columns always fit; the full text is on hover and in the CSV
            let weights = [1.0, 0.9, 1.6, 0.8, 0.8, 0.9, 1.0, 1.4, 1.1, 0.9, 2.4, 1.4];
            let sp = 6.0;
            let total: f32 = weights.iter().sum();
            let avail = ui.available_width() - sp * 11.0;
            let ws: Vec<f32> = weights.iter().map(|k| avail * k / total).collect();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = sp;
                for (c, w) in ORDER_COLS.iter().zip(&ws) {
                    cell(ui, *w, |ui| ui.add(egui::Label::new(RichText::new(*c).size(11.5).color(theme::muted())).truncate()));
                }
            });
            theme::rule(ui);
            for r in &rows {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = sp;
                    for (v, w) in r.iter().zip(&ws) {
                        cell(ui, *w, |ui| {
                            if v.is_empty() {
                                ui.label(RichText::new("—").color(theme::faint()));
                            } else {
                                ui.add(egui::Label::new(RichText::new(v.as_str()).size(12.0)).truncate()).on_hover_text(v.as_str());
                            }
                        });
                    }
                });
            }
            ui.add_space(6.0);
            let src = if prods.is_empty() { String::new() } else { format!("Product records: {}{}. ", prods.source, if prods.retrieved.is_empty() { String::new() } else { format!(", retrieved {}", prods.retrieved) }) };
            theme::caption(ui, format!("{src}Spectra: StreamFLOW dye database."));
        });
    }
}
