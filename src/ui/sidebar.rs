use crate::{
    app::App, catalog::Scope, desktop::Picker, i18n::tr, panel::Panel, ui::navigation_button,
};
use eframe::egui::{self, RichText};

pub fn show(app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context) {
    let lang = app.lang();
    ui.label(RichText::new("WorkStash").size(23.).strong());
    ui.add_space(13.);
    for (scope, key) in [
        (Scope::All, "nav.all"),
        (Scope::Favorites, "nav.favorites"),
        (Scope::Recent, "nav.recent"),
        (Scope::Trash, "nav.trash"),
    ] {
        if navigation_button(
            ui,
            app.scope == scope && app.tag_filter.is_none(),
            tr(lang, key),
        )
        .clicked()
        {
            app.switch_scope(scope);
        }
    }

    ui.add_space(14.);
    ui.horizontal(|ui| {
        ui.label(RichText::new(tr(lang, "nav.sections")).strong().weak());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let button = ui.button(tr(lang, "nav.add_section"));
            if button.clicked() {
                app.section_name.clear();
            }
            app.trigger(&button, Panel::Section);
        });
    });

    let mut destination = None;
    let mut toggle_tag: Option<String> = None;
    let tags_height = if app.tags.is_empty() { 0. } else { 150. };
    egui::ScrollArea::vertical()
        .id_salt("sections-list")
        .max_height((ui.available_height() - 86. - tags_height).max(35.))
        .show(ui, |ui| {
            for (id, name) in &app.sections {
                let scope = Scope::Section(*id);
                let name = super::section_label(lang, *id, name);
                if navigation_button(ui, app.scope == scope && app.tag_filter.is_none(), name)
                    .on_hover_text(name)
                    .clicked()
                {
                    destination = Some(scope);
                }
            }
        });
    if let Some(scope) = destination {
        app.switch_scope(scope);
    }

    if !app.tags.is_empty() {
        ui.add_space(10.);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr(lang, "nav.tags")).strong().weak());
            if app.tag_filter.is_some() && ui.small_button(tr(lang, "nav.reset")).clicked() {
                app.tag_filter = None;
            }
        });
        egui::ScrollArea::vertical()
            .id_salt("tags-list")
            .max_height((ui.available_height() - 86.).max(40.))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (tag, count) in &app.tags {
                        let active = app
                            .tag_filter
                            .as_deref()
                            .is_some_and(|t| t.eq_ignore_ascii_case(tag));
                        let label = format!("#{tag} ({count})");
                        if ui.selectable_label(active, label).clicked() {
                            toggle_tag = Some(tag.clone());
                        }
                    }
                });
            });
    }
    if let Some(tag) = toggle_tag {
        if app.scope == Scope::Trash {
            app.switch_scope(Scope::All);
        }
        if app
            .tag_filter
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case(&tag))
        {
            app.tag_filter = None;
        } else {
            app.tag_filter = Some(tag);
        }
    }

    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
        let button = ui.button(tr(lang, "nav.settings"));
        app.trigger(&button, Panel::Settings);
        if ui
            .add_enabled(
                app.import_job.is_none() && app.picker_job.is_none(),
                egui::Button::new(tr(lang, "nav.switch_library")),
            )
            .clicked()
        {
            app.start_picker(Picker::Library, ctx);
        }
    });
}
