//! A screen that has nothing to show yet: its name and one line, never an empty window.

use super::{icons, theme, Module};
use eframe::egui::{self, RichText};

pub fn placeholder(ui: &mut egui::Ui, m: Module) {
    egui::Frame::none().inner_margin(egui::Margin::same(28.0)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(24.0), egui::Sense::hover());
            icons::paint(ui.painter(), r, m.icon_shape(), theme::text());
            ui.label(RichText::new(m.label()).strong().size(22.0));
        });
        ui.add_space(10.0);
        theme::caption(ui, "Every analysis is on its own screen, in the bar at the left.");
    });
}
