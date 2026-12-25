use crate::{
    app::App,
    appearance,
    catalog::{Scope, Sort},
    i18n::{tr, tr_fmt},
    panel::Panel,
    ui::favorite_label,
};
use eframe::egui::{self, RichText};

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    let title = match app.scope {
        Scope::All => tr(lang, "nav.all"),
        Scope::Recent => tr(lang, "nav.recent"),
        Scope::Trash => tr(lang, "nav.trash"),
        Scope::Favorites => tr(lang, "nav.favorites"),
        Scope::Section(id) => app
            .sections
            .iter()
            .find(|s| s.0 == id)
            .map_or(tr(lang, "nav.section_fallback"), |s| {
                super::section_label(lang, s.0, &s.1)
            }),
    }
    .to_owned();

    if let Some(id) = app.scope.section() {
        let mut path = Vec::new();
        let mut cur = app.workspace.sections.get(&id).and_then(|s| s.parent);
        while let Some(p) = cur {
            if path.contains(&p) {
                break;
            }
            path.push(p);
            cur = app.workspace.sections.get(&p).and_then(|s| s.parent);
        }
        let mut jump = None;
        ui.horizontal_wrapped(|ui| {
            for p in path.iter().rev() {
                if let Some((_, name)) = app.sections.iter().find(|(k, _)| k == p) {
                    if ui.link(crate::workspace::leaf(name)).clicked() {
                        jump = Some(*p);
                    }
                    ui.weak("›");
                }
            }
        });
        if let Some(p) = jump {
            app.switch_scope(Scope::Section(p));
            return;
        }
    }
    let title = if app.scope.section().is_some() {
        crate::workspace::leaf(&title).to_owned()
    } else {
        title
    };
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 120.).max(40.);
        let heading = if width < 220. {
            RichText::new(&title).size(18.)
        } else {
            RichText::new(&title).heading()
        };
        let header = egui::Label::new(heading).halign(egui::Align::LEFT).wrap();
        ui.allocate_ui_with_layout(
            egui::vec2(width, 34.),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_width(width);
                ui.add(header).on_hover_text(&title);
            },
        );
        if app.scope == Scope::Trash {
            return;
        }
        let button = ui.add_sized(
            [112., 34.],
            appearance::primary_button(ui, tr(lang, "catalog.add")),
        );
        app.trigger(&button, Panel::Add);
    });

    if app.scope.section().is_some_and(|id| id != 1) {
        ui.horizontal_wrapped(|ui| {
            let rename_btn = ui.small_button(tr(lang, "catalog.rename_section"));
            if rename_btn.clicked() {
                app.section_name = crate::workspace::leaf(&title).to_owned();
                app.workspace.edit = app
                    .workspace
                    .sections
                    .get(&app.scope.section().unwrap())
                    .cloned()
                    .unwrap_or_default();
            }
            app.trigger(&rename_btn, Panel::RenameSection);

            let del_btn = ui
                .add_enabled(
                    app.import_job.is_none(),
                    egui::Button::new(tr(lang, "catalog.delete_section")).small(),
                )
                .on_disabled_hover_text(tr(lang, "catalog.wait_import"));
            app.trigger(&del_btn, Panel::DeleteSection);
        });
    }

    if app.palette.is_some() {
        super::palette::show(app, ui);
        return;
    }
    if app.scope == Scope::Trash {
        trash(app, ui);
        return;
    }
    ui.horizontal(|ui| {
        let input = search_input(
            ui,
            &mut app.query,
            "catalog-search",
            &tr(lang, "catalog.search_hint").replace(
                "Ctrl+K",
                match app.desk.settings.jump_key.as_str() {
                    "J" => "Ctrl+J",
                    "G" => "Ctrl+G",
                    _ => "Ctrl+K",
                },
            ),
        );
        if app.focus_search {
            input.request_focus();
            app.focus_search = false;
        }
        if ui
            .add_enabled(
                !app.query.is_empty(),
                egui::Button::new("×").min_size(egui::vec2(29., 30.)),
            )
            .on_hover_text(tr(lang, "catalog.clear_search"))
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
                .selectable_label(app.kind_filter.is_none(), tr(lang, "catalog.all_kinds"))
                .clicked()
            {
                app.kind_filter = None;
            }
            let kinds = app.catalog_view.kinds.clone();
            for kind in kinds {
                if ui
                    .selectable_label(app.kind_filter == Some(kind), kind.tab_label(lang))
                    .clicked()
                {
                    app.kind_filter = Some(kind);
                }
            }
        });
    }

    ui.separator();
    ui.horizontal_wrapped(|ui| {
        if app.scope == Scope::Recent {
            ui.weak(tr(lang, "recent.order"));
        } else {
            egui::ComboBox::from_id_salt("catalog-sort")
                .selected_text(app.sort.label_for(lang))
                .show_ui(ui, |ui| {
                    for order in Sort::OPTIONS {
                        ui.selectable_value(&mut app.sort, order, order.label_for(lang));
                    }
                });
        }
        if ui
            .selectable_label(app.selecting, tr(lang, "catalog.select"))
            .clicked()
        {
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
                .add_enabled(
                    count > 0,
                    egui::Checkbox::new(&mut all, tr(lang, "catalog.select_all")),
                )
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
            let marked_str = app.marked.len().to_string();
            let move_btn = ui.add_enabled(
                !app.marked.is_empty(),
                egui::Button::new(tr_fmt(
                    lang,
                    "catalog.move_count",
                    &[("count", &marked_str)],
                )),
            );
            if move_btn.clicked() {
                app.moving = app.marked.iter().copied().collect();
            }
            app.trigger(&move_btn, Panel::Move);

            let del_label = tr_fmt(lang, "catalog.delete_count", &[("count", &marked_str)]);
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
            RichText::new(tr_fmt(
                lang,
                "catalog.materials_count",
                &[("count", &count.to_string())],
            ))
            .small()
            .color(appearance::secondary_text(ui)),
        );
    }

    if let Some(parent) = app.scope.section().filter(|_| app.query.is_empty()) {
        let mut jump = None;
        egui::ScrollArea::vertical()
            .id_salt("children")
            .max_height(90.)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (id, name) in &app.sections {
                        if app.workspace.sections.get(id).and_then(|s| s.parent) == Some(parent)
                            && ui
                                .small_button(format!(
                                    "{}  {}",
                                    crate::workspace::leaf(name),
                                    app.desk.counts.get(id).unwrap_or(&0)
                                ))
                                .clicked()
                        {
                            jump = Some(*id);
                        }
                    }
                });
            });
        if let Some(id) = jump {
            app.workspace.expand(id);
            app.switch_scope(Scope::Section(id));
            return;
        }
    }
    if count == 0 {
        let message = if !app.query.trim().is_empty() || app.tag_filter.is_some() {
            tr(lang, "catalog.empty_search")
        } else if app.scope == Scope::Recent {
            tr(lang, "recent.empty")
        } else if app.scope == Scope::Favorites {
            tr(lang, "catalog.empty_favorites")
        } else {
            tr(lang, "catalog.empty_default")
        };
        ui.vertical_centered(|ui| {
            ui.add_space(48.);
            ui.label(RichText::new(message).weak());
        });
        return;
    }

    let mut select_id = None;
    let mut favorite_idx = None;
    let mut pin = None;
    let mut reorder = None;
    let mut duplicate = None;
    let mut tab = None;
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
                        let kind = entry_kind.label(lang);
                        let metadata = if entry_fav {
                            format!("★  {kind}")
                        } else {
                            kind.to_owned()
                        };
                        let pinned = app.workspace.pinned.contains(&entry_id);
                        let label = RichText::new(&entry_title).size(15.);
                        let button = if pinned {
                            egui::Button::image_and_text(
                                super::icons::Icon::Pin.image(ui, 15., ui.visuals().text_color()),
                                label,
                            )
                        } else {
                            egui::Button::new(label)
                        };
                        let row_resp = ui.add_sized(
                            [ui.available_width(), 38.],
                            button
                                .sense(egui::Sense::click_and_drag())
                                .shortcut_text(
                                    RichText::new(metadata)
                                        .small()
                                        .color(appearance::secondary_text(ui)),
                                )
                                .truncate()
                                .corner_radius(7)
                                .selected(app.selected == Some(entry_id)),
                        );
                        if row_resp.drag_started() {
                            row_resp.dnd_set_drag_payload(if app.marked.contains(&entry_id) {
                                app.marked.iter().copied().collect::<Vec<_>>()
                            } else {
                                vec![entry_id]
                            });
                        }
                        if let Some(ids) = row_resp.dnd_release_payload::<Vec<i64>>() {
                            reorder = Some((ids, entry_id));
                        }
                        if row_resp.middle_clicked() {
                            tab = Some(entry_id);
                        }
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
                            if matches!(
                                entry_kind,
                                crate::model::EntryKind::Note
                                    | crate::model::EntryKind::Prompt
                                    | crate::model::EntryKind::Snippet
                                    | crate::model::EntryKind::Bookmark
                            ) && ui.button(tr(lang, "desk.duplicate")).clicked()
                            {
                                duplicate = Some(entry_id);
                                ui.close_menu();
                            }
                            if ui.button(tr(lang, "org.tab")).clicked() {
                                tab = Some(entry_id);
                                ui.close_menu();
                            }
                            if ui
                                .button(tr(lang, if pinned { "org.unpin" } else { "org.pin" }))
                                .clicked()
                            {
                                pin = Some((entry_id, !pinned));
                                ui.close_menu();
                            }
                            if ui.button(favorite_label(lang, entry_fav)).clicked() {
                                favorite_idx = Some(index);
                                ui.close_menu();
                            }
                            if entry_kind.is_text()
                                && ui.button(tr(lang, "catalog.copy_text")).clicked()
                            {
                                copy_body_id = Some(entry_id);
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button(tr(lang, "catalog.delete_ellipsis")).clicked() {
                                delete_one = Some((entry_id, row_for_menu.clone()));
                                ui.close_menu();
                            }
                        });
                    });
                });
            }
        });

    if let Some(id) = duplicate {
        let r = (|| -> anyhow::Result<()> {
            let lib = app.library.as_mut().unwrap();
            let new = lib.duplicate_text(id)?;
            app.reload()?;
            app.select_entry(new, false);
            Ok(())
        })();
        app.report(r);
    }
    if let Some((ids, target)) =
        reorder.filter(|(ids, t)| !ids.contains(t) && app.scope != Scope::Recent)
    {
        let rows = &mut app.desk.layout.rows;
        let mut next = Vec::new();
        for &idx in &app.catalog_view.rows {
            let id = app.entries[idx].id;
            if id == target {
                next.extend(ids.iter().copied());
            }
            if !ids.contains(&id) {
                next.push(id);
            }
        }
        let visible: std::collections::HashSet<_> = next.iter().copied().collect();
        next.extend(rows.iter().filter(|id| !visible.contains(id)));
        *rows = next;
        app.sort = Sort::Manual;
        app.catalog_view.invalidate();
    }
    if let Some(id) = tab {
        super::organize::open_tab(app, id);
    }
    if let Some((id, on)) = pin {
        let r = app
            .library
            .as_ref()
            .unwrap()
            .pin(id, on)
            .and_then(|_| app.reload());
        app.report(r);
    }
    if let Some(id) = select_id {
        app.select_entry(id, false);
    }
    if let Some(idx) = favorite_idx {
        app.toggle_favorite(idx);
    }
    if let Some(id) = copy_body_id {
        app.copy_entry_text(id, ui.ctx());
    }
    if let Some((id, anchor)) = delete_one {
        app.deleting = vec![id];
        app.panel = Some(crate::panel::OpenPanel::at(Panel::DeleteEntries, &anchor));
    }
}

