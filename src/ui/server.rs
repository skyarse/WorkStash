use crate::{
    app::{App, SecretTask},
    desktop,
    i18n::{tr, tr_fmt},
    remote::Resource,
};
use eframe::egui::{self, RichText};

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    if app.server.is_none() {
        return;
    }
    let lang = app.lang();

    ui.heading(tr(lang, "server.heading"));

    if app.server_busy() {
        ui.disable();
    }
    // Saved server profiles bar.
    if !app.n8n_profiles.is_empty() {
        ui.label(RichText::new(tr(lang, "server.saved")).small().weak());
        let mut pick_profile = None;
        let mut delete_profile = None;
        for profile in &app.n8n_profiles {
            ui.horizontal(|ui| {
                if ui
                    .button(&profile.name)
                    .on_hover_text(&profile.base_url)
                    .clicked()
                {
                    pick_profile = Some(profile.clone());
                }
                if ui
                    .small_button("×")
                    .on_hover_text(tr(lang, "server.delete_profile_tip"))
                    .clicked()
                {
                    delete_profile = Some(profile.id);
                }
            });
        }
        if let Some(profile) = pick_profile {
            if let Some(p) = app.server.as_mut() {
                p.key = Default::default();
                p.active_profile_id = Some(profile.id);
                p.profile_name = profile.name;
                p.base = profile.base_url;
                p.choices.clear();
            }
            if let Some(token) = profile.credential_token {
                ui.disable();
                app.secret_jobs.push(SecretTask::LoadN8nProfile {
                    profile_id: profile.id,
                    rx: desktop::read_secret_async(
                        app.library.as_ref().unwrap().source.clone(),
                        token,
                        ctx.clone(),
                    ),
                });
            }
        }
        if let Some(pid) = delete_profile {
            if let Some(lib) = app.library.as_mut() {
                match lib.delete_n8n_profile(pid) {
                    Ok(token) => {
                        if let Some(p) = app.server.as_mut() {
                            if p.active_profile_id == Some(pid) {
                                *p = Default::default();
                            }
                        }
                        app.n8n_profiles = lib.n8n_profiles().unwrap_or_default();
                        app.queue_deletion(token.into_iter().collect(), &ctx);
                    }
                    Err(err) => app.status = format!("{err:#}"),
                }
            }
        }
        ui.separator();
    }

    let scope_section = app.scope.section().unwrap_or(1);
    let mut error_msg = None;
    let mut bulk_refresh_req: Option<(String, zeroize::Zeroizing<String>)> = None;

    let matching_server_count = app.server.as_ref().map_or(0, |p| {
        crate::remote::normalize_base_url(&p.base)
            .ok()
            .map_or(0, |norm| {
                app.entries
                    .iter()
                    .filter(|e| {
                        e.source
                            .as_deref()
                            .and_then(crate::remote::parse_source_url)
                            .is_some_and(|(b, _, _)| b == norm)
                    })
                    .count()
            })
    });
    let bulk_busy = app.bulk_refresh_job.is_some();

    if let Some(p) = app.server.as_mut() {
        let imported = &app.imported_sources;
        ui.add_enabled_ui(p.job.is_none(), |ui| {
            ui.label(tr(lang, "server.base_url"));
            if ui
                .add(
                    egui::TextEdit::singleline(&mut p.base)
                        .desired_width(f32::INFINITY)
                        .hint_text("https://n8n.example.org"),
                )
                .changed()
            {
                p.key = Default::default();
                p.active_profile_id = None;
                p.choices.clear();
            }
            ui.label(tr(lang, "server.api_key"));
            if super::secret_field(
                ui,
                egui::TextEdit::singleline(&mut *p.key).desired_width(f32::INFINITY),
                true,
            )
            .changed()
            {
                p.active_profile_id = None;
                p.choices.clear();
            }
            ui.checkbox(&mut p.save_profile, tr(lang, "server.remember"));
            if p.save_profile {
                ui.add(
                    egui::TextEdit::singleline(&mut p.profile_name)
                        .desired_width(f32::INFINITY)
                        .hint_text(tr(lang, "server.name_hint")),
                );
            }

            ui.horizontal(|ui| {
                for (k, name) in [
                    (Resource::Workflow, "Workflow"),
                    (Resource::Table, "Data Tables"),
                ] {
                    if ui.selectable_value(&mut p.kind, k, name).changed() {
                        p.choices.clear();
                    }
                }
            });

            ui.horizontal_wrapped(|ui| {
                if ui.button(tr(lang, "server.load_list")).clicked() {
                    p.choices.clear();
                    if let Err(e) = p.start(None, ctx.clone()) {
                        error_msg = Some(format!("{e:#}"));
                    }
                }
                if matching_server_count > 0
                    && ui
                        .add_enabled(
                            !bulk_busy && !p.key.trim().is_empty(),
                            egui::Button::new(tr_fmt(
                                lang,
                                "server.refresh_all_count",
                                &[("count", &matching_server_count.to_string())],
                            )),
                        )
                        .clicked()
                {
                    bulk_refresh_req = Some((
                        p.base.clone(),
                        zeroize::Zeroizing::new(p.key.as_str().to_owned()),
                    ));
                }
            });

            if !p.choices.is_empty() {
                ui.add_space(4.);
                ui.add(
                    egui::TextEdit::singleline(&mut p.filter)
                        .desired_width(f32::INFINITY)
                        .hint_text(tr(lang, "server.filter_hint")),
                );
                let needle = p.filter.trim().to_lowercase();
                let mut chosen = None;
                egui::ScrollArea::vertical()
                    .max_height(240.)
                    .show(ui, |ui| {
                        for row in &p.choices {
                            if !needle.is_empty() && !row.name.to_lowercase().contains(&needle) {
                                continue;
                            }
                            let is_saved = imported.contains(&row.source_url);
                            let label = if is_saved {
                                format!("✓  {}", row.name)
                            } else {
                                row.name.clone()
                            };
                            if ui
                                .button(label)
                                .on_hover_text(if is_saved {
                                    tr(lang, "server.already_imported_tip")
                                } else {
                                    tr(lang, "server.save_copy_tip")
                                })
                                .clicked()
                            {
                                chosen = Some((row.id.clone(), row.source_url.clone()));
                            }
                        }
                    });
                if let Some((id, source)) = chosen {
                    p.expected = app
                        .entries
                        .iter()
                        .find(|e| e.source.as_deref() == Some(&source))
                        .map(|e| e.token.clone());
                    p.destination = scope_section;
                    if let Err(e) = p.start(Some(id), ctx.clone()) {
                        error_msg = Some(format!("{e:#}"));
                    }
                }
            }
        });
        if p.job.is_some() {
            ui.spinner();
        }
    }

    if let Some((base, key)) = bulk_refresh_req {
        app.start_bulk_n8n_refresh(&base, Some(key), &ctx);
    }

    if let Some(msg) = error_msg {
        app.status = msg;
    }
}
