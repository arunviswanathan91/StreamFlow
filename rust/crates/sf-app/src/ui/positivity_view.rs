//! "From controls…": set one marker's Discovery threshold against its controls (see `crate::positivity`).
//!
//! Left, every loaded sample with a role (single stain / unstained / FMO / none), guessed from its name. Right,
//! the controls' histograms in the map's transformed units, each scaled to its own peak, the pooled samples as a
//! thin line for comparison, and the threshold as a dashed line: click or drag on the plot, type a value, or use
//! Auto (a percentile of the negative control, or a split method on the single stain). It cannot be applied
//! without a negative control.

use super::plot_panel::{self, Frame};
use super::{theme, App};
use crate::embed::FeatureTransform;
use crate::positivity::{self, Auto, Role, Trace};
use crate::session::short_name;
use eframe::egui::{self, Color32, Pos2, RichText, Sense, Shape, Stroke};
use sf_core::threshold::ThresholdMethod;
use std::hash::{Hash, Hasher};

const C_SINGLE: Color32 = Color32::from_rgb(0x00, 0xB4, 0xD8);
const C_UNSTAINED: Color32 = Color32::from_rgb(0x9A, 0xA5, 0xB1);
const C_FMO: Color32 = Color32::from_rgb(0xF2, 0xA9, 0x4B);
const C_POOLED: Color32 = Color32::from_rgb(0x6E, 0x6E, 0x6E);
const C_LINE: Color32 = Color32::from_rgb(0xC7, 0x7A, 0x00);

fn role_colour(r: Role) -> Color32 {
    match r {
        Role::SingleStain => C_SINGLE,
        Role::Unstained => C_UNSTAINED,
        Role::Fmo => C_FMO,
        Role::Ignore => theme::muted(),
    }
}

/// A threshold that was set from controls, remembered so a new map with the same transform keeps it.
#[derive(Debug, Clone, PartialEq)]
pub struct ControlThreshold {
    pub value: f64,
    pub basis: String,
    pub transform: FeatureTransform,
}

#[derive(Default)]
pub struct PosUi {
    pub open: bool,
    pub channel: String,
    pub roles: Vec<Role>,
    pub value: f64,
    /// What the current value rests on, in words.
    pub basis: String,
    pub auto: Auto,
    traces: Vec<Trace>,
    errors: Vec<String>,
    key: u64,
    /// Where the data area of the plot was last drawn (for pointer tests).
    pub plot_rect: Option<egui::Rect>,
    /// Data range of that area.
    pub plot_range: (f64, f64),
}

impl PosUi {
    pub fn traces(&self) -> &[Trace] {
        &self.traces
    }
}

impl App {
    /// Open the window for one marker of the pooled map.
    pub fn open_positivity(&mut self, channel: &str) {
        let names: Vec<String> = self.session.samples().iter().map(|s| s.name.clone()).collect();
        let marker = self.session.marker(channel);
        let roles = positivity::guess_roles(&names, marker.as_deref());
        let value = self.disc.thresholds.get(channel).copied().unwrap_or(0.0);
        let basis = match self.disc.control_thr.get(channel) {
            Some(c) if c.value == value => c.basis.clone(),
            _ => "the current value (Otsu split of the pooled samples unless you changed it)".into(),
        };
        self.disc.pos = PosUi { open: true, channel: channel.to_string(), roles, value, basis, auto: self.disc.pos.auto, ..Default::default() };
    }

    /// Re-read the controls when the roles, the marker or the map changed.
    fn positivity_load(&mut self) {
        let Some(input) = self.disc.input.as_ref() else { return };
        let (restrict, transform) = (input.request.restrict.clone(), input.request.transform);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.disc.pos.channel.hash(&mut h);
        self.disc.pos.roles.hash(&mut h);
        restrict.hash(&mut h);
        format!("{transform:?}").hash(&mut h);
        let key = h.finish();
        if key == self.disc.pos.key {
            return;
        }
        let (mut traces, mut errors) = (Vec::new(), Vec::new());
        let channel = self.disc.pos.channel.clone();
        for (s, &role) in self.disc.pos.roles.clone().iter().enumerate() {
            if role == Role::Ignore {
                continue;
            }
            match positivity::control_trace(&mut self.session, s, role, &channel, &restrict, transform) {
                Ok(t) => {
                    if let Some(n) = &t.note {
                        errors.push(n.clone());
                    }
                    traces.push(t);
                }
                Err(e) => errors.push(e),
            }
        }
        self.disc.pos.traces = traces;
        self.disc.pos.errors = errors;
        self.disc.pos.key = key;
    }

