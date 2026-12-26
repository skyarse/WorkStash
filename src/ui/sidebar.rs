use super::icons::Icon;
use crate::{app::App, catalog::Scope, desktop::Picker, i18n::tr, panel::Panel};
use eframe::egui::{self, RichText};

pub fn show(app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context) {
    let lang = app.lang();
    ui.label(RichText::new("WorkStash").size(23.).strong());
    ui.add_space(9.);
    ui.spacing_mut().item_spacing.y = 4.;
    ui.spacing_mut().icon_spacing = 9.;
    if ui
        .add(
            egui::Button::new(tr(lang, "desk.home"))
                .min_size(egui::vec2(ui.available_width(), 30.))
                .selected(app.desk.home),
        )
        .clicked()
        && app.flush_draft_now()
    {
        app.switch_scope(Scope::All);
        app.desk.home = true;
    }
    for (scope, key, icon) in [
        (Scope::All, "nav.all", Icon::Grid),
        (Scope::Favorites, "nav.favorites", Icon::Star),
        (Scope::Recent, "nav.recent", Icon::Clock),
        (Scope::Trash, "nav.trash", Icon::Trash),
    ] {
        let button = egui::Button::image_and_text(
            icon.image(ui, 16., ui.visuals().text_color()),
            tr(lang, key),
        )
        .min_size(egui::vec2(ui.available_width(), 32.))
        .corner_radius(7)
        .selected(!app.desk.home && app.scope == scope && app.tag_filter.is_none());
        if ui.add(button).clicked() {
            app.switch_scope(scope);
        }
    }

    ui.horizontal_wrapped(|ui| {
        if ui.button(tr(lang, "pr.title")).clicked() {
            app.board.open = true;
        }
        if ui
            .button(format!("{} {}", tr(lang, "pr.feed"), app.board.unread))
            .clicked()
        {
            app.board.events = true;
        }
        if ui.button("?").on_hover_text(tr(lang, "pr.help")).clicked() {
            app.board.help = true;
        }
    });
    ui.add_space(6.);
    ui.horizontal(|ui| {
        ui.label(RichText::new(tr(lang, "nav.sections")).strong().weak());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let button = ui.button(tr(lang, "nav.add_section"));
            if button.clicked() {
                app.section_name.clear();
                app.workspace.edit = Default::default();
                app.workspace.edit.parent = app.scope.section().filter(|id| *id != 1);
            }
            app.trigger(&button, Panel::Section);
        });
    });

    let mut toggle_tag: Option<String> = None;
    super::organize::tree(app, ui);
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
        if app.desk.home || app.scope == Scope::Trash {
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
