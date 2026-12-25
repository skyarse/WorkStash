use crate::{app::App, appearance, catalog::Scope, i18n::tr};
use eframe::egui::{self, RichText};

const MAX_RESULTS: usize = 50;

#[derive(Default)]
pub struct PaletteState {
    pub query: String,
    pub last_query: Option<String>,
    pub results: Vec<usize>,
    pub selected: usize,
    pub restore_id: Option<i64>,
    pub just_opened: bool,
}

impl PaletteState {
    pub fn open() -> Self {
        Self {
            just_opened: true,
            ..Self::default()
        }
    }
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    let ctx = ui.ctx().clone();
    let p = app.palette.as_mut().unwrap();
    let (move_down, move_up, enter_pressed, shift_held, escape) = ctx.input_mut(|i| {
        let shift = i.consume_key(egui::Modifiers::SHIFT, egui::Key::Enter);
        (
            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
            shift || i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            shift,
            i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
        )
    });
    let bounds = ui.available_rect_before_wrap();
    let outside = ctx.input(|i| {
        i.pointer.any_pressed()
            && i.pointer
                .interact_pos()
                .is_some_and(|p| !bounds.contains(p))
    });
    let mut should_close = escape || outside;
    ui.horizontal(|ui| {
        let edit =
            super::catalog::search_input(ui, &mut p.query, "quick-find", tr(lang, "palette.hint"));
        if p.just_opened || enter_pressed || move_up || move_down {
            edit.request_focus();
            p.just_opened = false;
        }
        should_close |= ui
            .add_sized([29., 30.], egui::Button::new("×"))
            .on_hover_text(tr(lang, "popup.close"))
            .clicked();
    });
    if should_close {
        app.palette = None;
        return;
    }
    ui.label(RichText::new(tr(lang, "palette.footer")).small().weak());
    ui.separator();
    // The catalog can change while the palette is open, including during background imports.
    let need_refresh = app
        .palette
        .as_ref()
        .is_some_and(|p| p.last_query.as_deref() != Some(p.query.trim()));
    if need_refresh {
        let query = app.palette.as_ref().unwrap().query.trim().to_owned();
        let hits = if query.is_empty() {
            None
        } else {
            app.library.as_ref().map(|lib| {
                crate::smart::search(lib, &app.entries, &app.sections, &query).unwrap_or_else(
                    |err| {
                        app.status = crate::i18n::tr_fmt(
                            lang,
                            "error.search",
                            &[("error", &format!("{err:#}"))],
                        );
                        Default::default()
                    },
                )
            })
        };
        let results: Vec<usize> = app
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| hits.as_ref().is_none_or(|h| h.contains(&e.id)))
            .map(|(idx, _)| idx)
            .take(MAX_RESULTS)
            .collect();
        if let Some(p) = app.palette.as_mut() {
            p.results = results;
            p.selected = p
                .restore_id
                .take()
                .and_then(|id| p.results.iter().position(|&i| app.entries[i].id == id))
                .unwrap_or(0);
            p.last_query = Some(query);
        }
    }

    if let Some(p) = app.palette.as_mut() {
        if !p.results.is_empty() {
            if move_down {
                p.selected = (p.selected + 1) % p.results.len();
            } else if move_up {
                p.selected = if p.selected == 0 {
                    p.results.len() - 1
                } else {
                    p.selected - 1
                };
            }
        }
    }

    let mut chosen_open: Option<i64> = None;
    let mut chosen_copy: Option<i64> = None;

    if enter_pressed {
        if let Some(p) = app.palette.as_ref() {
            if let Some(&entry_idx) = p.results.get(p.selected) {
                let id = app.entries[entry_idx].id;
                if shift_held {
                    chosen_copy = Some(id);
                } else {
                    chosen_open = Some(id);
                }
            }
        }
    }

    let p = app.palette.as_ref().unwrap();
    if p.results.is_empty() {
        ui.label(RichText::new(tr(lang, "palette.empty")).weak());
    } else {
        egui::ScrollArea::vertical()
            .id_salt("palette-results")
            .max_height(ui.available_height())
            .show(ui, |ui| {
                for (row_pos, &entry_idx) in p.results.iter().enumerate() {
                    let entry = &app.entries[entry_idx];
                    let selected = row_pos == p.selected;
                    let mut meta = entry.kind.label(lang).to_owned();
                    if !entry.tags.is_empty() {
                        meta.push_str("  ");
                        for (ti, tag) in entry.tags.iter().take(3).enumerate() {
                            if ti > 0 {
                                meta.push(' ');
                            }
                            meta.push('#');
                            meta.push_str(tag);
                        }
                    }
                    let resp = ui.add_sized(
                        [ui.available_width(), 34.],
                        egui::Button::new(RichText::new(&entry.title).size(14.))
                            .shortcut_text(
                                RichText::new(meta)
                                    .small()
                                    .color(appearance::secondary_text(ui)),
                            )
                            .truncate()
                            .corner_radius(6)
                            .selected(selected),
                    );
                    if selected && (move_down || move_up) {
                        resp.scroll_to_me(Some(egui::Align::Center));
                    }
                    if resp.clicked() {
                        chosen_open = Some(entry.id);
                    }
                }
            });
    }
    if let Some(id) = chosen_open {
        app.navigate_to(id, Scope::All, None);
        should_close = true;
    } else if let Some(id) = chosen_copy {
        app.copy_entry_text(id, &ctx);
        should_close = true;
    }

    if should_close {
        app.palette = None;
    }
}
