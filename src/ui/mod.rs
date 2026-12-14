pub mod access;
pub mod catalog;
pub mod details;
pub mod editor;
pub mod import_preview;
pub mod organize;
pub mod palette;
pub mod popups;
pub mod rich;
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

fn section_label(lang: Lang, id: i64, name: &str) -> &str {
    if id == 1 {
        tr(lang, "nav.inbox")
    } else {
        name
    }
}

fn secret_field(ui: &mut egui::Ui, edit: egui::TextEdit<'_>, enabled: bool) -> egui::Response {
    let response = ui.add_enabled(enabled, edit.password(true));
    // egui otherwise retains plain text for undo across credentials and server profiles.
    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
        state.clear_undoer();
        state.store(ui.ctx(), response.id);
    }
    response
}
