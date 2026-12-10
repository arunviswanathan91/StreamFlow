//! Gate ▸ Range gate from percentiles…: a range gate on one channel of a population whose edges are percentiles of
//! that population (FlowJo's "by percentile" bounds) or a factor times one percentile (a tethered gate, "2 × median").
//! The edges are recomputed for every sample the gate is applied to. The dialog shows what the gate would keep on this
//! sample before it is made, and warns when a factor times a percentile at or below zero moves the edge the wrong way.
//! Demo: `.taste/demo-v2.3` (approved 2026-12-10).

use super::{shell::thousands, theme, App};
use eframe::egui::{self, RichText};
use sf_gating::{Gate, NodeId};

/// The dialog's settings; `None` in [`App::range_dlg`] when it is closed.
pub struct Dlg {
    pub sample: usize,
    pub parent: NodeId,
    pub chan: String,
    pub tethered: bool,
    /// Percentile range: from and to (0 to 100).
    pub lo: f64,
    pub hi: f64,
    /// Tethered: factor × this percentile, upwards.
    pub pct: f64,
    pub factor: f64,
    pub name: String,
    /// The user typed a name: it is no longer made from the settings.
    pub named: bool,
    /// The parent's values on `chan` (channel, values), read once per channel.
    values: Option<(String, Vec<f64>)>,
}

impl Dlg {
    pub fn new(sample: usize, parent: NodeId, chan: &str) -> Dlg {
        Dlg { sample, parent, chan: chan.to_string(), tethered: false, lo: 90.0, hi: 100.0, pct: 50.0, factor: 2.0, name: String::new(), named: false, values: None }
    }

    /// Why the settings cannot make a gate, if they cannot.
    pub fn problem(&self) -> Option<&'static str> {
        let pct = |p: f64| (0.0..=100.0).contains(&p);
        if self.tethered {
            if !(self.factor > 0.0) {
                return Some("The factor must be above zero.");
            }
            if !pct(self.pct) {
                return Some("Percentiles run from 0 to 100.");
            }
        } else {
            if !pct(self.lo) || !pct(self.hi) {
                return Some("Percentiles run from 0 to 100.");
            }
            if self.lo >= self.hi {
                return Some("The From percentile must be below the To percentile.");
            }
        }
        None
    }
}

/// What the gate would keep on this sample.
struct Preview {
    kept: usize,
    total: usize,
    lo: f64,
    hi: f64,
    /// Tethered: the percentile's own value on this sample.
    anchor: Option<f64>,
}

fn edge(v: f64) -> String {
    if !v.is_finite() || v.abs() >= 1e250 {
        "open".into()
    } else {
        format!("{}", (v * 10.0).round() / 10.0)
    }
}

impl App {
    /// Open the dialog for the population and X channel of graph `id`.
    pub(crate) fn open_range_gate(&mut self, id: u64) {
        if let Some(w) = self.session.window(id) {
            self.range_dlg = Some(Dlg::new(w.sample, w.node, &w.x_chan));
        }
    }

