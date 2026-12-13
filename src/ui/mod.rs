pub mod catalog;
pub mod details;
pub mod editor;
pub mod palette;
pub mod popups;
pub mod server;
pub mod sidebar;

use crate::i18n::{tr, Lang};
use eframe::egui;

pub fn favorite_label(lang: Lang, favorite: bool) -> &'static str {
    if favorite {
        tr(lang, "fav.remove")
    } else {
        tr(lang, "fav.add")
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
