//! The graph's right-click "Gate tools" menu: FlowJo's gates made from the data rather than drawn (gates on peaks,
//! automatic and merged quadrants, curly quads, percentile and tethered range gates) and "clone gates" (synchronise
//! same-named gates within one sample). Opt-in: nothing here runs until it is chosen. Each is one undo step.

use super::App;
use eframe::egui;
use sf_gating::{GateKind, NodeId};

impl App {
    /// The "Gate tools" submenu of a graph showing population `w.node`.
    pub(super) fn gate_tools_menu(&mut self, ui: &mut egui::Ui, id: u64) {
        let Some(w) = self.session.window(id).cloned() else { return };
        let (si, parent) = (w.sample, w.node);
        let hist = w.kind == crate::density::PlotKind::Histogram;
        let xw = self.session.gate_word(&w.x_chan);
        if ui.button(format!("Gates on peaks ({xw})")).on_hover_text("One range gate per histogram peak, meeting at the valleys between them").clicked() {
            ui.close_menu();
            self.status = match self.session.add_peak_gates(si, parent, &w.x_chan, &w.x_scale, 8) {
                Ok((ids, _)) => format!("{} peak gate(s) on {xw}. Ctrl+Z to undo.", ids.len()),
                Err(e) => e,
            };
        }
        ui.add_enabled_ui(!hist, |ui| {
            for curly in [false, true] {
                let label = if curly { "Auto curly quad" } else { "Auto quadrant" };
                let tip = if curly { "Crosshair at the valleys; the upper and right arms bend with the spread of the negatives (fitted)" } else { "Crosshair at the valley between the two main peaks of each axis" };
                if ui.button(label).on_hover_text(tip).clicked() {
                    ui.close_menu();
                    self.status = match self.session.auto_quadrant(si, parent, (&w.x_chan, &w.x_scale), (&w.y_chan, &w.y_scale), curly) {
                        Ok((_, (x, y), made)) => format!(
                            "{label} at {} = {:.0}, {} = {:.0}{}. Ctrl+Z to undo.",
                            w.x_chan,
                            x,
                            w.y_chan,
                            y,
                            made.map(|m| format!("; curliness {:.2} / {:.2}", m.kx, m.ky)).unwrap_or_default()
                        ),
                        Err(e) => e,
                    };
                }
            }
            let pair = self.bisector_pair(si, parent, &w.x_chan, &w.y_chan);
            for curly in [false, true] {
                let label = if curly { "Merge bisectors → curly quad" } else { "Merge bisectors → quadrant" };
                if ui.add_enabled(pair.is_some(), egui::Button::new(label)).on_disabled_hover_text("Needs a bisector on each axis of this graph under this population").clicked() {
                    ui.close_menu();
                    if let Some((a, b)) = pair {
                        self.status = match self.session.merge_bisectors(si, a, b, curly) {
                            Ok((ids, _)) => format!("{} quadrant populations from the two bisectors. Ctrl+Z to undo.", ids.len()),
                            Err(e) => e,
                        };
                    }
                }
            }
        });
        ui.separator();
        // FlowJo's common settings as plain entries; any other percentile or factor in the dialog
        if ui.button("Range gate from percentiles…").on_hover_text("Choose the percentiles, or a factor times one, and see the count before the gate is made").clicked() {
            ui.close_menu();
            self.open_range_gate(id);
        }
        if ui.button(format!("Top 10 % of {xw} (percentile gate)")).on_hover_text("From the 90th percentile of this population up; the edge is recomputed for every sample").clicked() {
            ui.close_menu();
            let name = format!("{xw} top 10%");
            self.status = match self.session.add_percentile_gate(si, parent, &w.x_chan, &w.x_scale, 90.0, 100.0, &name) {
                Ok(n) => format!("'{name}': {} events. Its edge follows each sample. Ctrl+Z to undo.", self.session.count(si, n)),
                Err(e) => e,
            };
        }
        if ui.button(format!("Above 2 × median {xw} (tethered gate)")).on_hover_text("From twice this population's median up; the edge is recomputed for every sample").clicked() {
            ui.close_menu();
            let name = format!("{xw} > 2x median");
            self.status = match self.session.add_tethered_gate(si, parent, &w.x_chan, &w.x_scale, 50.0, 2.0, &name) {
                Ok(n) => format!("'{name}': {} events. Its edge follows each sample. Ctrl+Z to undo.", self.session.count(si, n)),
                Err(e) => e,
            };
        }
    }

    /// One half of a bisector on each of the two channels, directly under `parent`.
    fn bisector_pair(&self, si: usize, parent: NodeId, x: &str, y: &str) -> Option<(NodeId, NodeId)> {
        let t = self.session.tree(si);
        let kids = t.children(parent).ok()?.to_vec();
        let half = |chan: &str| {
            kids.iter().copied().find(|&k| {
                self.session.gate_of(si, k).map_or(false, |g| {
                    matches!(g.kind, GateKind::Interval) && g.y_chan.is_none() && g.x_chan == chan && g.xs.len() == 2 && (g.xs[0].abs() >= 1e250) != (g.xs[1].abs() >= 1e250)
                })
            })
        };
        Some((half(x)?, half(y)?))
    }

    /// Gate menu: give this gate's geometry to the same-named gates of this sample.
    pub(super) fn gate_clone_same_named(&mut self, si: usize, node: NodeId) {
        self.status = match self.session.sync_same_named(si, node) {
            Ok(v) if v.is_empty() => "No other gate of this name, type and channels differs from it in this sample.".into(),
            Ok(v) => format!("Cloned onto {} same-named gate(s) in this sample. Ctrl+Z to undo.", v.len()),
            Err(e) => e,
        };
    }
}
