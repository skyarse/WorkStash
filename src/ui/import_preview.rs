use crate::{
    app::App,
    i18n::{tr, tr_fmt},
};
use eframe::egui;
pub fn show(app: &mut App, root: &mut egui::Ui) {
    let ctx = &root.ctx().clone();
    let lang = app.lang();
    let state = app.preview.as_mut().unwrap();
    let p = &mut state.preview;
    let mut cancel = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let mut confirm = false;
    egui::CentralPanel::default().show(root, |ui| {
        ui.add_space(12.);
        ui.heading(tr(lang, "import.title"));
        ui.horizontal_wrapped(|ui| {
            for (key, value) in [("import.all", true), ("import.none", false)] {
                if ui.button(tr(lang, key)).clicked() {
                    for b in &mut p.books {
                        b.selected = value;
                    }
                }
            }
        });
        ui.separator();
        let height = (ui.available_height() - 197.).max(95.);
        egui::ScrollArea::vertical()
            .max_height(height)
            .id_salt("notebook-choice")
            .show(ui, |ui| {
                for (index, b) in p.books.iter_mut().enumerate() {
                    ui.push_id(index, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(
                                &mut b.selected,
                                format!("{}  ({})", b.label, b.notes.len()),
                            );
                            if ui
                                .selectable_label(
                                    state.detail == Some(index),
                                    tr(lang, "import.more"),
                                )
                                .clicked()
                            {
                                state.detail = if state.detail == Some(index) {
                                    None
                                } else {
                                    Some(index)
                                };
                            }
                        });
                        if state.detail == Some(index) {
                            ui.indent("notes", |ui| {
                                let row = ui.text_style_height(&egui::TextStyle::Body) * 2.
                                    + ui.spacing().item_spacing.y;
                                egui::ScrollArea::vertical()
                                    .id_salt("notebook-notes")
                                    .max_height(192.)
                                    .show_rows(ui, row, b.notes.len(), |ui, rows| {
                                        for note in &b.notes[rows] {
                                            let title = if note.duplicate {
                                                format!(
                                                    "{} · {}",
                                                    tr(lang, "import.existing"),
                                                    note.title
                                                )
                                            } else {
                                                note.title.clone()
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(title).strong(),
                                                )
                                                .truncate(),
                                            );
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&note.excerpt).weak(),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(&note.excerpt);
                                        }
                                    });
                            });
                        }
                    });
                }
            });
        ui.separator();
        let (n, d) = p
            .books
            .iter()
            .filter(|b| b.selected)
            .fold((0, 0), |(n, d), b| (n + b.notes.len(), d + b.duplicates));
        ui.label(tr_fmt(
            lang,
            "import.count",
            &[
                ("n", &n.to_string()),
                ("d", &d.to_string()),
                ("a", &p.resources.to_string()),
                ("m", &p.missing.to_string()),
            ],
        ));
        if d > 0 {
            ui.checkbox(&mut p.update, tr(lang, "import.update"));
            ui.weak(tr(lang, "import.safe"));
        }
        ui.horizontal(|ui| {
            confirm = ui
                .add_enabled(
                    n > 0 && (n > d || p.update),
                    egui::Button::new(tr(lang, "import.go")),
                )
                .clicked();
            cancel |= ui.button(tr(lang, "editor.cancel")).clicked();
        });
    });
    if cancel {
        app.preview = None;
    } else if confirm && app.flush_draft_now() {
        let state = app.preview.take().unwrap();
        let _ = state.reply.send(state.preview);
    }
}
