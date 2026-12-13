use crate::{app::App, appearance, catalog::Scope, library, model::EntryKind};
use eframe::egui::{self, RichText};
use std::time::Instant;

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let Some(d) = app.draft.as_mut() else {
        return;
    };

    let heading = match (d.id.is_some(), d.kind) {
        (false, EntryKind::Credential) => "Новая карточка доступа",
        (true, EntryKind::Credential) => "Редактирование доступа",
        (false, _) => "Новая текстовая запись",
        (true, _) => "Редактирование записи",
    };
    ui.heading(heading);

    let mut discard_clicked = false;
    if d.restored {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Восстановлен несохранённый черновик")
                    .small()
                    .color(appearance::secondary_text(ui)),
            );
            if ui.small_button("Сбросить черновик").clicked() {
                discard_clicked = true;
            }
        });
    }

    let mut changed = false;
    ui.label("Название");
    changed |= ui
        .add(egui::TextEdit::singleline(&mut d.title).desired_width(f32::INFINITY))
        .changed();

    ui.horizontal_wrapped(|ui| {
        if matches!(d.kind, EntryKind::Note | EntryKind::Prompt) {
            let mut prompt = d.kind == EntryKind::Prompt;
            if ui.checkbox(&mut prompt, "Промпт").changed() {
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
            .map(|(_, name)| name.as_str())
            .unwrap_or("Входящие");
        egui::ComboBox::from_id_salt("editor-section")
            .selected_text(format!("Раздел: {current_section}"))
            .show_ui(ui, |ui| {
                for (id, name) in &app.sections {
                    changed |= ui.selectable_value(&mut d.section, *id, name).changed();
                }
            });
    });

    ui.label("Теги");
    changed |= ui
        .add(
            egui::TextEdit::singleline(&mut d.tags)
                .desired_width(f32::INFINITY)
                .hint_text("через запятую или пробел, например: ai, linux"),
        )
        .changed();

    ui.label(if d.kind == EntryKind::Credential {
        "Описание доступа (секрет хранится отдельно в системном хранилище)"
    } else {
        "Текст (поддерживается Markdown)"
    });

    let editor_height = (ui.available_height() - 48.).max(160.);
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

    if changed {
        d.dirty_since = Some(Instant::now());
    }

    ui.add_space(6.);
    let mut save_clicked = false;
    let mut cancel_clicked = false;
    ui.horizontal(|ui| {
        save_clicked = ui
            .add_enabled(
                !d.title.trim().is_empty(),
                appearance::primary_button(ui, "Сохранить"),
            )
            .clicked();
        if ui.button("Отмена").clicked() {
            cancel_clicked = true;
        }
        if !d.restored
            && (d.dirty_since.is_some() || !d.title.is_empty() || !d.body.is_empty())
            && ui.button("Сбросить черновик").clicked()
        {
            discard_clicked = true;
        }
    });

    if discard_clicked {
        if let Some(d) = app.draft.take() {
            let slot = library::draft_slot(d.id, d.kind);
            if let Some(lib) = app.library.as_ref() {
                match lib.discard_draft(&slot) {
                    Ok(()) => app.status = "Черновик сброшен".into(),
                    Err(err) => {
                        app.status = format!("Не удалось сбросить черновик: {err:#}");
                        app.draft = Some(d);
                    }
                }
            } else {
                app.status = "Черновик сброшен".into();
            }
        }
        return;
    }

    if cancel_clicked {
        app.flush_draft_now();
        app.draft = None;
        return;
    }

    if save_clicked {
        let Some(d) = app.draft.take() else {
            return;
        };
        let parsed_tags = library::parse_tags_input(&d.tags);
        let result = app.library.as_mut().unwrap().save_text(
            d.id,
            d.section,
            d.kind,
            &d.title,
            &d.body,
            &parsed_tags,
        );
        match result {
            Ok(id) => {
                let visible_in_scope = match app.scope {
                    Scope::All => true,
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
                app.selected = Some(id);
                let r = app.reload();
                if r.is_ok() {
                    app.status = "Запись сохранена".into();
                }
                app.report(r);
            }
            Err(e) => {
                app.status = format!("{e:#}");
                app.draft = Some(d);
            }
        }
    }
}
