use crate::{
    app::App,
    appearance,
    catalog::Scope,
    desktop::Picker,
    i18n::{tr, tr_fmt, LangPreference},
    model::EntryKind,
    panel::Panel,
    prompt,
    ui::server,
};
use anyhow::{Context, Result};
use eframe::egui::{self, RichText};

pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(open) = app.panel else {
        return;
    };
    let lang = app.lang();
    let bounds = open.draw(ctx, |ui| match open.kind {
        Panel::Add => {
            ui.label(RichText::new(tr(lang, "popup.create")).small());
            for kind in [
                EntryKind::Note,
                EntryKind::Prompt,
                EntryKind::Credential,
                EntryKind::Bookmark,
                EntryKind::Snippet,
            ] {
                if app.desk.enabled(crate::desk::kind_key(kind))
                    && ui.button(kind.label(lang)).clicked()
                {
                    app.new_draft(kind);
                }
            }
            ui.separator();
            additional_entries(app, ui);
            ui.label(RichText::new(tr(lang, "popup.import")).small());
            for (key, picker) in [
                ("popup.import_file", Picker::File),
                ("popup.import_folder", Picker::Folder),
                ("popup.import_joplin", Picker::Joplin),
                ("import.folder", Picker::NotebookFolder),
            ] {
                if ui
                    .add_enabled(
                        app.import_job.is_none() && app.picker_job.is_none(),
                        egui::Button::new(tr(lang, key)),
                    )
                    .clicked()
                {
                    app.panel = None;
                    app.start_picker(picker, ctx);
                }
            }
            if app.desk.enabled("kind.workflow")
                && ui.button(tr(lang, "popup.import_n8n")).clicked()
            {
                app.server.get_or_insert_with(Default::default);
                if let Some(panel) = app.panel.as_mut() {
                    panel.kind = Panel::Server;
                }
            }
        }
        Panel::Settings => {
            if app.library.is_some() {
                super::organize::template(app, ui);
                ui.separator();
            }
            crate::collections::panel(app, ui);
            crate::vault::settings(app, ui);
            crate::desk::settings(app, ui);
            crate::schedule::settings(app, ui);
            if let Some(a) = &mut app.appearance {
                let r = a.settings(ui, lang);
                app.report(r);
            }
            ui.separator();
            ui.label(tr(lang, "popup.language"));
            let mut chosen_lang = app.lang_pref;
            ui.radio_value(
                &mut chosen_lang,
                LangPreference::System,
                tr(lang, "popup.lang_system"),
            );
            ui.radio_value(&mut chosen_lang, LangPreference::Ru, "Русский");
            ui.radio_value(&mut chosen_lang, LangPreference::En, "English");
            if chosen_lang != app.lang_pref {
                app.lang_pref = chosen_lang;
                crate::i18n::set_message_language(app.lang());
                let r = chosen_lang.save_default();
                app.report(r);
            }
            if app.desk.enabled("desk.kde") {
                crate::kde::settings(app, ui);
                if let Some(launcher) = &app.launcher {
                    launcher.borrow_mut().settings(ui);
                }
            }
            if app.library.is_some() {
                ui.separator();
                ui.label(tr(lang, "popup.backup_heading"));
                if ui
                    .add_enabled(
                        app.picker_job.is_none() && app.export_job.is_none(),
                        egui::Button::new(tr(lang, "popup.backup_btn")),
                    )
                    .clicked()
                {
                    app.panel = None;
                    app.start_picker(Picker::BackupLibrary, ctx);
                }
                if ui
                    .add_enabled(
                        app.picker_job.is_none() && app.export_job.is_none(),
                        egui::Button::new(tr(lang, "bk.manual")),
                    )
                    .clicked()
                {
                    app.panel = None;
                    app.start_picker(Picker::VerifyBackup, ctx);
                }
                ui.label(RichText::new(tr(lang, "popup.backup_note")).small().weak());
            }
        }
        Panel::Server => server::show(app, ui),
        Panel::Section | Panel::RenameSection => {
            let rename = open.kind == Panel::RenameSection;
            let label = if rename {
                tr(lang, "popup.rename")
            } else {
                tr(lang, "popup.create_section")
            };
            ui.label(tr(lang, "popup.section_name"));
            let input = ui.add(
                egui::TextEdit::singleline(&mut app.section_name).desired_width(f32::INFINITY),
            );
            super::organize::style_settings(app, ui);
            let button = ui.add_enabled(
                !app.section_name.trim().is_empty(),
                appearance::primary_button(ui, label),
            );
            if button.clicked()
                || (input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                let result = (|| -> Result<()> {
                    let target = if rename {
                        Some(
                            app.scope
                                .section()
                                .context(tr(lang, "error.section_missing"))?,
                        )
                    } else {
                        None
                    };
                    let id = app.library.as_mut().unwrap().configure_section(
                        target,
                        &app.section_name,
                        &app.workspace.edit,
                    )?;
                    app.reload()?;
                    app.workspace.expand(id);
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
            ui.strong(tr(lang, "popup.delete_section_title"));
            let busy = app.import_job.is_some() || app.has_credential_secret_job();
            if busy {
                ui.label(
                    RichText::new(tr(
                        lang,
                        if app.import_job.is_some() {
                            "popup.delete_section_busy"
                        } else {
                            "status.secret_busy"
                        },
                    ))
                    .small()
                    .weak(),
                );
            } else {
                ui.label(
                    RichText::new(tr(lang, "popup.delete_section_hint"))
                        .small()
                        .weak(),
                );
            }
            let mut action = None;
            if ui
                .add_enabled(
                    !busy,
                    egui::Button::new(tr(lang, "popup.delete_section_move")),
                )
                .clicked()
            {
                action = Some(false);
            }
            if ui
                .add_enabled(
                    !busy,
                    appearance::danger_button(ui, tr(lang, "popup.delete_section_all")),
                )
                .clicked()
            {
                action = Some(true);
            }
            if ui.button(tr(lang, "editor.cancel")).clicked() {
                app.panel = None;
            }
            if let Some(delete_entries) = action {
                if !app.flush_draft_now() {
                    return;
                }
                let deleted_id = app.scope.section();
                let result = (|| -> Result<()> {
                    let id = deleted_id.context(tr(lang, "error.section_missing"))?;
                    app.library
                        .as_mut()
                        .unwrap()
                        .delete_section(id, delete_entries)
                })();
                match result {
                    Ok(()) => {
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
                        app.status = tr(lang, "status.section_deleted").into();
                        let r = app.reload();
                        app.report(r);
                    }
                    Err(err) => app.status = format!("{err:#}"),
                }
            }
        }
        Panel::Move => {
            ui.strong(tr(lang, "popup.move_to_section"));
            let mut target = None;
            for (id, name) in &app.sections {
                if ui.button(super::section_label(lang, *id, name)).clicked() {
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
                    app.status = tr_fmt(
                        lang,
                        "status.moved",
                        &[("count", &app.moving.len().to_string())],
                    );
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
                tr(lang, "popup.delete_one_title").to_owned()
            } else {
                tr_fmt(
                    lang,
                    "popup.delete_many_title",
                    &[("count", &count.to_string())],
                )
            });
            ui.label(
                RichText::new(tr(
                    lang,
                    if app.scope == Scope::Trash {
                        "popup.delete_warning"
                    } else {
                        "trash.confirm"
                    },
                ))
                .small()
                .weak(),
            );
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !app.has_credential_secret_job(),
                        appearance::danger_button(
                            ui,
                            tr(
                                lang,
                                if app.scope == Scope::Trash {
                                    "popup.delete"
                                } else {
                                    "trash.move"
                                },
                            ),
                        ),
                    )
                    .clicked()
                {
                    let ids = app.deleting.clone();
                    app.delete_selected_entries(ids, ctx);
                }
                if ui.button(tr(lang, "editor.cancel")).clicked() {
                    app.deleting.clear();
                    app.panel = None;
                }
            });
        }
        Panel::PromptFill => {
            if let Some(pf) = app.prompt_fill.as_mut() {
                ui.heading(&pf.title);
                ui.label(
                    RichText::new(tr(lang, "popup.prompt_fill_hint"))
                        .small()
                        .weak(),
                );
                ui.add_space(4.);
                for var in &pf.vars {
                    let (name, values) = var.split_once('=').unwrap_or((var, ""));
                    ui.label(RichText::new(name).strong().small());
                    let val = pf.values.entry(var.clone()).or_default();
                    if values.contains('|') {
                        egui::ComboBox::from_id_salt(("choices", var))
                            .selected_text(&*val)
                            .show_ui(ui, |ui| {
                                for v in values.split('|').map(str::trim) {
                                    ui.selectable_value(val, v.to_owned(), v);
                                }
                            });
                    }
                    ui.add(
                        egui::TextEdit::singleline(val)
                            .desired_width(f32::INFINITY)
                            .hint_text(format!("{{{{{var}}}}}")),
                    );
                }
                let rendered = prompt::render_template(&pf.template, &pf.values);
                ui.separator();
                ui.label(RichText::new(tr(lang, "popup.preview")).small().weak());
                egui::ScrollArea::vertical()
                    .id_salt("prompt-fill-preview")
                    .max_height(160.)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(&rendered).selectable(true).wrap());
                    });
                ui.add_space(6.);
                let mut copied = false;
                let mut close = false;
                ui.horizontal(|ui| {
                    if ui
                        .add(appearance::primary_button(
                            ui,
                            tr(lang, "popup.copy_result"),
                        ))
                        .clicked()
                    {
                        ctx.copy_text(rendered.clone());
                        copied = true;
                        close = true;
                    }
                    if ui.button(tr(lang, "popup.close")).clicked() {
                        close = true;
                    }
                });
                if copied {
                    app.status = tr(lang, "status.prompt_copied").into();
                }
                if close {
                    app.prompt_fill = None;
                    app.panel = None;
                }
            }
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

fn additional_entries(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    if app.desk.enabled("desk.hosts") && ui.button(tr(lang, "desk.hosts")).clicked() {
        app.new_draft(EntryKind::Credential);
        if let Some(d) = app
            .draft
            .as_mut()
            .filter(|d| d.kind == EntryKind::Credential && !d.restored && d.id.is_none())
        {
            d.fields.port = "22".into();
        }
    }
    if app.desk.enabled("kind.prompt")
        && app.skill.is_none()
        && ui.button("SKILL.md · GitHub").clicked()
    {
        app.skill = Some(Default::default());
        app.panel = None;
    }
}
