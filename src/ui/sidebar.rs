use crate::{app::App, catalog::Scope, desktop::Picker, panel::Panel, ui::navigation_button};
use eframe::egui::{self, RichText};

pub fn show(app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context) {
    ui.label(RichText::new("WorkStash").size(23.).strong());
    ui.add_space(13.);
    for (scope, label) in [
        (Scope::All, "Все материалы"),
        (Scope::Favorites, "Избранное"),
    ] {
        if navigation_button(ui, app.scope == scope, label).clicked() {
            app.switch_scope(scope);
        }
    }

    ui.add_space(14.);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Разделы").strong().weak());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let button = ui.button("+ Раздел");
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
            ui.label(RichText::new("Теги").strong().weak());
            if app.tag_filter.is_some() && ui.small_button("Сбросить").clicked() {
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
        let button = ui.button("Настройки…");
        app.trigger(&button, Panel::Settings);
        if ui
            .add_enabled(
                app.import_job.is_none() && app.picker_job.is_none(),
                egui::Button::new("Сменить библиотеку…"),
            )
            .clicked()
        {
            app.start_picker(Picker::Library, ctx);
        }
    });
}
