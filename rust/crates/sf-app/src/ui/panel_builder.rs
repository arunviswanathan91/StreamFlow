//! The Panel Builder screen: plan a panel from nothing, before the experiment, for one cytometer.
//!
//! Setup dock: species, an editable cytometer (lasers, power, detectors, filters, dichroics), the vendors to buy
//! from, antigens found on the same cells. Panel tab: antigens with Dim / Medium / Bright and Key; Suggest
//! fluorochromes fills Fluorochrome, Detector and Antibody; each fluorochrome opens every alternative, ranked, and
//! picking one keeps it and fits the rest around it. Checks, the similarity matrix and the panel's spectra laser by
//! laser follow. Spectra viewer: any fluorochrome of the StreamFLOW dye database. Order list: the CSV to buy from.
//!
//! The maths is `sf_core::panelbuild`; the spectra are the user's dye library (`crate::dye_library`), the products
//! the user's product lists (`crate::antibody_products`). In the screen the dye data is "the StreamFLOW dye
//! database" and fluorochromes are called by name. The fourth tab, From controls, is the Panel Designer that assigns
//! a workspace's single-stain controls (`panel_view`).

use super::docks::Side;
use super::icons::{self, Icon};
use super::{theme, App};
use eframe::egui::{self, Align, Color32, Layout, Pos2, Rect, RichText, Stroke, Vec2};
use sf_core::antibodies::{Product, Products};
use sf_core::dyelib::DyeLibrary;
use sf_core::panelbuild::{self as pb, Cytometer, Density, Filter, Marker, Suggestion};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Panel,
    Viewer,
    Order,
    Controls,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Panel, Tab::Viewer, Tab::Order, Tab::Controls];
    pub fn label(self) -> &'static str {
        match self {
            Tab::Panel => "Panel",
            Tab::Viewer => "Spectra viewer",
            Tab::Order => "Order list",
            Tab::Controls => "From controls",
        }
    }
    fn tip(self) -> &'static str {
        match self {
            Tab::Panel => "Antigens, the suggested fluorochromes and antibodies, checks and spectra",
            Tab::Viewer => "Excitation and emission of any fluorochrome in the StreamFLOW dye database",
            Tab::Order => "The antibodies to order, as CSV",
            Tab::Controls => "Assign this workspace's single-stain controls to its markers (the Panel Designer)",
        }
    }
}

/// What the screen derived from its inputs; rebuilt when they change.
#[derive(Default)]
struct Derived {
    key: String,
    /// Fluorochromes on offer per antigen.
    offers: Vec<Vec<String>>,
    /// The antigen has no product for this species, so its offers are the database's best per detector.
    from_db: Vec<bool>,
    /// (vendor, products for this species), most first.
    vendors: Vec<(String, usize)>,
    /// Antigens in the product list for this species, not yet in the panel.
    antigens: Vec<String>,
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
    /// Antigens without any product for this species get the database's best fluorochromes per detector.
    pub any_dye: bool,
    /// The last suggestion and the inputs it was made from.
    pub result: Option<(String, Suggestion)>,
    /// The antibody chosen per antigen (its RRID).
    pub product: std::collections::BTreeMap<String, String>,
    /// Set when an antigen was added: the add field is emptied on the next frame.
    clear_add: bool,
    /// CSV waiting to go to the clipboard.
    copy: Option<String>,
    pub pair_a: usize,
    pub pair_b: usize,
    pub viewer: Vec<String>,
    pub viewer_query: String,
    pub viewer_ex: bool,
    pub viewer_em: bool,
    pub viewer_cyt: bool,
    derived: Derived,
    db_offers: Option<(String, Vec<String>)>,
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
            markers: START.iter().map(|&(n, d)| Marker { name: n.into(), density: d, key: n == "CD25", lock: None }).collect(),
            excluded: BTreeSet::new(),
            pairs: PAIRS.iter().map(|&(a, b)| (a.to_string(), b.to_string())).collect(),
            any_dye: true,
            result: None,
            product: Default::default(),
            clear_add: false,
            copy: None,
            pair_a: 0,
            pair_b: 1,
            viewer: ["Brilliant Violet 421", "FITC", "PE", "PE-Cy7", "APC"].map(String::from).to_vec(),
            viewer_query: String::new(),
            viewer_ex: true,
            viewer_em: true,
            viewer_cyt: true,
            derived: Derived::default(),
            db_offers: None,
            fresh: false,
            colours: Default::default(),
            curves: Default::default(),
        }
    }
}

/// Every change the screen asks for, applied after drawing.
enum Act {
    Species(String),
    Cyt(usize),
    ResetCyt,
    Cytometer(Cytometer, String),
    Vendor(String, bool),
    VendorsAll,
    VendorsNone,
    AnyDye(bool),
    AddPair,
    RmPair(usize),
    Density(usize, Density),
    Key(usize, bool),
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
}

const ORDER_COLS: [&str; 12] = ["Antigen", "Density", "Fluorochrome", "Laser", "Detector", "Filter", "Reactivity", "Vendor", "Catalogue number", "Clone", "Product", "RRID"];

fn colour(nm: f64) -> Color32 {
    let [r, g, b] = pb::nm_colour(nm);
    Color32::from_rgb(r, g, b)
}