pub(crate) fn search_input(
    ui: &mut egui::Ui,
    query: &mut String,
    id: &str,
    hint: &str,
) -> egui::Response {
    ui.scope(|ui| {
        ui.visuals_mut().widgets.inactive.bg_stroke = ui.visuals().window_stroke;
        ui.add_sized(
            [(ui.available_width() - 36.).max(70.), 33.],
            egui::TextEdit::singleline(query)
                .id_salt(id)
                .hint_text(hint)
                .background_color(ui.visuals().window_fill)
                .margin(egui::vec2(10., 6.)),
        )
    })
    .inner
}

fn trash(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    ui.weak(tr(
        lang,
        if app.trash.is_empty() {
            "trash.empty"
        } else {
            "trash.hint"
        },
    ));
    let mut restore = None;
    egui::ScrollArea::vertical()
        .id_salt("trash")
        .show(ui, |ui| {
            for (id, title) in &app.trash {
                ui.push_id(*id, |ui| {
                    ui.strong(title);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(tr(lang, "trash.restore")).clicked() {
                            restore = Some(*id);
                        }
                        let button = ui.add(appearance::danger_button(ui, tr(lang, "trash.purge")));
                        if button.clicked() {
                            app.deleting = vec![*id];
                            app.panel =
                                Some(crate::panel::OpenPanel::at(Panel::DeleteEntries, &button));
                        }
                    });
                    ui.separator();
                });
            }
        });
    if let Some(id) = restore {
        let r = app
            .library
            .as_ref()
            .unwrap()
            .restore(id)
            .and_then(|_| app.reload());
        if r.is_ok() {
            app.status = tr(lang, "trash.restored").into();
        }
        app.report(r);
    }
}
