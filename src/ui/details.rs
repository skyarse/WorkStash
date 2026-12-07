use crate::{
    app::{App, Draft},
    appearance,
    catalog::Scope,
    desktop, joplin,
    library::asset_path,
    model::EntryKind,
    panel::{OpenPanel, Panel},
    remote,
    table::TableState,
    ui::{editor, favorite_label},
};
use anyhow::{Context, Result};
use eframe::egui::{self, OutputCommand, RichText};
use egui_commonmark::CommonMarkViewer;
use zeroize::Zeroizing;

pub fn show(app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context) {
    if app.draft.is_some() {
        editor::show(app, ui);
        return;
    }

    let Some(detail) = app.selected_detail.clone() else {
        ui.vertical_centered(|ui| {
            ui.add_space(108.);
            ui.label(RichText::new("Выберите материал").size(18.).strong());
        });
        return;
    };

    let entry = &detail.summary;
    let id = entry.id;
    let index = app.entry_index(id);
    let section_name = app
        .sections
        .iter()
        .find(|(sid, _)| *sid == entry.section)
        .map(|(_, name)| name.as_str())
        .unwrap_or("Раздел")
        .to_owned();

    ui.horizontal(|ui| {
        if !app.nav_history.is_empty() && ui.small_button("← Назад").clicked() {
            if let Some(prev) = app.nav_history.pop() {
                app.selected = Some(prev);
                app.load_selected_detail(prev);
            }
        }
        ui.label(RichText::new(format!("{}  /  {section_name}", entry.kind.display_name())).weak());
    });
    ui.heading(&entry.title);
    ui.add_space(4.);

    let mut open_editor = false;
    let mut open_item = false;
    let mut show_in_folder = false;
    let mut open_html = false;
    let mut refresh_n8n = false;
    let mut toggle_fav = false;
    let mut mover = None;
    let mut deleter = None;

    let is_n8n_remote = entry
        .source
        .as_deref()
        .is_some_and(|s| remote::parse_source_url(s).is_some());

    ui.horizontal_wrapped(|ui| {
        if detail.joplin.as_ref().is_some_and(|j| j.is_html) {
            open_html = ui
                .add(appearance::primary_button(ui, "Открыть HTML в браузере"))
                .clicked();
        } else if entry.asset.is_some() {
            let label = if matches!(entry.kind, EntryKind::Folder | EntryKind::Skill) {
                "Открыть папку"
            } else {
                "Открыть файл"
            };
            open_item = ui.add(appearance::primary_button(ui, label)).clicked();
        }
        if entry.kind.is_editable() && ui.button("Редактировать").clicked() {
            open_editor = true;
        }
        if is_n8n_remote
            && ui
                .button("Обновить из n8n")
                .on_hover_text("Загрузить свежий снапшот с сервера n8n")
                .clicked()
        {
            refresh_n8n = true;
        }
        if entry.kind.is_text() && ui.button("Скопировать текст").clicked() {
            ctx.copy_text(detail.body.clone());
            app.status = "Текст скопирован".into();
        }
        if entry.kind.supports_markdown() {
            let label = if app.raw_text_view {
                "Оформление"
            } else {
                "Исходный текст"
            };
            if ui.button(label).clicked() {
                app.raw_text_view = !app.raw_text_view;
            }
        }
        toggle_fav = ui.button(favorite_label(entry.favorite)).clicked();
        mover = Some(ui.button("Переместить…"));
        if entry.asset.is_some() {
            show_in_folder = ui.button("В файловом менеджере").clicked();
        }
        deleter = Some(ui.add(appearance::danger_button(ui, "Удалить…")));
    });

    if open_editor {
        app.open_draft(Draft {
            id: Some(id),
            section: entry.section,
            kind: entry.kind,
            title: entry.title.clone(),
            body: detail.body.clone(),
            restored: false,
            dirty_since: None,
        });
        return;
    }

    if refresh_n8n {
        if let Some(source) = entry.source.as_deref() {
            app.start_quick_n8n_refresh(source, entry.section, ctx);
            if app.pending_refresh.is_none() {
                if let Some(anchor) = &mover {
                    app.panel = Some(OpenPanel::at(Panel::Server, anchor));
                }
            }
        }
    }

    if open_item || show_in_folder {
        let result = (|| -> Result<()> {
            let root = &app.library.as_ref().unwrap().root;
            let path = asset_path(root, entry.asset.as_deref().context("Файл недоступен")?)?;
            if show_in_folder {
                desktop::open_in_file_manager(&path)?;
            } else {
                desktop::open_path(path);
            }
            Ok(())
        })();
        app.report(result);
    }

    if open_html {
        if let Some(jmeta) = &detail.joplin {
            let root = &app.library.as_ref().unwrap().root;
            match joplin::write_offline_html_preview(
                root,
                id,
                &entry.title,
                &detail.body,
                &jmeta.attachments,
            ) {
                Ok(path) => desktop::open_path(path),
                Err(err) => app.status = format!("{err:#}"),
            }
        }
    }

    if toggle_fav {
        if let Some(idx) = index {
            app.toggle_favorite(idx);
        }
    }

    if let Some(button) = mover {
        if button.clicked() {
            app.moving = vec![id];
        }
        app.trigger(&button, Panel::Move);
    }
    if let Some(button) = deleter {
        if button.clicked() {
            app.deleting = vec![id];
        }
        app.trigger(&button, Panel::DeleteEntries);
    }

    // Credential section: async Secret Service + Klipper-safe clipboard + indexed workflow links.
    if entry.kind == EntryKind::Credential {
        ui.separator();
        ui.label("Секрет в системном хранилище");
        ui.add(
            egui::TextEdit::singleline(&mut *app.secret)
                .password(true)
                .hint_text("Новое значение"),
        );
        ui.horizontal_wrapped(|ui| {
            let busy = app.secret_job.is_some();
            if ui
                .add_enabled(
                    !busy && !app.secret.is_empty(),
                    egui::Button::new("Сохранить секрет"),
                )
                .clicked()
            {
                let value = Zeroizing::new(app.secret.as_str().to_owned());
                app.secret_job = Some(desktop::store_secret_async(
                    entry.token.clone(),
                    value,
                    ctx.clone(),
                ));
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Скопировать сохранённый секрет"))
                .clicked()
            {
                app.secret_job = Some(desktop::read_secret_async(
                    entry.token.clone(),
                    None,
                    ctx.clone(),
                ));
            }
        });

        ui.separator();
        ui.label("Workflow с этим именем credential");
        if app.linked_workflows.is_empty() {
            ui.label(RichText::new("Совпадений не найдено").small().weak());
        } else {
            let mut jump = None;
            for (wf_id, wf_section, wf_title) in &app.linked_workflows {
                if ui.link(wf_title).clicked() {
                    jump = Some((*wf_id, *wf_section));
                }
            }
            if let Some((wf_id, wf_section)) = jump {
                app.scope = Scope::Section(wf_section);
                app.kind_filter = Some(EntryKind::Workflow);
                app.query.clear();
                app.selecting = false;
                app.marked.clear();
                app.select_entry(wf_id, true);
                return;
            }
        }
    }

    // Structured Workflow credentials with links to matching Credential cards.
    if entry.kind == EntryKind::Workflow && !detail.workflow_creds.is_empty() {
        ui.separator();
        egui::CollapsingHeader::new(format!("Credentials ({})", detail.workflow_creds.len()))
            .default_open(true)
            .show(ui, |ui| {
                let mut jump = None;
                for c in &detail.workflow_creds {
                    let matching = app
                        .entries
                        .iter()
                        .find(|e| e.kind == EntryKind::Credential && e.title == c.name);
                    ui.horizontal(|ui| {
                        if let Some(card) = matching {
                            if ui.link(&c.name).clicked() {
                                jump = Some((card.id, card.section));
                            }
                        } else {
                            ui.strong(&c.name);
                        }
                        ui.label(
                            RichText::new(format!("· {} ({})", c.cred_type, c.cred_id))
                                .small()
                                .weak(),
                        );
                    });
                }
                if let Some((cid, csec)) = jump {
                    app.scope = Scope::Section(csec);
                    app.kind_filter = Some(EntryKind::Credential);
                    app.query.clear();
                    app.select_entry(cid, true);
                }
            });
    }

    // Joplin metadata, tags, todo badge, and attachments.
    if let Some(jmeta) = &detail.joplin {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if jmeta.is_todo {
                let status = if jmeta.todo_completed {
                    "☑ Выполнено"
                } else {
                    "☐ Задача"
                };
                ui.strong(status);
            }
            for tag in &jmeta.tags {
                ui.label(
                    RichText::new(format!("#{tag}"))
                        .small()
                        .color(appearance::secondary_text(ui)),
                );
            }
        });
        if jmeta.is_encrypted {
            ui.label(
                RichText::new(
                    "Заметка зашифрована. Разблокируйте её в Joplin и экспортируйте повторно.",
                )
                .weak(),
            );
        }
        if !jmeta.attachments.is_empty() {
            egui::CollapsingHeader::new(format!("Вложения ({})", jmeta.attachments.len()))
                .default_open(false)
                .show(ui, |ui| {
                    for att in &jmeta.attachments {
                        ui.horizontal(|ui| {
                            ui.label(&att.filename);
                            if let Some(rel) = &att.asset {
                                if ui.small_button("Открыть").clicked() {
                                    let root = &app.library.as_ref().unwrap().root;
                                    match asset_path(root, rel) {
                                        Ok(p) => desktop::open_path(p),
                                        Err(e) => app.status = format!("{e:#}"),
                                    }
                                }
                                if ui.small_button("Папка").clicked() {
                                    let root = &app.library.as_ref().unwrap().root;
                                    let res = asset_path(root, rel)
                                        .and_then(|p| desktop::open_in_file_manager(&p));
                                    app.report(res);
                                }
                            } else {
                                ui.label(
                                    RichText::new("файл отсутствует в экспорте").small().weak(),
                                );
                            }
                        });
                    }
                });
        }
        if !jmeta.props.is_empty() {
            egui::CollapsingHeader::new("Поля заметки")
                .default_open(false)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(160.)
                        .id_salt("joplin-props")
                        .show(ui, |ui| {
                            for (k, v) in &jmeta.props {
                                ui.add(
                                    egui::Label::new(format!("{k}: {v}"))
                                        .selectable(true)
                                        .wrap(),
                                );
                            }
                        });
                });
        }
    }

    ui.separator();

    // Table viewer (background-loaded CSV / n8n snapshot).
    if entry.kind == EntryKind::Table {
        if let Some(path) = &entry.asset {
            if app.table.as_ref().is_none_or(|t| t.asset() != path) {
                let root = app.library.as_ref().unwrap().root.clone();
                app.table = Some(TableState::start(root, path.clone(), ctx.clone()));
            }
            ui.push_id(id, |ui| match app.table.as_mut().unwrap() {
                TableState::Loading { .. } => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Загрузка таблицы…");
                    });
                }
                TableState::Ready { result, .. } => match result {
                    Ok(table) => {
                        if let Some(cell) = table.show(ui) {
                            ctx.copy_text(cell);
                            app.status = "Значение ячейки скопировано".into();
                        }
                    }
                    Err(err) => {
                        ui.label(format!("Не удалось прочитать таблицу: {err:#}"));
                    }
                },
            });
            return;
        }
    }

    // Body area: native Markdown rendering or selectable plain text.
    let mut joplin_nav_target: Option<String> = None;
    egui::ScrollArea::vertical()
        .id_salt("body")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if entry.kind.supports_markdown() && !app.raw_text_view {
                let is_joplin = entry.kind == EntryKind::Joplin;
                let rendered = if is_joplin {
                    joplin::rewrite_links_for_markdown(&detail.body)
                } else {
                    detail.body.clone()
                };
                CommonMarkViewer::new().show(ui, &mut app.markdown_cache, &rendered);

                // Intercept `joplin://<32hex>` links so they navigate inside WorkStash instead of OS browser.
                if is_joplin {
                    ctx.output_mut(|out| {
                        out.commands.retain(|cmd| {
                            if let OutputCommand::OpenUrl(open_url) = cmd {
                                if let Some(target) = open_url.url.strip_prefix("joplin://") {
                                    joplin_nav_target = Some(target.to_owned());
                                    return false;
                                }
                            }
                            true
                        });
                    });
                }
            } else {
                ui.add(egui::Label::new(&detail.body).selectable(true).wrap());
            }
        });

    if let Some(raw_target) = joplin_nav_target {
        let item_id = raw_target.split('#').next().unwrap_or(&raw_target);
        if let (Some(jmeta), Some(lib)) = (&detail.joplin, app.library.as_ref()) {
            match lib.joplin_target_entry(&jmeta.batch, item_id) {
                Ok(Some(target_entry_id)) => {
                    app.scope = Scope::All;
                    app.kind_filter = None;
                    app.select_entry(target_entry_id, true);
                }
                Ok(None) => match lib.joplin_attachment(&jmeta.batch, item_id) {
                    Ok(Some((path, _))) => desktop::open_path(path),
                    Ok(None) => {
                        app.status = "Цель ссылки отсутствует в этом экспорте.".into();
                    }
                    Err(err) => app.status = format!("{err:#}"),
                },
                Err(err) => app.status = format!("{err:#}"),
            }
        }
    }
}