fn pct(x: f64) -> String {
    format!("{}%", (100.0 * x).round())
}

impl State {
    /// The colour of a fluorochrome: its emission maximum. Looked up once per name (a lookup scans the database).
    fn colour(&self, lib: &DyeLibrary, name: &str) -> Color32 {
        *self.colours.borrow_mut().entry(name.to_string()).or_insert_with(|| lib.get(name).and_then(|d| d.em_max_nm.or_else(|| pb::Curves::of(d).map(|c| c.em_peak))).map(colour).unwrap_or_else(theme::faint))
    }

    /// A fluorochrome's prepared curves (`None` without both spectra), built once per name for this library.
    fn curves_of(&self, lib: &DyeLibrary, name: &str) -> Option<std::sync::Arc<pb::Curves>> {
        self.curves.borrow_mut().entry(name.to_string()).or_insert_with(|| lib.get(name).and_then(pb::Curves::of).map(std::sync::Arc::new)).clone()
    }
}

fn swatch(ui: &mut egui::Ui, c: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
    ui.painter().circle_filled(r.center(), 4.5, c);
}

/// A fixed-width cell: its content cannot widen the row.
fn cell<R>(ui: &mut egui::Ui, w: f32, f: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.allocate_ui_with_layout(Vec2::new(w, 0.0), Layout::top_down(Align::Min), |ui| {
        ui.set_width(w);
        ui.spacing_mut().item_spacing.y = 1.0;
        f(ui)
    })
    .inner
}

fn sub(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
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

fn text_w(ui: &egui::Ui, t: &str, size: f32) -> f32 {
    ui.fonts(|f| f.layout_no_wrap(t.to_string(), egui::FontId::proportional(size), theme::text()).size().x)
}

/// The width of [`density_seg`]: each segment is its label plus the button padding, at least 50 points.
fn density_seg_width(ui: &egui::Ui) -> f32 {
    let pad = 2.0 * ui.spacing().button_padding.x;
    Density::ALL.iter().map(|d| (ui.fonts(|f| f.layout_no_wrap(d.label().to_string(), egui::FontId::proportional(12.0), theme::text()).size().x) + pad).max(50.0)).sum::<f32>().ceil()
}

/// Dim / Medium / Bright as one segmented control.
fn density_seg(ui: &mut egui::Ui, cur: Density) -> Option<Density> {
    let mut out = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for d in Density::ALL {
            let on = d == cur;
            let r = ui.add(egui::Button::new(RichText::new(d.label()).size(12.0).color(if on { theme::text() } else { theme::muted() })).fill(if on { theme::raised() } else { theme::input() }).stroke(Stroke::new(1.0_f32, if on { theme::line() } else { Color32::TRANSPARENT })).min_size(Vec2::new(50.0, 20.0)));
            if r.clicked() && !on {
                out = Some(d);
            }
        }
    });
    out
}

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

impl App {
    fn pb_inputs_key(&self) -> String {
        let s = &self.pb;
        format!("{}|{:?}|{:?}|{:?}|{:?}|{}", s.species, s.cyt, s.markers, s.excluded, s.pairs, s.any_dye)
    }

    /// Checks once whether the suggestion still matches the inputs; drawing reads the answer through `pb_current`.
    fn pb_refresh(&mut self) {
        let key = self.pb_inputs_key();
        self.pb.fresh = self.pb.result.as_ref().is_some_and(|(k, _)| *k == key);
    }

    /// The suggestion, when it was made from the inputs as they are now.
    fn pb_current(&self) -> Option<&Suggestion> {
        self.pb.result.as_ref().filter(|_| self.pb.fresh).map(|(_, s)| s)
    }

    /// `lib_id` / `prod_id`: the generations the caller got `lib` and `prods` with (each loader numbers its
    /// reloads), so derived offers are made again exactly when either was read again.
    fn pb_derive(&mut self, lib: &DyeLibrary, lib_id: u64, prods: &Products, prod_id: u64) {
        let names: Vec<&str> = self.pb.markers.iter().map(|m| m.name.as_str()).collect();
        let key = format!("{lib_id}|{prod_id}|{}|{:?}|{:?}|{}|{:?}", self.pb.species, names, self.pb.excluded, self.pb.any_dye, self.pb.cyt);
        if self.pb.derived.key == key {
            return;
        }
        let species = self.pb.species.clone();
        let mut known: std::collections::HashMap<String, bool> = Default::default();
        let mut is_known = |d: &str| *known.entry(d.to_string()).or_insert_with(|| lib.get(d).is_some_and(|r| r.excitation.len() > 1 && r.emission.len() > 1));
        let mut offers = Vec::new();
        let mut from_db = Vec::new();
        let db_key = format!("{lib_id}|{:?}", self.pb.cyt);
        for m in &self.pb.markers {
            let rows = prods.for_antigen(&m.name);
            let mut v: Vec<String> = Vec::new();
            for p in rows.iter().filter(|p| !p.discontinued && reacts(p, &species) && !self.pb.excluded.contains(&p.vendor)) {
                if !v.contains(&p.dye) && is_known(&p.dye) {
                    v.push(p.dye.clone());
                }
            }
            let none_for_species = !rows.iter().any(|p| reacts(p, &species));
            if v.is_empty() && none_for_species && self.pb.any_dye {
                if self.pb.db_offers.as_ref().is_none_or(|(k, _)| *k != db_key) {
                    self.pb.db_offers = Some((db_key.clone(), pb::database_offers(&self.pb.cyt, lib, 3)));
                }
                v = self.pb.db_offers.as_ref().map(|(_, o)| o.clone()).unwrap_or_default();
                from_db.push(!v.is_empty());
            } else {
                from_db.push(false);
            }
            offers.push(v);
        }
        let mut count: std::collections::BTreeMap<&str, usize> = Default::default();
        for p in prods.by_antigen.values().flatten().filter(|p| !p.discontinued && reacts(p, &species)) {
            *count.entry(p.vendor.as_str()).or_default() += 1;
        }
        let mut vendors: Vec<(String, usize)> = count.into_iter().map(|(v, n)| (v.to_string(), n)).collect();
        vendors.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let antigens = prods.by_antigen.iter().filter(|(a, rows)| !names.iter().any(|n| n.eq_ignore_ascii_case(a)) && rows.iter().any(|p| reacts(p, &species))).map(|(a, _)| a.clone()).collect();
        self.pb.derived = Derived { key, offers, from_db, vendors, antigens };
        self.pb.colours.borrow_mut().clear();
        self.pb.curves.borrow_mut().clear();
    }