    /// Put the window's value into the Discovery thresholds and remember it came from controls.
    pub fn positivity_apply(&mut self) -> Result<(), String> {
        let Some(input) = self.disc.input.as_ref() else { return Err("pool the events first".into()) };
        let p = &self.disc.pos;
        if positivity::negative_reference(&p.traces).is_none() {
            return Err("mark an unstained or FMO control first".into());
        }
        if !p.value.is_finite() {
            return Err("the threshold must be a number".into());
        }
        let (ch, value, basis, transform) = (p.channel.clone(), p.value, p.basis.clone(), input.request.transform);
        self.disc.thresholds.insert(ch.clone(), value);
        self.disc.control_thr.insert(ch.clone(), ControlThreshold { value, basis: basis.clone(), transform });
        self.disc.thr_basis.insert(ch.clone(), format!("controls: {basis}"));
        self.disc_rename();
        let using = if self.disc.name_method == crate::embed::NameMethod::Threshold { "" } else { " Clusters are named with these thresholds when 'Name by' is set to 'My marker thresholds'." };
        self.status = format!("{} threshold {value:.3} from controls: {basis}.{using}", short_name(&ch));
        self.session.log.push(format!("Discovery threshold for {ch}: {value:.4} (transformed units), {basis}"));
        Ok(())
    }

