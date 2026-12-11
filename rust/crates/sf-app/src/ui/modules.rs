//! The screen for a module that exists in the original app but is not built into the Rust front end (only Plugins now).
//! They say plainly what the module does and how far the Rust port is, instead of pretending.

use super::{icons, theme, Module};
use eframe::egui::{self, RichText};

/// `(what the original module does, status of the Rust port)`.
pub fn info(m: Module) -> (&'static str, &'static str) {
    match m {
        Module::Plugins => ("Run optional analysis plugins (R-based tools such as PeacoQC and FlowMagic).", "Not ported yet. By decision, R is plugins-only; the core runs without it."),
        _ => ("", ""),
    }
}

pub fn placeholder(ui: &mut egui::Ui, m: Module) {
    let (what, status) = info(m);
    egui::Frame::none().inner_margin(egui::Margin::same(28.0)).show(ui, |ui| {
        ui.horizontal(|ui| {
            // the same drawn icon as the module bar, not a text symbol
            let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(24.0), egui::Sense::hover());
            icons::paint(ui.painter(), r, m.icon_shape(), theme::text());
            ui.label(RichText::new(m.label()).strong().size(22.0));
        });
        ui.add_space(10.0);
        egui::Frame::none().fill(theme::panel_2()).rounding(10.0).inner_margin(egui::Margin::same(16.0)).show(ui, |ui| {
            ui.set_width(ui.available_width().min(720.0));
            theme::section(ui, "In the original app");
            ui.label(what);
            ui.add_space(10.0);
            theme::section(ui, "State of the Rust port");
            ui.label(RichText::new(status).color(theme::warn()));
        });
    });
}
