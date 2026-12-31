use crate::{
    app::{App, SecretTask},
    desktop,
    i18n::{tr, tr_fmt},
    model,
};
use eframe::egui;
use rand::{rngs::OsRng, TryRngCore};
use zeroize::Zeroizing;

pub struct AccessState {
    pub selected: Option<String>,
    name: String,
    confirm_remove: bool,
    length: usize,
    symbols: bool,
}

impl Default for AccessState {
    fn default() -> Self {
        Self {
            selected: None,
            name: String::new(),
            confirm_remove: false,
            length: 24,
            symbols: true,
        }
    }
}

fn generate(length: usize, symbols: bool) -> anyhow::Result<Zeroizing<String>> {
    let mut alphabet = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".to_vec();
    if symbols {
        alphabet.extend_from_slice(b"!@#$%&*-_+=?");
    }
    let mut result = Zeroizing::new(String::with_capacity(length));
    let mut bytes = Zeroizing::new([0u8; 64]);
    // Reject the incomplete range so all characters have the same probability.
    let limit = 256 - 256 % alphabet.len();
    while result.len() < length {
        OsRng.try_fill_bytes(&mut *bytes)?;
        for &byte in bytes.iter() {
            let index = byte as usize;
            if index < limit {
                result.push(alphabet[index % alphabet.len()] as char);
            }
            if result.len() == length {
                break;
            }
        }
    }
    Ok(result)
}

pub fn show(app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context) {
    let lang = app.lang();
    let busy = app.has_credential_secret_job();
    let detail = app.selected_detail.as_ref().unwrap();
    let id = detail.summary.id;
    if !detail.fields.login.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.weak(tr(lang, "access.login"));
            if ui
                .button(&detail.fields.login)
                .on_hover_text(tr(lang, "catalog.copy_text"))
                .clicked()
            {
                ctx.copy_text(detail.fields.login.clone());
            }
        });
    }
    if let Ok(Some(date)) = model::expiry(&detail.fields.expires) {
        let expired = date < time::OffsetDateTime::now_utc().date();
        let label = tr_fmt(
            lang,
            if expired {
                "access.expired"
            } else {
                "access.until"
            },
            &[("date", &date.to_string())],
        );
        if expired {
            ui.colored_label(ui.visuals().warn_fg_color, label);
        } else {
            ui.label(label);
        }
    }
    ui.separator();
    ui.strong(tr(lang, "details.secret_heading"));
    let state = &mut app.access;
    let before = state.selected.clone();
    if state
        .selected
        .as_ref()
        .is_some_and(|t| !detail.secrets.iter().any(|(_, v)| v == t))
    {
        state.selected = None;
    }
    let mut add = false;
    let mut remove = false;
    ui.add_enabled_ui(!busy, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut state.selected, None, tr(lang, "access.primary"));
            for (name, token) in &detail.secrets {
                ui.selectable_value(&mut state.selected, Some(token.clone()), name);
            }
        });
        if before != state.selected {
            app.secret = Default::default();
            state.confirm_remove = false;
        }
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                add = ui
                    .add_enabled(
                        !state.name.trim().is_empty(),
                        egui::Button::new(tr(lang, "access.add")),
                    )
                    .clicked();
                ui.add(
                    egui::TextEdit::singleline(&mut state.name)
                        .hint_text(tr(lang, "access.key_name"))
                        .desired_width(f32::INFINITY),
                );
            },
        );
        super::secret_field(
            ui,
            egui::TextEdit::singleline(&mut *app.secret)
                .hint_text(tr(lang, "details.secret_hint"))
                .desired_width(f32::INFINITY),
            true,
        );
        ui.collapsing(tr(lang, "access.generator"), |ui| {
            ui.add(egui::Slider::new(&mut state.length, 12..=128).text(tr(lang, "access.length")));
            ui.checkbox(&mut state.symbols, tr(lang, "access.symbols"));
            if ui.button(tr(lang, "access.generate")).clicked() {
                match generate(state.length, state.symbols) {
                    Ok(value) => app.secret = value,
                    Err(err) => app.status = err.to_string(),
                }
            }
            ui.weak(tr(lang, "access.generated_hint"));
        });
        let token = state.selected.as_ref().unwrap_or(&detail.summary.token);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !app.secret.is_empty(),
                    egui::Button::new(tr(lang, "details.save_secret")),
                )
                .clicked()
            {
                app.secret_jobs
                    .push(SecretTask::SaveCredential(desktop::store_secret_async(
                        Some(app.library.as_ref().unwrap().source.clone()),
                        token.clone(),
                        app.secret.clone(),
                        ctx.clone(),
                    )));
            }
            if ui.button(tr(lang, "details.copy_secret")).clicked() {
                app.secret_jobs.push(SecretTask::CopyCredential(
                    token.clone(),
                    desktop::read_secret_async(
                        app.library.as_ref().unwrap().source.clone(),
                        token.clone(),
                        ctx.clone(),
                    ),
                ));
            }
            if state.selected.is_some() && ui.small_button(tr(lang, "access.remove")).clicked() {
                state.confirm_remove = true;
            }
        });
        if state.confirm_remove {
            ui.label(tr(lang, "access.confirm_remove"));
            ui.horizontal_wrapped(|ui| {
                remove = ui.button(tr(lang, "popup.delete")).clicked();
                if ui.button(tr(lang, "editor.cancel")).clicked() {
                    state.confirm_remove = false;
                }
            });
        }
    });
    if add || remove {
        let lib = app.library.as_mut().unwrap();
        let result = if add {
            lib.add_secret(id, &state.name).map(Some)
        } else if let Some(token) = state.selected.clone() {
            lib.remove_secret(id, &token).map(|slot| {
                app.queue_deletion(slot.into_iter().collect(), ctx);
                None
            })
        } else {
            return;
        };
        match result {
            Ok(selected) => {
                app.access.selected = selected;
                app.access.name.clear();
                app.access.confirm_remove = false;
                app.secret = Default::default();
                app.load_selected_detail(id);
            }
            Err(err) => app.status = format!("{err:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn generator_respects_length_and_character_set() {
        for n in [12, 24, 128] {
            let value = super::generate(n, false).unwrap();
            assert_eq!(value.len(), n);
            assert!(value.bytes().all(|c| c.is_ascii_alphanumeric()));
            assert_eq!(super::generate(n, true).unwrap().len(), n);
        }
    }
}