    pub(super) fn positivity_window(&mut self, ctx: &egui::Context) {
        if !self.disc.pos.open {
            return;
        }
        let Some(input) = self.disc.input.clone() else {
            self.disc.pos.open = false;
            return;
        };
        let Some(j) = input.request.features.iter().position(|f| *f == self.disc.pos.channel) else {
            self.disc.pos.open = false;
            return;
        };
        self.positivity_load();
        let pooled = input.column(j);
        let names: Vec<String> = self.session.samples().iter().map(|s| s.name.trim_end_matches(".fcs").to_string()).collect();
        let channel = self.disc.pos.channel.clone();
        let title = format!("Threshold from controls — {}", self.session.channel_label(&channel));
        let transform_text = match input.request.transform {
            FeatureTransform::Arcsinh(c) => format!("arcsinh(x / {c})"),
            FeatureTransform::None => "untransformed".into(),
            t @ FeatureTransform::Logicle => t.describe(),
        };
        let fmo_line = self.session.fmo(&channel).map(|f| (input.request.transform.apply(f.level), f.source.clone()));
        let mut open = true;
        let (mut apply, mut cancel) = (false, false);
        egui::Window::new(title).id(egui::Id::new("positivity_window")).open(&mut open).collapsible(false).resizable(true).default_width(900.0).show(ctx, |ui| {
            ui.horizontal_top(|ui| {
                // ---- roles
                ui.vertical(|ui| {
                    ui.set_width(300.0);
                    theme::section(ui, "Controls");
                    theme::caption(ui, "Mark the tubes for this marker. Unstained or FMO is required; a single stain shows where the positives sit.");
                    egui::ScrollArea::vertical().max_height(330.0).show(ui, |ui| {
                        egui::Grid::new("pos_roles").num_columns(2).striped(true).show(ui, |ui| {
                            for (i, name) in names.iter().enumerate() {
                                let role = &mut self.disc.pos.roles[i];
                                ui.label(RichText::new(name).size(12.0).color(if *role == Role::Ignore { theme::muted() } else { theme::text() })).on_hover_text(name);
                                super::theme::combo(("pos_role", i)).width(110.0).selected_text(RichText::new(role.label()).color(role_colour(*role))).show_ui(ui, |ui| {
                                    for r in Role::ALL {
                                        ui.selectable_value(role, r, r.label());
                                    }
                                });
                                ui.end_row();
                            }
                        });
                    });
                });
                ui.separator();
                // ---- plot and controls
                ui.vertical(|ui| {
                    let p = &mut self.disc.pos;
                    let sets: Vec<&[f64]> = p.traces.iter().map(|t| t.values.as_slice()).chain(std::iter::once(pooled.as_slice())).collect();
                    let rect = plot_panel::room(ui, "threshold", egui::vec2(520.0, 340.0));
                    let resp = ui.interact(rect.shrink(14.0), egui::Id::new("threshold line"), Sense::click_and_drag());
                    if let Some((lo, hi, curves)) = positivity::curves(&sets, 128) {
                        let f = Frame::new(rect, lo, hi, 0.0, 1.05);
                        p.plot_rect = Some(f.rect);
                        p.plot_range = (lo, hi);
                        f.draw_axes(ui);
                        // single stains filled, negatives as lines, pooled samples last and thin
                        for (t, (x, y)) in p.traces.iter().zip(&curves) {
                            if t.role == Role::SingleStain {
                                // filled: one quad per bin step down to the baseline (each quad is convex)
                                let base = f.to_screen(f.x0, 0.0).y;
                                let pts: Vec<Pos2> = x.iter().zip(y).map(|(a, b)| f.to_screen(*a, *b)).collect();
                                let painter = ui.painter_at(f.rect);
                                for w in pts.windows(2) {
                                    painter.add(Shape::convex_polygon(vec![w[0], w[1], Pos2::new(w[1].x, base), Pos2::new(w[0].x, base)], C_SINGLE.gamma_multiply(0.35), Stroke::NONE));
                                }
                                f.line(ui, x, y, C_SINGLE, 1.5);
                            }
                        }
                        for (t, (x, y)) in p.traces.iter().zip(&curves) {
                            if t.role != Role::SingleStain {
                                f.line(ui, x, y, role_colour(t.role), 2.0);
                            }
                        }
                        if let Some((x, y)) = curves.last() {
                            f.line(ui, x, y, C_POOLED.gamma_multiply(0.6), 1.0);
                        }
                        if let Some((level, _)) = &fmo_line {
                            f.vline(ui, *level, Color32::from_rgb(0xB0, 0x7C, 0xF0), "graph FMO");
                        }
                        // the threshold: dashed, draggable
                        if p.value >= f.x0 && p.value <= f.x1 {
                            let (a, b) = (f.to_screen(p.value, f.y0), f.to_screen(p.value, f.y1));
                            ui.painter_at(f.rect).extend(Shape::dashed_line(&[a, b], Stroke::new(2.0_f32, C_LINE), 6.0, 4.0));
                        }
                        if resp.dragged() || resp.clicked() {
                            if let Some(pos) = resp.interact_pointer_pos() {
                                let fx = ((pos.x - f.rect.left()) / f.rect.width()).clamp(0.0, 1.0) as f64;
                                p.value = f.x0 + fx * (f.x1 - f.x0);
                                p.basis = match positivity::negative_reference(&p.traces) {
                                    Some(n) => format!("set by eye against {}", n.source),
                                    None => "set by eye".into(),
                                };
                            }
                        }
                        if resp.hovered() {
                            ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                        }
                    }
                    plot_panel::grips(ui, "threshold", rect);
                    // legend
                    ui.horizontal_wrapped(|ui| {
                        for t in &p.traces {
                            ui.label(RichText::new("■").color(role_colour(t.role)));
                            ui.label(RichText::new(format!("{} {}", t.role.label(), t.source)).size(11.0));
                        }
                        ui.label(RichText::new("■").color(C_POOLED.gamma_multiply(0.6)));
                        ui.label(RichText::new("pooled samples (not used to set it)").size(11.0));
                    });
                    theme::caption(ui, format!("Each curve is scaled to its own peak: the heights are shapes, not counts. x = {transform_text}, the units of the map. Click or drag on the plot to move the line."));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("Threshold");
                        let raw_now = input.request.transform.invert(p.value);
                        let changed = ui.add(egui::DragValue::new(&mut p.value).speed(0.01).max_decimals(4)).on_hover_text("In the map's units (the x axis)").changed();
                        ui.label(RichText::new(format!("= {raw_now:.0} raw")).size(11.0).color(theme::muted()));
                        if changed {
                            p.basis = match positivity::negative_reference(&p.traces) {
                                Some(n) => format!("typed, checked against {}", n.source),
                                None => "typed".into(),
                            };
                        }
                        ui.separator();
                        ui.label("Auto");
                        let label = match p.auto {
                            Auto::Percentile(_) => "Percentile of the negative control".to_string(),
                            Auto::Split(m) => format!("{} split of the single stain", m.label()),
                        };
                        super::theme::combo("pos_auto").width(240.0).selected_text(label).show_ui(ui, |ui| {
                            let pct = if let Auto::Percentile(q) = p.auto { q } else { 99.0 };
                            ui.selectable_value(&mut p.auto, Auto::Percentile(pct), "Percentile of the negative control").on_hover_text("The FMO when there is one, else the unstained tube: the standard way to set a gate from an FMO");
                            for m in ThresholdMethod::ALL {
                                ui.selectable_value(&mut p.auto, Auto::Split(m), format!("{} split of the single stain", m.label())).on_hover_text(m.hint());
                            }
                        });
                        if let Auto::Percentile(q) = &mut p.auto {
                            ui.add(egui::DragValue::new(q).range(50.0..=100.0).speed(0.1).suffix(" %"));
                        }
                        if ui.button("Auto").clicked() {
                            match positivity::auto_threshold(&p.traces, p.auto) {
                                Ok((v, basis)) => {
                                    p.value = v;
                                    p.basis = basis;
                                }
                                Err(e) => p.errors.push(format!("Auto: {e}")),
                            }
                        }
                        if let Some((level, source)) = &fmo_line {
                            if ui.button("Use graph FMO line").on_hover_text(format!("The FMO level set in a graph window: {source}")).clicked() {
                                p.value = *level;
                                p.basis = format!("FMO level set in a graph window ({source})");
                            }
                        }
                    });
                    // what the line does to each tube
                    ui.add_space(4.0);
                    egui::Grid::new("pos_pct").num_columns(2).show(ui, |ui| {
                        for t in &p.traces {
                            ui.label(RichText::new(format!("{} {}", t.role.label(), t.source)).size(12.0).color(role_colour(t.role)));
                            ui.label(RichText::new(format!("{:.2} % above", positivity::percent_above(&t.values, p.value))).monospace());
                            ui.end_row();
                        }
                        ui.label(RichText::new("Pooled samples of the map").size(12.0).color(theme::muted()));
                        ui.label(RichText::new(format!("{:.2} % above", positivity::percent_above(&pooled, p.value))).monospace());
                        ui.end_row();
                    });
                    theme::caption(ui, format!("Rests on: {}", p.basis));
                    for e in &p.errors {
                        ui.label(RichText::new(e).size(11.0).color(theme::warn()));
                    }
                    let has_neg = positivity::negative_reference(&p.traces).is_some();
                    if !has_neg {
                        ui.label(RichText::new("Mark an unstained or FMO control: without one this would not be a control-derived threshold.").color(theme::warn()));
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        apply = ui.add_enabled(has_neg && p.value.is_finite(), egui::Button::new(RichText::new("Use this threshold").strong()).fill(theme::accent_dim())).clicked();
                        cancel = ui.button("Cancel").clicked();
                    });
                });
            });
        });
        if apply {
            match self.positivity_apply() {
                Ok(()) => self.disc.pos.open = false,
                Err(e) => self.disc.pos.errors.push(e),
            }
        }
        if cancel || !open {
            self.disc.pos.open = false;
        }
    }
}