    /// The products of antigen `name` on `dye`, from the selected vendors, for this species.
    fn pb_products(&self, prods: &Products, name: &str, dye: &str) -> Vec<Product> {
        let mut v: Vec<Product> = prods.for_antigen(name).iter().filter(|p| !p.discontinued && p.dye == dye && reacts(p, &self.pb.species) && !self.pb.excluded.contains(&p.vendor)).cloned().collect();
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
        let t0 = std::time::Instant::now();
        let res = pb::suggest(&self.pb.markers, &self.pb.derived.offers, &self.pb.pairs, &lib, &self.pb.cyt, pb::Options::default());
        let ms = t0.elapsed().as_millis();
        let mut keep: Vec<(String, Option<String>)> = Vec::new();
        for (i, m) in self.pb.markers.iter().enumerate() {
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
            format!("Suggested {} of {} fluorochromes in {ms} ms ({how}).", res.placed(), self.pb.markers.len())
        } else {
            format!("The suggestion broke a rule: {}. Please report this.", res.check.join("; "))
        };
        self.pb.result = Some((self.pb_inputs_key(), res));
        self.pb.fresh = true;
    }

    /// The order list, one row per antigen, in [`ORDER_COLS`] order.
    pub(crate) fn pb_order_rows(&self) -> Vec<[String; 12]> {
        let prods = crate::antibody_products::get();
        let res = self.pb_current();
        self.pb
            .markers
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let d = res.and_then(|r| r.assign[i].clone()).unwrap_or_default();
                let w = res.and_then(|r| r.why[i].as_ref());
                let p = if d.is_empty() { None } else { self.pb_products(&prods.products, &m.name, &d).into_iter().find(|p| Some(&p.rrid) == self.pb.product.get(&m.name)) };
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
                    m.name.clone(),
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

    fn pb_apply(&mut self, acts: Vec<Act>) {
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
                Act::AnyDye(on) => self.pb.any_dye = on,
                Act::AddPair => {
                    let n = &self.pb.markers;
                    if let (Some(a), Some(b)) = (n.get(self.pb.pair_a), n.get(self.pb.pair_b)) {
                        let (a, b) = (a.name.clone(), b.name.clone());
                        if a != b && !self.pb.pairs.iter().any(|(x, y)| (*x == a && *y == b) || (*x == b && *y == a)) {
                            self.pb.pairs.push((a, b));
                        }
                    }
                }
                Act::RmPair(i) => {
                    if i < self.pb.pairs.len() {
                        self.pb.pairs.remove(i);
                    }
                }
                Act::Density(i, d) => self.pb.markers[i].density = d,
                Act::Key(i, k) => self.pb.markers[i].key = k,
                Act::RmMarker(i) => {
                    let m = self.pb.markers.remove(i);
                    self.status = format!("Removed {}.", m.name);
                }
                Act::AddMarker(v) => {
                    let v = v.trim().to_string();
                    if v.is_empty() {
                        continue;
                    }
                    if self.pb.markers.iter().any(|m| m.name.eq_ignore_ascii_case(&v)) {
                        self.status = format!("{v} is already in the panel.");
                        continue;
                    }
                    self.pb.markers.push(Marker::new(&v, Density::Medium));
                    self.pb.clear_add = true;
                    self.status = format!("Added {v}.");
                }
                Act::Lock(i, d) => {
                    let picked = d.is_some();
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
        if suggest {
            self.pb_suggest();
        }
        if !released.is_empty() {
            self.status = format!("Your new choice clashes with {} (same fluorochrome or detector), so that choice was let go. {}", released.join(" and "), self.status);
        }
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
        for t in Tab::ALL {
            if ui.add(egui::SelectableLabel::new(self.pb.tab == t, t.label())).on_hover_text(t.tip()).clicked() {
                self.pb.tab = t;
            }
        }
        ui.separator();
        if self.pb.tab == Tab::Controls {
            self.pd_tools(ui, busy);
            return;
        }
        let r = ui.add_enabled(!busy && !self.pb.markers.is_empty(), egui::Button::new(RichText::new("Suggest fluorochromes").strong()).fill(theme::accent_dim()));
        if r.on_hover_text("One fluorochrome per antigen for this cytometer, from what the selected vendors sell").clicked() {
            self.pb_suggest();
        }
    }

    pub(super) fn pb_screen(&mut self, ui: &mut egui::Ui) {
        if self.pb.tab == Tab::Controls {
            self.pd_screen(ui);
            return;
        }
        let (lib, lib_id) = crate::dye_library::get_with_generation();
        let (prods, prod_id) = crate::antibody_products::get_with_generation();
        self.pb_derive(&lib, lib_id, &prods.products, prod_id);
        self.pb_refresh();
        let mut acts = Vec::new();
        self.dock(ui, Side::Left, 300.0, |app, ui| app.pb_setup(ui, &lib, &prods, &mut acts));
        egui::CentralPanel::default().frame(egui::Frame::none().inner_margin(egui::Margin::same(14.0))).show_inside(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                self.pb_head(ui, &lib, &prods.products);
                match self.pb.tab {
                    Tab::Panel => self.pb_panel(ui, &lib, &prods.products, &mut acts),
                    Tab::Viewer => self.pb_viewer(ui, &lib, &mut acts),
                    Tab::Order => self.pb_order(ui, &prods.products, &mut acts),
                    Tab::Controls => {}
                }
            });
        });
        self.pb_apply(acts);
        self.pb_refresh();
        if let Some(t) = self.pb.copy.take() {
            ui.ctx().copy_text(t);
        }
        if std::mem::take(&mut self.pb.clear_add) {
            ui.data_mut(|d| d.remove::<String>(egui::Id::new("pb_add_text")));
        }
    }

    fn pb_head(&self, ui: &mut egui::Ui, lib: &DyeLibrary, prods: &Products) {
        let sp = if self.pb.species == "mouse" { "Mouse" } else { "Human" };
        let vendors = self.pb.derived.vendors.iter().filter(|(v, _)| !self.pb.excluded.contains(v)).count();
        let mut parts = vec![sp.to_string(), self.pb.cyt.name.clone(), format!("{} antigens", self.pb.markers.len())];
        if !prods.is_empty() {
            parts.push(format!("{vendors} vendors"));
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Panel Builder").strong().size(15.0));
            ui.label(RichText::new(parts.join(" · ")).color(theme::muted()));
        });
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

    fn pb_setup(&mut self, ui: &mut egui::Ui, lib: &DyeLibrary, prods: &crate::antibody_products::Loaded, acts: &mut Vec<Act>) {
        // the dock scrolls both ways, so a row wider than the dock widens everything after it: the content is held to
        // what the dock shows (its clip rect, which no child can widen), less the 10-point margins and the scroll bar
        let w = (ui.clip_rect().width() - 20.0 - ui.spacing().scroll.allocated_width()).max(160.0);
        egui::Frame::none().inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
            ui.set_width(w);
            {
                theme::section(ui, "Species");
                ui.horizontal(|ui| {
                    for (v, t) in [("human", "Human"), ("mouse", "Mouse")] {
                        if ui.add(egui::SelectableLabel::new(self.pb.species == v, t)).clicked() && self.pb.species != v {
                            acts.push(Act::Species(v.into()));
                        }
                    }
                });
                theme::caption(ui, "Antibodies are listed for the species the cells come from.");
                ui.add_space(8.0);
                theme::section(ui, "Cytometer");
                self.pb_cytometer(ui, acts);
                ui.add_space(8.0);
                theme::section(ui, "Vendors");
                self.pb_vendors(ui, prods, acts);
                ui.add_space(8.0);
                theme::section(ui, "On the same cells");
                self.pb_pairs(ui, acts);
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
            let w = (ui.available_width() - 64.0).max(120.0);
            theme::combo("pb_cyt").width(w).selected_text(base.name.as_str()).show_ui(ui, |ui| {
                for (i, c) in examples.iter().enumerate() {
                    if ui.selectable_label(i == self.pb.cyt_index, c.name.as_str()).clicked() {
                        acts.push(Act::Cyt(i));
                    }
                }
            });
            if ui.add_enabled(edited, egui::Button::new("Reset")).on_hover_text("Back to the saved configuration").clicked() {
                acts.push(Act::ResetCyt);
            }
        });
        theme::caption(ui, format!("{} lasers, {} detectors{}. {}.", self.pb.cyt.lasers.len(), self.pb.cyt.detector_count(), if edited { " · edited" } else { "" }, base.note));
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
            for (v, n) in &self.pb.derived.vendors {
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
            });
            let sp = if self.pb.species == "mouse" { "Anti-mouse" } else { "Anti-human" };
            theme::caption(ui, format!("{sp} conjugates, cross-reactive clones included. Source: {}{}.", p.source, if p.retrieved.is_empty() { String::new() } else { format!(", {}", p.retrieved) }));
        }
        let mut any = self.pb.any_dye;
        let tip = "An antigen with no product for this species gets the three brightest rated fluorochromes each detector reads well. It has no antibody in the order list.";
        ui.horizontal_top(|ui| {
            let changed = ui.checkbox(&mut any, "").on_hover_text(tip).changed();
            // the label wraps in the dock instead of widening it
            let clicked = ui.add(egui::Label::new("Antigens without a product: suggest from the dye database").wrap().sense(egui::Sense::click())).on_hover_text(tip).clicked();
            if clicked {
                any = !any;
            }
            if changed || clicked {
                acts.push(Act::AnyDye(any));
            }
        });
    }

    fn pb_pairs(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let names: Vec<String> = self.pb.markers.iter().map(|m| m.name.clone()).collect();
        let shown: Vec<(usize, &(String, String))> = self.pb.pairs.iter().enumerate().filter(|(_, (a, b))| names.contains(a) && names.contains(b)).collect();
        if shown.is_empty() {
            theme::caption(ui, "None yet.");
        }
        ui.horizontal_wrapped(|ui| {
            let sp = ui.spacing().item_spacing.x;
            for (i, (a, b)) in shown {
                // margin 8, the label, the 24-point remove button, margin 2
                chip_break(ui, 8.0 + text_w(ui, &format!("{a} + {b}"), 12.0) + sp + 24.0 + 2.0);
                egui::Frame::none().fill(theme::raised()).rounding(10.0_f32).inner_margin(egui::Margin { left: 8.0, right: 2.0, top: 1.0, bottom: 1.0 }).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{a} + {b}")).size(12.0));
                        if icons::close_button(ui, &format!("Remove {a} + {b}")).clicked() {
                            acts.push(Act::RmPair(i));
                        }
                    });
                });
            }
        });
        if names.len() >= 2 {
            ui.horizontal(|ui| {
                let sp = ui.spacing().item_spacing.x;
                let add_w = ui.fonts(|f| f.layout_no_wrap("Add".into(), egui::TextStyle::Button.resolve(ui.style()), theme::text()).size().x) + 2.0 * ui.spacing().button_padding.x;
                let w = ((ui.available_width() - add_w - 2.0 * sp) / 2.0).floor().max(60.0);
                for (k, sel) in [("a", &mut self.pb.pair_a), ("b", &mut self.pb.pair_b)] {
                    *sel = (*sel).min(names.len() - 1);
                    theme::combo(("pb_pair", k)).width(w).selected_text(names[*sel].as_str()).show_ui(ui, |ui| {
                        for (i, n) in names.iter().enumerate() {
                            ui.selectable_value(sel, i, n.as_str());
                        }
                    });
                }
                if ui.button("Add").clicked() {
                    acts.push(Act::AddPair);
                }
            });
        }
        theme::caption(ui, "Antigens on the same cells get fluorochromes with different spectra (4x the penalty).");
    }

    // ---------------------------------------------------------------- the Panel tab

    fn pb_panel(&mut self, ui: &mut egui::Ui, lib: &DyeLibrary, prods: &Products, acts: &mut Vec<Act>) {
        let w = ui.available_width();
        let checks_w = 290.0;
        let side = w >= 1180.0;
        if side {
            ui.horizontal_top(|ui| {
                let sw = w - checks_w - 12.0;
                ui.allocate_ui_with_layout(Vec2::new(sw, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(sw);
                    self.pb_sheet(ui, lib, prods, acts);
                });
                ui.allocate_ui_with_layout(Vec2::new(checks_w, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(checks_w);
                    self.pb_checks(ui, lib);
                });
            });
        } else {
            self.pb_sheet(ui, lib, prods, acts);
            self.pb_checks(ui, lib);
        }
        self.pb_spectra(ui, lib);
    }

    fn pb_sheet(&self, ui: &mut egui::Ui, lib: &DyeLibrary, prods: &Products, acts: &mut Vec<Act>) {
        let res = self.pb_current();
        Self::qc_panel(ui, "Panel", "", |ui| {
            let w = ui.available_width();
            let sp = ui.spacing().item_spacing.x;
            // one line per antigen when it fits, else two
            let (wa, wd, wk, wf, wt, wr) = (118.0, density_seg_width(ui), 30.0, 178.0, 138.0, 24.0);
            let wide = w >= wa + wd + wk + wf + wt + 170.0 + wr + 6.0 * sp;
            // narrow: fluorochrome, detector and antibody share the second line when the antibody gets 120 points,
            // else the antibody takes a third line of its own
            let shared = w >= wf + wt + 120.0 + 2.0 * sp;
            let (wf, wt) = if wide || shared { (wf, wt) } else { ((w - sp) * 0.5, (w - sp) * 0.5) };
            let wab = if wide { w - (wa + wd + wk + wf + wt + wr + 6.0 * sp) } else if shared { w - wf - wt - 2.0 * sp } else { w };
            let head = |ui: &mut egui::Ui, w: f32, t: &str| cell(ui, w, |ui| ui.label(RichText::new(t).size(11.5).color(theme::muted())));
            ui.horizontal(|ui| {
                head(ui, wa, "Antigen");
                head(ui, wd, "Density");
                head(ui, wk, "Key");
                if wide {
                    head(ui, wf, "Fluorochrome");
                    head(ui, wt, "Detector");
                    head(ui, wab, "Antibody");
                }
            });
            theme::rule(ui);
            for (i, m) in self.pb.markers.iter().enumerate() {
                let offers = self.pb.derived.offers.get(i).map(Vec::len).unwrap_or(0);
                let from_db = self.pb.derived.from_db.get(i).copied().unwrap_or(false);
                let first = |ui: &mut egui::Ui, acts: &mut Vec<Act>| {
                    cell(ui, wa, |ui| {
                        ui.add(egui::Label::new(RichText::new(m.name.as_str()).strong()).truncate());
                        let t = if from_db { format!("{offers} from the dye database") } else { format!("{offers} fluorochromes on offer") };
                        sub(ui, t).on_hover_text(if from_db { "No product for this species: the brightest rated fluorochromes each detector reads well" } else { "Fluorochromes the selected vendors sell conjugated to this antigen" });
                    });
                    cell(ui, wd, |ui| {
                        if let Some(d) = density_seg(ui, m.density) {
                            acts.push(Act::Density(i, d));
                        }
                    });
                    cell(ui, wk, |ui| {
                        let mut k = m.key;
                        if ui.checkbox(&mut k, "").on_hover_text("Key antigen: its fluorochrome counts twice").changed() {
                            acts.push(Act::Key(i, k));
                        }
                    });
                };
                let second = |ui: &mut egui::Ui, acts: &mut Vec<Act>| {
                    cell(ui, wf, |ui| self.pb_fluor_cell(ui, lib, i, wf, acts));
                    cell(ui, wt, |ui| self.pb_det_cell(ui, i));
                };
                let product = |ui: &mut egui::Ui, acts: &mut Vec<Act>| {
                    cell(ui, wab, |ui| self.pb_prod_cell(ui, prods, i, wab, acts));
                };
                let remove = |ui: &mut egui::Ui, acts: &mut Vec<Act>| {
                    if icons::button(ui, Icon::Trash, 20.0, false, &format!("Remove {}", m.name)).clicked() {
                        acts.push(Act::RmMarker(i));
                    }
                };
                ui.add_space(3.0);
                if wide {
                    ui.horizontal_top(|ui| {
                        first(ui, acts);
                        second(ui, acts);
                        product(ui, acts);
                        remove(ui, acts);
                    });
                } else {
                    ui.horizontal_top(|ui| {
                        first(ui, acts);
                        ui.with_layout(Layout::right_to_left(Align::Min), |ui| remove(ui, acts));
                    });
                    ui.horizontal_top(|ui| {
                        second(ui, acts);
                        if shared {
                            product(ui, acts);
                        }
                    });
                    if !shared {
                        product(ui, acts);
                    }
                }
                ui.add_space(3.0);
                theme::rule(ui);
            }
            ui.add_space(4.0);
            let _ = res;
            ui.horizontal_wrapped(|ui| {
                let mut t: String = ui.data_mut(|d| d.get_temp(egui::Id::new("pb_add_text"))).unwrap_or_default();
                let r = ui.add(egui::TextEdit::singleline(&mut t).desired_width(150.0).hint_text("Add an antigen"));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("+ Add").clicked() || enter {
                    acts.push(Act::AddMarker(t.clone()));
                }
                ui.data_mut(|d| d.insert_temp(egui::Id::new("pb_add_text"), t));
                theme::caption(ui, format!("{} antigens · {} detectors", self.pb.markers.len(), self.pb.cyt.detector_count()));
            });
            // suggestions from the product list
            let q = ui.data_mut(|d| d.get_temp::<String>(egui::Id::new("pb_add_text"))).unwrap_or_default();
            let ql = q.trim().to_lowercase();
            if !ql.is_empty() {
                let hits: Vec<&String> = self.pb.derived.antigens.iter().filter(|a| a.to_lowercase().contains(&ql)).take(8).collect();
                if !hits.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        theme::caption(ui, "In the product list:");
                        for a in hits {
                            if ui.small_button(a.as_str()).clicked() {
                                acts.push(Act::AddMarker(a.clone()));
                            }
                        }
                    });
                }
            }
        });
    }

    fn pb_fluor_cell(&self, ui: &mut egui::Ui, lib: &DyeLibrary, i: usize, w: f32, acts: &mut Vec<Act>) {
        let m = &self.pb.markers[i];
        let res = self.pb_current();
        let (label, col, warn) = match (res, &m.lock) {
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
        let resp = egui::Frame::none().fill(theme::input()).stroke(Stroke::new(1.0_f32, if m.lock.is_some() { theme::accent() } else { theme::line() })).rounding(4.0_f32).inner_margin(egui::Margin::symmetric(6.0, 2.0)).show(ui, |ui| {
            ui.set_width(w - 14.0);
            ui.horizontal(|ui| {
                if m.lock.is_some() {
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
                ui.add(egui::Label::new(RichText::new(label.as_str()).color(if warn { theme::warn() } else { theme::text() })).truncate().selectable(false));
            });
        });
        let resp = ui.interact(resp.response.rect, popup.with("btn"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let tip = match res.and_then(|r| r.unplaced.iter().find(|u| u.0 == i)) {
            Some((_, why)) => format!("Not placed: {why}. Click for every fluorochrome on offer."),
            None => format!("{}Other fluorochromes for {}", if m.lock.is_some() { "Chosen by you. " } else { "" }, m.name),
        };
        let resp = resp.on_hover_text(tip);
        if resp.clicked() {
            if res.is_none() {
                acts.push(Act::Suggest);
            } else {
                ui.memory_mut(|mem| mem.toggle_popup(popup));
            }
        }
        let Some(r) = res else { return };
        egui::popup_below_widget(ui, popup, &resp, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            ui.set_min_width(500.0);
            let alts = &r.alternatives[i];
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} · {} · {} fluorochromes on offer", m.name, m.density.word(), alts.len())).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| theme::caption(ui, "best first"));
            });
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                egui::Grid::new(("pb_alt_grid", i)).num_columns(5).spacing([14.0, 3.0]).striped(true).show(ui, |ui| {
                    for h in ["Fluorochrome", "Detector", "Signal", "Brightness", "vs. panel"] {
                        ui.label(RichText::new(h).size(11.5).color(theme::muted()));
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
                        ui.end_row();
                        let hover = format!("{} on {}{}", a.dye, d.name, a.clash.map(|k| format!(": {} is on this fluorochrome or detector and would move", self.pb.markers[k].name)).unwrap_or_default());
                        if row.inner.on_hover_text(hover).clicked() {
                            if !(now && m.lock.is_some()) {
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
                    if ui.add_enabled(m.lock.is_some(), egui::Button::new("Let StreamFLOW choose")).clicked() {
                        acts.push(Act::Lock(i, None));
                        ui.memory_mut(|mem| mem.close_popup());
                    }
                });
            });
        });
    }

    fn pb_det_cell(&self, ui: &mut egui::Ui, i: usize) {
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
        ui.add(egui::Label::new(t).truncate()).on_hover_text("Share of this fluorochrome's best possible signal that this laser and filter deliver");
    }

    fn pb_prod_cell(&self, ui: &mut egui::Ui, prods: &Products, i: usize, w: f32, acts: &mut Vec<Act>) {
        let m = &self.pb.markers[i];
        let Some(d) = self.pb_current().and_then(|r| r.assign[i].clone()) else {
            let any = prods.for_antigen(&m.name).iter().any(|p| reacts(p, &self.pb.species));
            sub(ui, if any || self.pb_current().is_none() { "—".to_string() } else { format!("no anti-{} product found", self.pb.species) });
            return;
        };
        if self.pb.derived.from_db.get(i).copied().unwrap_or(false) {
            sub(ui, "no product list for this antigen");
            return;
        }
        let list = self.pb_products(prods, &m.name, &d);
        if list.is_empty() {
            ui.label(RichText::new("none from the selected vendors").size(12.0).color(theme::warn()));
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
        theme::combo(("pb_prod", i)).width(w - 4.0).selected_text(text(cur)).show_ui(ui, |ui| {
            for p in &list {
                if ui.selectable_label(p.rrid == cur.rrid, text(p)).on_hover_text(format!("{} · RRID:{}", p.name, p.rrid)).clicked() {
                    acts.push(Act::Product(m.name.clone(), p.rrid.clone()));
                }
            }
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
        let list: Vec<(usize, String)> = r.assign.iter().enumerate().filter_map(|(i, d)| d.clone().map(|d| (i, d))).collect();
        let curves: Vec<std::sync::Arc<pb::Curves>> = list.iter().filter_map(|(_, d)| self.pb.curves_of(lib, d)).collect();
        if curves.len() != list.len() || list.is_empty() {
            return None;
        }
        Some((list, pb::predict(&self.pb.cyt, &curves.iter().map(|c| c.as_ref()).collect::<Vec<_>>())))
    }

    fn pb_checks(&self, ui: &mut egui::Ui, lib: &DyeLibrary) {
        Self::qc_panel(ui, "Checks", "", |ui| {
            let Some(r) = self.pb_current() else {
                theme::caption(ui, if self.pb.result.is_some() { "The inputs changed: suggest again." } else { "No suggestion yet. Press Suggest fluorochromes." });
                return;
            };
            let placed = self.pb_placed(lib);
            let names = |i: usize| self.pb.markers[i].name.as_str();
            let (cos, cx) = match &placed {
                Some((list, p)) => {
                    let sig: Vec<Vec<f64>> = (0..list.len()).map(|j| p.signature(j)).collect();
                    let cos: Vec<Vec<f64>> = sig.iter().map(|a| sig.iter().map(|b| pb::cosine(a, b)).collect()).collect();
                    (cos, pb::complexity(p))
                }
                None => (Vec::new(), 1.0),
            };
            let list = placed.as_ref().map(|p| p.0.clone()).unwrap_or_default();
            let mut worst: Option<(f64, usize, usize)> = None;
            for a in 0..list.len() {
                for b in a + 1..list.len() {
                    if worst.is_none_or(|w| cos[a][b] > w.0) {
                        worst = Some((cos[a][b], a, b));
                    }
                }
            }
            egui::Grid::new("pb_kv").num_columns(2).spacing([10.0, 2.0]).show(ui, |ui| {
                let row = |ui: &mut egui::Ui, k: &str, v: String, tip: &str| {
                    let r = ui.label(RichText::new(k).color(theme::muted()));
                    if !tip.is_empty() {
                        r.on_hover_text(tip);
                    }
                    ui.label(RichText::new(v).strong());
                    ui.end_row();
                };
                row(ui, "Antigens placed", format!("{} of {}", r.placed(), self.pb.markers.len()), "");
                row(ui, "Detectors used", format!("{} of {}", r.placed(), self.pb.cyt.detector_count()), "");
                row(ui, "Complexity index", if cx.is_finite() { format!("{cx:.1}") } else { "∞".into() }, "Condition number of the predicted signatures: how much unmixing amplifies noise");
                if let Some((c, a, b)) = worst {
                    row(ui, &format!("Most alike: {} · {}", names(list[a].0), names(list[b].0)), format!("{c:.2}"), "");
                }
            });
            ui.add_space(6.0);
            let line = |ui: &mut egui::Ui, ok: bool, t: String| {
                ui.horizontal_top(|ui| {
                    let (rr, _) = ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                    icons::paint(ui.painter(), rr, if ok { Icon::Check } else { Icon::Warning }, if ok { theme::good() } else { theme::warn() });
                    ui.add(egui::Label::new(RichText::new(t).size(12.0).color(if ok { theme::text() } else { theme::warn() })).wrap());
                });
            };
            for e in &r.check {
                line(ui, false, format!("Rule broken: {e}"));
            }
            if r.check.is_empty() {
                line(ui, true, "Each fluorochrome is used once, each detector holds one.".into());
                line(ui, true, "Each fluorochrome is on offer for its antigen.".into());
            }
            for (i, why) in &r.unplaced {
                line(ui, false, format!("{} not placed: {why}.", names(*i)));
            }
            let co = |a: &str, b: &str| self.pb.pairs.iter().any(|(x, y)| (x == a && y == b) || (x == b && y == a));
            for a in 0..list.len() {
                for b in a + 1..list.len() {
                    if cos[a][b] >= 0.9 {
                        let (ma, mb) = (names(list[a].0), names(list[b].0));
                        line(ui, false, format!("{} ({ma}) and {} ({mb}) look alike (similarity {:.2}){}.", list[a].1, list[b].1, cos[a][b], if co(ma, mb) { ", and they are on the same cells" } else { "" }));
                    }
                }
            }
            for (i, d) in &list {
                let m = &self.pb.markers[*i];
                let w = r.why[*i].as_ref();
                if let Some(b) = w.and_then(|w| w.brightness) {
                    if m.density == Density::Dim && b <= 2 {
                        line(ui, false, format!("{} is dim and {d} is rated {b} of 5: nothing brighter is on offer that fits.", m.name));
                    }
                }
                if let Some(w) = w {
                    if m.lock.is_some() && w.signal < pb::MIN_SIGNAL {
                        line(ui, false, format!("{d}, chosen for {}, gets only {} of its signal on this cytometer.", m.name, pct(w.signal)));
                    }
                    if let Some((v, k)) = w.spill_in {
                        if v >= 0.2 {
                            let det = &self.pb.cyt.detector(w.detector).name;
                            line(ui, false, format!("{} ({}) puts {} of its signal into {det}, the detector of {d} ({}, {}).", r.assign[k].clone().unwrap_or_default(), names(k), pct(v), m.name, m.density.word()));
                        }
                    }
                }
            }
            let unrated = list.iter().filter(|(i, _)| r.why[*i].as_ref().is_some_and(|w| w.brightness.is_none())).count();
            if unrated > 0 {
                theme::caption(ui, format!("{unrated} fluorochrome{} not rated for brightness and counted as 3 of 5.", if unrated > 1 { "s are" } else { " is" }));
            }
            if list.len() >= 2 {
                ui.add_space(8.0);
                self.pb_sim_matrix(ui, &list, &cos);
            }
        });
    }

    fn pb_sim_matrix(&self, ui: &mut egui::Ui, list: &[(usize, String)], cos: &[Vec<f64>]) {
        let n = list.len();
        let lab_w = 58.0;
        let cs = ((ui.available_width() - lab_w) / n as f32).clamp(8.0, 22.0);
        let head_h = 50.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(lab_w + cs * n as f32, head_h + cs * n as f32), egui::Sense::hover());
        let p = ui.painter_at(rect);
        let font = egui::FontId::proportional(10.5);
        let o = rect.min + Vec2::new(lab_w, head_h);
        for (a, (i, _)) in list.iter().enumerate() {
            let name = theme::elide_middle(ui, &self.pb.markers[*i].name, &font, lab_w - 6.0);
            p.text(Pos2::new(o.x - 4.0, o.y + (a as f32 + 0.5) * cs), egui::Align2::RIGHT_CENTER, name.clone(), font.clone(), theme::muted());
            // shortened first: elide_middle takes the font lock itself, and egui's lock is not re-entrant (taking it
            // inside `ui.fonts` froze the window)
            let short = theme::elide_middle(ui, &self.pb.markers[*i].name, &font, head_h - 4.0);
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
                        labels.push((top.x.min(rect.right() - 20.0), top.y, self.pb.markers[list[j].0].name.clone()));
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
