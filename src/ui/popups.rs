use crate::{
    app::{App, SecretTask},
    appearance,
    catalog::Scope,
    desktop::{self, Picker},
    model::EntryKind,
    panel::Panel,
    ui::server,
};
use anyhow::{Context, Result};
use eframe::egui::{self, RichText};

pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(open) = app.panel else {
        return;
    };
    let bounds = open.draw(ctx, |ui| match open.kind {
        Panel::Add => {
            ui.label(RichText::new("Создать").small());
            for kind in [EntryKind::Note, EntryKind::Credential] {
                if ui.button(kind.display_name()).clicked() {
                    app.new_draft(kind);
                }
            }
            ui.separator();
            ui.label(RichText::new("Импортировать").small());
            for (label, picker) in [
                ("Файл…", Picker::File),
                ("Папку…", Picker::Folder),
                ("Из Joplin (.jex)…", Picker::Joplin),
            ] {
                if ui
                    .add_enabled(
                        app.import_job.is_none() && app.picker_job.is_none(),
                        egui::Button::new(label),
                    )
                    .clicked()
                {
                    app.panel = None;
                    app.start_picker(picker, ctx);
                }
            }
            if ui.button("Из n8n…").clicked() {
                app.server.get_or_insert_with(Default::default);
                if let Some(panel) = app.panel.as_mut() {
                    panel.kind = Panel::Server;
                }
            }
        }
        Panel::Settings => {
            if let Some(a) = &mut app.appearance {
                let r = a.settings(ui);
                app.report(r);
            }
        }
        Panel::Server => server::show(app, ui),
        Panel::Section | Panel::RenameSection => {
            let rename = open.kind == Panel::RenameSection;
            let label = if rename {
                "Переименовать"
            } else {
                "Создать раздел"
            };
            ui.label("Название раздела");
            let input = ui.text_edit_singleline(&mut app.section_name);
            let button = ui.add_enabled(
                !app.section_name.trim().is_empty(),
                appearance::primary_button(ui, label),
            );
            if button.clicked()
                || (input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                let result = (|| -> Result<()> {
                    let library = app.library.as_ref().unwrap();
                    let id = if rename {
                        let id = app.scope.section().context("Раздел недоступен")?;
                        library.rename_section(id, &app.section_name)?;
                        id
                    } else {
                        library.add_section(&app.section_name)?
                    };
                    app.sections = library.sections()?;
                    if !rename {
                        app.switch_scope(Scope::Section(id));
                    }
                    app.section_name.clear();
                    app.panel = None;
                    Ok(())
                })();
                app.report(result);
            }
        }
        Panel::DeleteSection => {
            ui.strong("Удалить раздел?");
            let busy = app.import_job.is_some();
            if busy {
                ui.label(
                    RichText::new("Дождитесь завершения импорта перед удалением раздела.")
                        .small()
                        .weak(),
                );
            } else {
                ui.label(
                    RichText::new("Выберите, что сделать с материалами в этом разделе:")
                        .small()
                        .weak(),
                );
            }
            let mut action = None;
            if ui
                .add_enabled(
                    !busy,
                    egui::Button::new("Переместить во «Входящие» и удалить"),
                )
                .clicked()
            {
                action = Some(false);
            }
            if ui
                .add_enabled(
                    !busy,
                    appearance::danger_button(ui, "Удалить вместе с материалами"),
                )
                .clicked()
            {
                action = Some(true);
            }
            if ui.button("Отмена").clicked() {
                app.panel = None;
            }
            if let Some(delete_entries) = action {
                let deleted_id = app.scope.section();
                let result = (|| -> Result<Vec<String>> {
                    let id = deleted_id.context("Раздел недоступен")?;
                    app.library
                        .as_mut()
                        .unwrap()
                        .delete_section(id, delete_entries)
                })();
                match result {
                    Ok(tokens) => {
                        if !tokens.is_empty() {
                            app.secret_jobs.push(SecretTask::Delete(
                                desktop::delete_secrets_async(tokens, ctx.clone()),
                            ));
                        }
                        if let (Some(did), Some(d)) = (deleted_id, app.draft.as_mut()) {
                            if d.section == did {
                                if delete_entries && d.id.is_some() {
                                    app.draft = None;
                                } else {
                                    d.section = 1;
                                }
                            }
                        }
                        app.panel = None;
                        app.switch_scope(Scope::All);
                        app.status = "Раздел удалён".into();
                        let r = app.reload();
                        app.report(r);
                    }
                    Err(err) => app.status = format!("{err:#}"),
                }
            }
        }
        Panel::Move => {
            ui.strong("Переместить в раздел");
            let mut target = None;
            for (id, name) in &app.sections {
                if ui.button(name).clicked() {
                    target = Some(*id);
                }
            }
            if let Some(id) = target {
                let r = app
                    .library
                    .as_mut()
                    .unwrap()
                    .move_entries(&app.moving, id)
                    .and_then(|_| app.reload());
                if r.is_ok() {
                    if let Some(d) = app.draft.as_mut() {
                        if d.id.is_some_and(|did| app.moving.contains(&did)) {
                            d.section = id;
                        }
                    }
                    app.status = format!("Перемещено записей: {}", app.moving.len());
                    app.panel = None;
                    app.marked.clear();
                    app.clear_selection();
                    app.selecting = false;
                }
                app.report(r);
            }
        }
        Panel::DeleteEntries => {
            let count = app.deleting.len();
            ui.strong(if count == 1 {
                "Удалить материал?".to_owned()
            } else {
                format!("Удалить материалы ({count})?")
            });
            ui.label(
                RichText::new(
                    "Локальные копии файлов и связанные секреты будут удалены безвозвратно.",
                )
                .small()
                .weak(),
            );
            ui.horizontal(|ui| {
                if ui.add(appearance::danger_button(ui, "Удалить")).clicked() {
                    let ids = app.deleting.clone();
                    app.delete_selected_entries(ids, ctx);
                }
                if ui.button("Отмена").clicked() {
                    app.deleting.clear();
                    app.panel = None;
                }
            });
        }
    });

    if let Some(current) = &mut app.panel {
        if current.kind == open.kind {
            current.record_bounds(bounds);
        } else {
            ctx.request_repaint();
        }
    }
}
