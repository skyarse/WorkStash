use crate::{
    app::App,
    appearance,
    catalog::Scope,
    i18n::{tr, tr_fmt},
    library,
    model::EntryKind,
};
use eframe::egui::{self, RichText};
use std::time::Instant;

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    let Some(d) = app.draft.as_mut() else {
        return;
    };

    let heading_key = match (d.id.is_some(), d.kind) {
        (false, EntryKind::Credential) => "editor.new_credential",
        (true, EntryKind::Credential) => "editor.edit_credential",
        (false, _) => "editor.new_text",
        (true, _) => "editor.edit_text",
    };
    ui.heading(
        if matches!(d.kind, EntryKind::Bookmark | EntryKind::Snippet) {
            d.kind.label(lang)
        } else {
            tr(lang, heading_key)
        },
    );

    let mut save_copy = false;
    if d.conflict {
        ui.label(tr(lang, "error.edit_conflict"));
        save_copy = ui.button(tr(lang, "editor.save_copy")).clicked();
    }
    let mut discard_clicked = false;
    if d.restored {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(lang, "editor.restored_banner"))
                    .small()
                    .color(appearance::secondary_text(ui)),
            );
            if ui.small_button(tr(lang, "editor.discard_draft")).clicked() {
                discard_clicked = true;
            }
        });
    }

    let mut changed = false;
    ui.label(tr(lang, "editor.title"));
    changed |= ui
        .add(egui::TextEdit::singleline(&mut d.title).desired_width(f32::INFINITY))
        .changed();

    ui.horizontal_wrapped(|ui| {
        if matches!(d.kind, EntryKind::Note | EntryKind::Prompt)
            && (d.kind == EntryKind::Prompt || app.desk.enabled("kind.prompt"))
        {
            let mut prompt = d.kind == EntryKind::Prompt;
            if ui
                .checkbox(&mut prompt, tr(lang, "editor.prompt_checkbox"))
                .changed()
            {
                d.kind = if prompt {
                    EntryKind::Prompt
                } else {
                    EntryKind::Note
                };
                changed = true;
            }
        }
        let current_section = app
            .sections
            .iter()
            .find(|(id, _)| *id == d.section)
            .map(|(id, name)| super::section_label(lang, *id, name))
            .unwrap_or(tr(lang, "nav.inbox"));
        egui::ComboBox::from_id_salt("editor-section")
            .selected_text(tr_fmt(
                lang,
                "editor.section_prefix",
                &[("name", current_section)],
            ))
            .show_ui(ui, |ui| {
                for (id, name) in &app.sections {
                    changed |= ui
                        .selectable_value(
                            &mut d.section,
                            *id,
                            super::section_label(lang, *id, name),
                        )
                        .changed();
                }
            });
    });

    ui.label(tr(lang, "editor.tags"));
    changed |= ui
        .add(
            egui::TextEdit::singleline(&mut d.tags)
                .desired_width(f32::INFINITY)
                .hint_text(tr(lang, "editor.tags_hint")),
        )
        .changed();

    if matches!(d.kind, EntryKind::Bookmark | EntryKind::Credential) {
        if d.kind == EntryKind::Credential {
            ui.weak(tr(lang, "editor.public_fields"));
        }
        changed |= ui
            .add(
                egui::TextEdit::singleline(&mut d.fields.url)
                    .hint_text(tr(lang, "editor.url"))
                    .desired_width(f32::INFINITY),
            )
            .changed();
    }
    if d.kind == EntryKind::Credential {
        if app.desk.enabled("desk.hosts") {
            changed |= crate::equipment::edit(ui, &mut d.fields, lang);
        }
        changed |= ui
            .add(
                egui::TextEdit::singleline(&mut d.fields.login)
                    .hint_text(tr(lang, "access.login"))
                    .desired_width(f32::INFINITY),
            )
            .changed();
        changed |= ui
            .add(
                egui::TextEdit::singleline(&mut d.fields.expires)
                    .hint_text(tr(lang, "access.expires"))
                    .desired_width(f32::INFINITY),
            )
            .changed();
    }
    if d.kind == EntryKind::Snippet {
        egui::ComboBox::from_id_salt("language")
            .selected_text(if d.fields.language.is_empty() {
                tr(lang, "snippet.plain")
            } else {
                &d.fields.language
            })
            .show_ui(ui, |ui| {
                for language in [
                    "", "rs", "py", "js", "json", "sh", "sql", "html", "css", "yaml", "go", "java",
                    "cpp", "c", "php", "rb", "xml", "md",
                ] {
                    changed |= ui
                        .selectable_value(
                            &mut d.fields.language,
                            language.into(),
                            if language.is_empty() {
                                tr(lang, "snippet.plain")
                            } else {
                                language
                            },
                        )
                        .changed();
                }
            });
    }
    if crate::workspace::versioned(d.kind) {
        let meta = app
            .selected_detail
            .as_ref()
            .filter(|e| Some(e.summary.id) == d.id)
            .and_then(|e| e.joplin.as_ref());
        changed |= app
            .editor
            .edit(
                ui,
                d,
                lang,
                app.library.as_ref().unwrap(),
                &mut app.images,
                meta,
            )
            .unwrap_or_else(|err| {
                app.status = format!("{err:#}");
                false
            });
    } else {
        ui.label(if d.kind == EntryKind::Snippet {
            tr(lang, "snippet.code")
        } else if d.kind == EntryKind::Bookmark {
            tr(lang, "editor.description")
        } else if d.kind == EntryKind::Credential {
            tr(lang, "editor.body_credential")
        } else {
            tr(lang, "editor.body_markdown")
        });

        let editor_height = (ui.available_height() - 54.).max(62.);
        egui::ScrollArea::vertical()
            .id_salt("editor-body")
            .max_height(editor_height)
            .show(ui, |ui| {
                changed |= ui
                    .add_sized(
                        [ui.available_width(), editor_height],
                        egui::TextEdit::multiline(&mut d.body)
                            .desired_width(f32::INFINITY)
                            .code_editor(),
                    )
                    .changed();
            });
    }
    if changed {
        d.dirty_since = Some(Instant::now());
    }

    ui.add_space(6.);
    let mut save_clicked = ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::S))
        && !d.title.trim().is_empty();
    let mut cancel_clicked = false;
    ui.horizontal_wrapped(|ui| {
        save_clicked |= ui
            .add_enabled(
                !d.title.trim().is_empty(),
                appearance::primary_button(ui, tr(lang, "editor.save")),
            )
            .clicked();
        if ui.button(tr(lang, "editor.cancel")).clicked() {
            cancel_clicked = true;
        }
        if !d.restored
            && (d.dirty_since.is_some()
                || !d.title.is_empty()
                || !d.body.is_empty()
                || !d.fields.url.is_empty()
                || !d.fields.login.is_empty()
                || !d.fields.host.is_empty()
                || !d.fields.expires.is_empty()
                || !d.fields.language.is_empty()
                || !d.tags.is_empty())
            && ui.button(tr(lang, "editor.discard_draft")).clicked()
        {
            discard_clicked = true;
        }
    });

    if discard_clicked {
        if let Some(d) = app.draft.take() {
            let slot = library::draft_slot(d.id, d.kind);
            if let Some(lib) = app.library.as_ref() {
                match lib.discard_draft(&slot) {
                    Ok(()) => app.status = tr(lang, "status.discarded").into(),
                    Err(err) => {
                        app.status =
                            tr_fmt(lang, "error.discard", &[("error", &format!("{err:#}"))]);
                        app.draft = Some(d);
                    }
                }
            } else {
                app.status = tr(lang, "status.discarded").into();
            }
        }
        return;
    }

    if cancel_clicked {
        if app.flush_draft_now() {
            app.draft = None;
        }
        return;
    }

    if save_clicked || save_copy {
        let Some(mut d) = app.draft.take() else {
            return;
        };
        let lib = app.library.as_mut().unwrap();
        let result = if save_copy {
            lib.save_conflict_copy(&d)
        } else {
            lib.save_entry(&d)
        };
        match result {
            Ok(id) => {
                let visible_in_scope = match app.scope {
                    Scope::All | Scope::Recent => true,
                    Scope::Trash => false,
                    Scope::Section(s) => s == d.section,
                    Scope::Favorites => d
                        .id
                        .is_some_and(|eid| app.entries.iter().any(|e| e.id == eid && e.favorite)),
                };
                if !visible_in_scope {
                    app.scope = Scope::Section(d.section);
                }
                if app.kind_filter.is_some_and(|k| k != d.kind) {
                    app.kind_filter = None;
                }
                if !app.query.trim().is_empty() {
                    app.query.clear();
                }
                let r = app.reload();
                app.select_entry(id, false);
                if r.is_ok() {
                    app.status = tr(lang, "status.entry_saved").into();
                }
                app.report(r);
            }
            Err(e) => {
                if let Some(id) = d.id {
                    if let Ok(detail) = lib.entry_detail(id) {
                        d.conflict = detail.map(|e| e.origin) != d.origin;
                    }
                }
                app.status = format!("{e:#}");
                app.draft = Some(d);
            }
        }
    }
}