    pub(crate) fn range_gate_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.range_dlg.take() else { return };
        if d.sample >= self.session.samples().len() || self.session.tree(d.sample).path(d.parent).is_err() {
            return;
        }
        if d.values.as_ref().map(|(c, _)| c != &d.chan).unwrap_or(true) {
            d.values = self.session.population_values(d.sample, d.parent, &d.chan).ok().map(|v| (d.chan.clone(), v));
        }
        let scale = self.scale_of(d.sample, &d.chan);
        let word = self.session.gate_word(&d.chan);
        if !d.named {
            d.name = if d.tethered { format!("{word} ≥ {} × P{}", d.factor, d.pct) } else { format!("{word} P{}-P{}", d.lo, d.hi) };
        }
        let problem = d.problem();
        let preview: Option<Result<Preview, String>> = match (&d.values, problem) {
            (Some((_, v)), None) => Some((|| {
                let g = if d.tethered { Gate::tethered(&d.chan, d.pct, d.factor, scale.clone(), v) } else { Gate::percentile(&d.chan, d.lo, d.hi, scale.clone(), v) }.map_err(|e| e.to_string())?;
                let (lo, hi) = g.dynamic_bounds_raw(v).ok_or("This population has no events on that channel.")?;
                let kept = v.iter().filter(|&&x| x >= lo && x < hi).count();
                let total = v.iter().filter(|x| x.is_finite()).count();
                Ok(Preview { kept, total, lo, hi, anchor: d.tethered.then(|| lo / d.factor) })
            })()),
            _ => None,
        };
        let pop = {
            let path = self.session.tree(d.sample).path(d.parent).unwrap_or_default();
            let name = path.last().cloned().unwrap_or_else(|| "All Events".into());
            format!("{} ▸ {}", self.session.sample(d.sample).name, name)
        };
        let parent_count = self.session.count(d.sample, d.parent);
        let channels: Vec<String> = self.session.sample(d.sample).channels.clone();
        let labels: Vec<String> = channels.iter().map(|c| self.session.channel_label(c)).collect();
        let (mut open, mut make, mut cancel) = (true, false, false);
        egui::Window::new("Range gate from percentiles").id(egui::Id::new("range_gate_dlg")).open(&mut open).collapsible(false).resizable(false).default_width(440.0).show(ctx, |ui| {
            egui::Grid::new("range_gate_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label(RichText::new("Population").color(theme::muted()));
                ui.label(format!("{pop} ({})", thousands(parent_count)));
                ui.end_row();
                ui.label(RichText::new("Channel").color(theme::muted()));
                let cur = self.session.channel_label(&d.chan);
                theme::combo("range_gate_chan").selected_text(cur).width(300.0).show_ui(ui, |ui| {
                    for (c, l) in channels.iter().zip(&labels) {
                        if ui.selectable_label(c == &d.chan, l).clicked() {
                            d.chan = c.clone();
                        }
                    }
                });
                ui.end_row();
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut d.tethered, false, "Percentile range");
                ui.selectable_value(&mut d.tethered, true, "Tethered to a percentile");
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if d.tethered {
                    ui.label("Factor");
                    ui.add(egui::DragValue::new(&mut d.factor).speed(0.05).max_decimals(2));
                    ui.label("×  percentile of the parent");
                    ui.add(egui::DragValue::new(&mut d.pct).speed(0.5).max_decimals(1));
                } else {
                    ui.label("From");
                    ui.add(egui::DragValue::new(&mut d.lo).speed(0.5).max_decimals(1).suffix(" %"));
                    ui.label("to");
                    ui.add(egui::DragValue::new(&mut d.hi).speed(0.5).max_decimals(1).suffix(" %"));
                }
            });
            theme::caption(
                ui,
                &if d.tethered {
                    format!("The lower edge is tied to {} × the parent's {}th percentile of {}; the upper edge is open. Worked out again on every sample.", d.factor, d.pct, d.chan)
                } else {
                    format!("Both edges are percentiles of the parent on {}. Worked out again on every sample.", d.chan)
                },
            );
            ui.add_space(4.0);
            match (problem, &preview) {
                (Some(p), _) => {
                    ui.label(RichText::new(p).color(theme::warn()));
                }
                (None, None) => {
                    ui.label(RichText::new("This population has no values on that channel.").color(theme::warn()));
                }
                (None, Some(Err(e))) => {
                    ui.label(RichText::new(e.as_str()).color(theme::warn()));
                }
                (None, Some(Ok(p))) => {
                    let share = if p.total > 0 { 100.0 * p.kept as f64 / p.total as f64 } else { 0.0 };
                    ui.label(RichText::new(format!("{} events · {share:.2} % of the parent · edges {} to {} (data values)", thousands(p.kept), edge(p.lo), edge(p.hi))).strong());
                    if let Some(a) = p.anchor.filter(|&a| a <= 0.0 && d.factor != 1.0) {
                        egui::Frame::none().fill(theme::warn_bg()).inner_margin(8.0).rounding(4.0).show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(format!(
                                "The parent's P{} of {} here is {}. {} × a value at or below zero moves the edge {}, to {}, so the gate keeps {share:.0} % of the events instead of the bright ones. Compensate first, or tie the edge to a higher percentile.",
                                d.pct,
                                d.chan,
                                edge(a),
                                d.factor,
                                if d.factor > 1.0 { "down" } else { "up" },
                                edge(p.lo)
                            )).color(theme::warn())).wrap());
                        });
                    }
                }
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Name").color(theme::muted()));
                if ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(320.0)).changed() {
                    d.named = true;
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                let ok = matches!(preview, Some(Ok(_))) && !d.name.trim().is_empty();
                if ui.add_enabled(ok, egui::Button::new("Make gate")).clicked() {
                    make = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if make {
            let name = d.name.trim().to_string();
            let r = if d.tethered {
                self.session.add_tethered_gate(d.sample, d.parent, &d.chan, &scale, d.pct, d.factor, &name)
            } else {
                self.session.add_percentile_gate(d.sample, d.parent, &d.chan, &scale, d.lo, d.hi, &name)
            };
            match r {
                Ok(n) => {
                    self.status = format!("'{name}': {} events. Its edges follow each sample. Ctrl+Z to undo.", thousands(self.session.count(d.sample, n)));
                    return;
                }
                Err(e) => self.status = e,
            }
        }
        if cancel {
            open = false;
        }
        if open {
            self.range_dlg = Some(d);
        }
    }
}
