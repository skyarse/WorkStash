pub mod access;
pub mod catalog;
pub mod details;
pub mod editor;
mod icons;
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

fn section_label(lang: Lang, id: i64, name: &str) -> &str {
    if id == 1 {
        tr(lang, "nav.inbox")
    } else {
        name
    }
}

pub(crate) fn secret_field(
    ui: &mut egui::Ui,
    edit: egui::TextEdit<'_>,
    enabled: bool,
) -> egui::Response {
    let response = ui.add_enabled(enabled, edit.password(true));
    // egui otherwise retains plain text for undo across credentials and server profiles.
    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
        state.clear_undoer();
        state.store(ui.ctx(), response.id);
    }
    response
}
