use crate::{
    app::App,
    appearance,
    catalog::{Scope, Sort},
    panel::Panel,
    ui::favorite_label,
};
use eframe::egui::{self, RichText};

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let title = match app.scope {
        Scope::All => "Все материалы",
        Scope::Favorites => "Избранное",
        Scope::Section(id) => app
            .sections
            .iter()
            .find(|s| s.0 == id)
            .map_or("Раздел", |s| &s.1),
    }
    .to_owned();

    ui.horizontal(|ui| {
        let header = egui::Label::new(RichText::new(&title).heading())
            .halign(egui::Align::LEFT)
            .truncate();
        ui.add_sized([(ui.available_width() - 126.).max(40.), 34.], header)
            .on_hover_text(&title);
        let button = ui.add_sized([112., 34.], appearance::primary_button(ui, "+ Добавить"));
        app.trigger(&button, Panel::Add);
    });

    if app.scope.section().is_some_and(|id| id != 1) {
        ui.horizontal_wrapped(|ui| {
            let rename_btn = ui.small_button("Переименовать раздел…");
            if rename_btn.clicked() {
                app.section_name = title.clone();
            }
            app.trigger(&rename_btn, Panel::RenameSection);

            let del_btn = ui
                .add_enabled(
                    app.import_job.is_none(),
                    egui::Button::new("Удалить раздел…").small(),
                )
                .on_disabled_hover_text("Дождитесь завершения импорта");
            app.trigger(&del_btn, Panel::DeleteSection);
        });
    }

    ui.horizontal(|ui| {
        let input = ui
            .scope(|ui| {
                ui.visuals_mut().widgets.inactive.bg_stroke = ui.visuals().window_stroke;
                ui.add_sized(
                    [(ui.available_width() - 36.).max(70.), 33.],
                    egui::TextEdit::singleline(&mut app.query)
                        .hint_text("Поиск по названию, содержимому и тегам")
                        .background_color(ui.visuals().window_fill)
                        .margin(egui::vec2(10., 6.)),
                )
            })
            .inner;
        if app.focus_search {
            input.request_focus();
            app.focus_search = false;
        }
        if ui
            .add_enabled(
                !app.query.is_empty(),
                egui::Button::new("×").min_size(egui::vec2(29., 30.)),
            )
            .on_hover_text("Очистить поиск")
            .clicked()
        {
            app.query.clear();
            input.request_focus();
        }
    });

    app.refresh_catalog();
    if !app.catalog_view.kinds.is_empty() {
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(app.kind_filter.is_none(), "Все")
                .clicked()
            {
                app.kind_filter = None;
            }
            let kinds = app.catalog_view.kinds.clone();
            for kind in kinds {
                if ui
                    .selectable_label(app.kind_filter == Some(kind), kind.tab_name())
                    .clicked()
                {
                    app.kind_filter = Some(kind);
                }
            }
        });
    }

    ui.separator();
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt("catalog-sort")
            .selected_text(app.sort.label())
            .show_ui(ui, |ui| {
                for order in Sort::OPTIONS {
                    ui.selectable_value(&mut app.sort, order, order.label());
                }
            });
        if ui.selectable_label(app.selecting, "Выбрать").clicked() {
            app.selecting = !app.selecting;
            app.marked.clear();
        }
    });

    app.refresh_catalog();
    let count = app.catalog_view.rows.len();
    if app.selecting {
        ui.horizontal_wrapped(|ui| {
            let mut all = count > 0 && app.marked.len() == count;
            if ui
                .add_enabled(count > 0, egui::Checkbox::new(&mut all, "Все в списке"))
                .changed()
            {
                app.marked.clear();
                if all {
                    app.marked.extend(
                        app.catalog_view
                            .rows
                            .iter()
                            .map(|&index| app.entries[index].id),
                    );
                }
            }
            let move_btn = ui.add_enabled(
                !app.marked.is_empty(),
                egui::Button::new(format!("Переместить… ({})", app.marked.len())),
            );
            if move_btn.clicked() {
                app.moving = app.marked.iter().copied().collect();
            }
            app.trigger(&move_btn, Panel::Move);

            let del_label = format!("Удалить… ({})", app.marked.len());
            let del_btn = ui.add_enabled(
                !app.marked.is_empty(),
                appearance::danger_button(ui, &del_label),
            );
            if del_btn.clicked() {
                app.deleting = app.marked.iter().copied().collect();
            }
            app.trigger(&del_btn, Panel::DeleteEntries);
        });
    } else if count > 0 {
        ui.label(
            RichText::new(format!("Материалы · {count}"))
                .small()
                .color(appearance::secondary_text(ui)),
        );
    }

    if count == 0 {
        let message = if !app.query.trim().is_empty() {
            "Ничего не найдено. Попробуйте изменить запрос."
        } else if app.scope == Scope::Favorites {
            "Откройте материал и добавьте его в избранное."
        } else {
            "Перетащите сюда файл или папку либо создайте запись."
        };
        ui.vertical_centered(|ui| {
            ui.add_space(48.);
            ui.label(RichText::new(message).weak());
        });
        return;
    }

    let mut select_id = None;
    let mut favorite_idx = None;
    let mut copy_body_id = None;
    let mut delete_one: Option<(i64, egui::Response)> = None;

    egui::ScrollArea::vertical()
        .id_salt("catalog")
        .auto_shrink([false, false])
        .show_rows(ui, 38., count, |ui, range| {
            for row in range {
                let index = app.catalog_view.rows[row];
                let entry = &app.entries[index];
                let entry_id = entry.id;
                let entry_kind = entry.kind;
                let entry_fav = entry.favorite;
                let entry_title = entry.title.clone();

                ui.push_id(entry_id, |ui| {
                    ui.horizontal(|ui| {
                        if app.selecting {
                            let mut checked = app.marked.contains(&entry_id);
                            if ui.checkbox(&mut checked, "").changed() {
                                if checked {
                                    app.marked.insert(entry_id);
                                } else {
                                    app.marked.remove(&entry_id);
                                }
                            }
                        }
                        let kind = entry_kind.display_name();
                        let metadata = if entry_fav {
                            format!("★  {kind}")
                        } else {
                            kind.to_owned()
                        };
                        let row_resp = ui.add_sized(
                            [ui.available_width(), 38.],
                            egui::Button::new(RichText::new(&entry_title).size(15.))
                                .shortcut_text(
                                    RichText::new(metadata)
                                        .small()
                                        .color(appearance::secondary_text(ui)),
                                )
                                .truncate()
                                .corner_radius(7)
                                .selected(app.selected == Some(entry_id)),
                        );
                        if row_resp.clicked() {
                            if app.selecting {
                                if !app.marked.remove(&entry_id) {
                                    app.marked.insert(entry_id);
                                }
                            } else {
                                select_id = Some(entry_id);
                            }
                        }
                        let row_for_menu = row_resp.clone();
                        row_resp.on_hover_text(&entry_title).context_menu(|ui| {
                            if ui.button(favorite_label(entry_fav)).clicked() {
                                favorite_idx = Some(index);
                                ui.close_menu();
                            }
                            if entry_kind.is_text() && ui.button("Скопировать текст").clicked()
                            {
                                copy_body_id = Some(entry_id);
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button("Удалить…").clicked() {
                                delete_one = Some((entry_id, row_for_menu.clone()));
                                ui.close_menu();
                            }
                        });
                    });
                });
            }
        });

    if let Some(id) = select_id {
        app.select_entry(id, false);
    }
    if let Some(idx) = favorite_idx {
        app.toggle_favorite(idx);
    }
    if let Some(id) = copy_body_id {
        if let Some(lib) = app.library.as_ref() {
            match lib.full_entry_text(id) {
                Ok(Some(text)) => {
                    ui.ctx().copy_text(text);
                    app.status = "Текст скопирован".into();
                }
                Ok(None) => {}
                Err(err) => app.status = format!("{err:#}"),
            }
        }
    }
    if let Some((id, anchor)) = delete_one {
        app.deleting = vec![id];
        app.panel = Some(crate::panel::OpenPanel::at(Panel::DeleteEntries, &anchor));
    }
}
