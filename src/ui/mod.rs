pub mod catalog;
pub mod details;
pub mod editor;
pub mod palette;
pub mod popups;
pub mod server;
pub mod sidebar;

use eframe::egui;

pub fn favorite_label(favorite: bool) -> &'static str {
    if favorite {
        "Убрать из избранного"
    } else {
        "В избранное"
    }
}

pub fn navigation_button(ui: &mut egui::Ui, selected: bool, title: &str) -> egui::Response {
    ui.add(
        egui::Button::new(title)
            .min_size(egui::vec2(ui.available_width(), 32.))
            .truncate()
            .corner_radius(7)
            .selected(selected),
    )
}
