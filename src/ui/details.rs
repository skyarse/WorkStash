use crate::i18n::msg;
use crate::{
    app::{App, PromptFillState},
    appearance,
    catalog::Scope,
    desktop::{self, Picker},
    i18n::{tr, tr_fmt},
    joplin,
    library::asset_path,
    model::{Draft, EntryKind},
    panel::{OpenPanel, Panel},
    prompt, remote,
    table::TableState,
    ui::{editor, favorite_label},
};
use anyhow::{Context, Result};
use eframe::egui::{self, OutputCommand, RichText};

pub fn show(app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context) {
    super::organize::tabs(app, ui);
    if app.draft.is_some() {
        egui::ScrollArea::vertical()
            .id_salt("editor-scroll")
            .show(ui, |ui| editor::show(app, ui));
        return;
    }

    let lang = app.lang();
    if app.selected_detail.is_none() {
        ui.vertical_centered(|ui| {
            ui.add_space(108.);
            ui.label(
                RichText::new(tr(lang, "details.select_prompt"))
                    .size(18.)
                    .strong(),
            );
        });
        return;
    }

    let mut back_clicked = false;
    {
        let detail = app.selected_detail.as_ref().unwrap();
        let entry = &detail.summary;
        let section_name = app
            .sections
            .iter()
            .find(|(sid, _)| *sid == entry.section)
            .map(|(id, name)| super::section_label(lang, *id, name))
            .unwrap_or(tr(lang, "nav.section_fallback"));
        ui.horizontal(|ui| {
            if !app.nav_history.is_empty() && ui.small_button(tr(lang, "nav.back")).clicked() {
                back_clicked = true;
            }
            ui.label(
                RichText::new(format!("{}  /  {section_name}", entry.kind.label(lang))).weak(),
            );
        });
        ui.heading(&entry.title);
        ui.add_space(4.);
    }
    if back_clicked {
        app.navigate_back();
        return;
    }

    if show_toolbar(app, ui, ctx) {
        return;
    }
    if let Some(detail) = app
        .selected_detail
        .as_ref()
        .filter(|d| !d.fields.url.is_empty())
    {
        let fields = &detail.fields;
        if let Ok(url) = crate::model::web_url(&fields.url) {
            ui.horizontal_wrapped(|ui| {
                ui.hyperlink_to(url.as_str(), url.as_str());
            });
        }
    }
    if super::organize::links(app, ui) {
        return;
    }
    crate::equipment::show(app, ui);
    if show_credential_panel(app, ui, ctx) {
        return;
    }
    if let Some(d) = app
        .selected_detail
        .as_ref()
        .filter(|d| d.summary.kind == EntryKind::Workflow)
    {
        if let Some(asset) = d.summary.asset.as_deref() {
            if ui
                .add_enabled(
                    app.flow.is_none(),
                    egui::Button::new(tr(lang, "flow.title")),
                )
                .clicked()
            {
                match crate::flow::Flow::load(app.library.as_ref().unwrap(), asset) {
                    Ok(flow) => app.flow = Some(flow),
                    Err(e) => app.status = e.to_string(),
                }
            }
        }
    }
    if show_workflow_credentials(app, ui) {
        return;
    }
    show_tags_bar(app, ui);
    if app
        .selected_detail
        .as_ref()
        .is_some_and(|d| d.summary.kind == EntryKind::Skill)
        && app.skill.is_none()
        && ui.button(tr(lang, "skill.edit_file")).clicked()
    {
        match crate::skills::Skill::edit(
            app.library.as_ref().unwrap(),
            app.selected_detail.as_ref().unwrap().summary.id,
        ) {
            Ok(skill) => app.skill = Some(skill),
            Err(e) => app.status = e.to_string(),
        }
    }
    show_skill_meta(app, ui);
    show_revisions(app, ui);
    show_joplin_meta(app, ui);

    ui.separator();
    if app
        .selected_detail
        .as_ref()
        .is_some_and(|d| d.summary.kind.supports_markdown())
    {
        crate::notebook::tools(app, ui);
    }
    if app.selected_detail.is_some() {
        show_body(app, ui, ctx);
    }
}

/// Returns `true` when the editor was opened and the caller should stop rendering details.
fn show_toolbar(app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context) -> bool {
    let lang = app.lang();
    let mut open_editor = false;
    let mut open_item = false;
    let mut show_in_folder = false;
    let mut open_html = false;
    let mut refresh_n8n = false;
    let mut refresh_n8n_all = false;
    let mut copy_text = false;
    let mut export_skill = false;
    let mut export_entry = false;
    let mut toggle_fav = false;
    let mut prompt_fill_btn = None;
    let mut mover = None;
    let mut deleter = None;

    let (id, section, kind, has_asset, is_html, favorite, is_n8n_remote, has_prompt_vars) = {
        let detail = app.selected_detail.as_ref().unwrap();
        let entry = &detail.summary;
        (
            entry.id,
            entry.section,
            entry.kind,
            entry.asset.is_some(),
            detail.joplin.as_ref().is_some_and(|j| j.is_html),
            entry.favorite,
            entry
                .source
                .as_deref()
                .is_some_and(|s| remote::parse_source_url(s).is_some()),
            entry.kind == EntryKind::Prompt && !prompt::extract_variables(&detail.body).is_empty(),
        )
    };

    ui.horizontal_wrapped(|ui| {
        if is_html {
            open_html = ui
                .add(appearance::primary_button(
                    ui,
                    tr(lang, "details.open_html"),
                ))
                .clicked();
        } else if has_prompt_vars {
            prompt_fill_btn = Some(ui.add(appearance::primary_button(
                ui,
                tr(lang, "details.fill_copy"),
            )));
        } else if has_asset {
            let label = if matches!(kind, EntryKind::Folder | EntryKind::Skill) {
                tr(lang, "details.open_folder")
            } else {
                tr(lang, "details.open_file")
            };
            open_item = ui.add(appearance::primary_button(ui, label)).clicked();
        }
        if kind == EntryKind::Skill
            && has_asset
            && ui
                .add_enabled(
                    app.picker_job.is_none() && app.export_job.is_none(),
                    egui::Button::new(tr(lang, "details.export_skill")),
                )
                .clicked()
        {
            export_skill = true;
        }
        if kind.is_editable() && ui.button(tr(lang, "details.edit")).clicked() {
            open_editor = true;
        }
        if is_n8n_remote {
            if ui
                .add_enabled(
                    !app.server_busy(),
                    egui::Button::new(tr(lang, "details.refresh_n8n")),
                )
                .on_hover_text(tr(lang, "details.refresh_n8n_tip"))
                .clicked()
            {
                refresh_n8n = true;
            }
            if ui
                .add_enabled(
                    !app.server_busy(),
                    egui::Button::new(tr(lang, "details.refresh_all_server")),
                )
                .on_hover_text(tr(lang, "details.refresh_all_server_tip"))
                .clicked()
            {
                refresh_n8n_all = true;
            }
        }
        if kind.is_text() {
            let copy_label = if kind == EntryKind::Bookmark {
                tr(lang, "bookmark.copy")
            } else if kind == EntryKind::Prompt {
                tr(lang, "details.copy")
            } else {
                tr(lang, "catalog.copy_text")
            };
            if ui.button(copy_label).clicked() {
                copy_text = true;
            }
        }
        let can_export_entry = matches!(
            kind,
            EntryKind::Note
                | EntryKind::Prompt
                | EntryKind::Joplin
                | EntryKind::Document
                | EntryKind::Snippet
                | EntryKind::Workflow
                | EntryKind::Table
                | EntryKind::File
        ) && (kind.is_text() || has_asset);
        if can_export_entry
            && ui
                .add_enabled(
                    app.picker_job.is_none() && app.export_job.is_none(),
                    egui::Button::new(tr(lang, "details.export")),
                )
                .clicked()
        {
            export_entry = true;
        }
        if kind.supports_markdown() {
            let label = if app.raw_text_view {
                tr(lang, "details.view_formatted")
            } else {
                tr(lang, "details.view_raw")
            };
            if ui.button(label).clicked() {
                app.raw_text_view = !app.raw_text_view;
            }
        }
        toggle_fav = ui.button(favorite_label(lang, favorite)).clicked();
        mover = Some(ui.button(tr(lang, "details.move")));
        if has_asset {
            show_in_folder = ui.button(tr(lang, "details.show_in_fm")).clicked();
        }
        deleter = Some(ui.add(appearance::danger_button(
            ui,
            tr(lang, "catalog.delete_ellipsis"),
        )));
    });

    if open_editor {
        let detail = app.selected_detail.as_ref().unwrap();
        let draft = Draft {
            origin: Some(detail.origin.clone()),
            lock: None,
            conflict: false,
            fields: detail.fields.clone(),
            id: Some(id),
            section,
            kind,
            title: detail.summary.title.clone(),
            body: detail.body.clone(),
            tags: crate::library::format_tags_input(&detail.summary.tags),
            restored: false,
            dirty_since: None,
        };
        app.open_draft(draft);
        return true;
    }

    if copy_text {
        app.copy_entry_text(id, ctx);
    }

    if refresh_n8n {
        let source = app
            .selected_detail
            .as_ref()
            .and_then(|d| d.summary.source.clone());
        if let Some(source) = source {
            let started = app.start_quick_n8n_refresh(&source, section, ctx);
            if !started {
                if let Some(anchor) = &mover {
                    app.panel = Some(OpenPanel::at(Panel::Server, anchor));
                }
            }
        }
    }

    if refresh_n8n_all {
        let base = app
            .selected_detail
            .as_ref()
            .and_then(|d| d.summary.source.as_deref())
            .and_then(remote::parse_source_url)
            .map(|(b, _, _)| b);
        if let Some(base) = base {
            app.start_bulk_n8n_refresh(&base, None, ctx);
        }
    }

    if export_entry {
        let detail = app.selected_detail.as_ref().unwrap();
        let default_name =
            default_export_filename(&detail.summary.title, kind, detail.summary.asset.as_deref());
        app.start_picker(Picker::ExportEntry { id, default_name }, ctx);
    }

    if open_item || show_in_folder {
        let result = (|| -> Result<()> {
            let root = &app.library.as_ref().unwrap().root;
            let asset = app
                .selected_detail
                .as_ref()
                .and_then(|d| d.summary.asset.as_deref())
                .context(msg("error.file"))?;
            let path = asset_path(root, asset)?;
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
        let result = {
            let detail = app.selected_detail.as_ref().unwrap();
            let root = &app.library.as_ref().unwrap().root;
            detail.joplin.as_ref().map(|jmeta| {
                joplin::write_offline_html_preview(
                    root,
                    id,
                    &detail.summary.title,
                    &detail.body,
                    &jmeta.attachments,
                )
            })
        };
        if let Some(res) = result {
            match res {
                Ok(path) => desktop::open_path(path),
                Err(err) => app.status = format!("{err:#}"),
            }
        }
    }

    if let Some(button) = prompt_fill_btn {
        if button.clicked() {
            let detail = app.selected_detail.as_ref().unwrap();
            let vars = prompt::extract_variables(&detail.body);
            let values = prompt::initial_values(&vars);
            app.prompt_fill = Some(PromptFillState {
                title: detail.summary.title.clone(),
                template: detail.body.clone(),
                vars,
                values,
            });
        }
        app.trigger(&button, Panel::PromptFill);
    }

    if export_skill {
        app.start_picker(Picker::ExportSkill(id), ctx);
    }

    if toggle_fav {
        if let Some(idx) = app.entry_index(id) {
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

    false
}

/// Returns `true` when navigation occurred and the caller should stop rendering the previous entry.
fn show_credential_panel(app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context) -> bool {
    let lang = app.lang();
    if app.selected_detail.as_ref().unwrap().summary.kind != EntryKind::Credential {
        return false;
    }
    egui::ScrollArea::vertical()
        .id_salt("credentials")
        .max_height((ui.available_height() * 0.65).max(145.))
        .show(ui, |ui| {
            super::access::show(app, ui, ctx);
            crate::vault::fields(app, ui)
        });
    ui.separator();
    ui.label(tr(lang, "details.linked_workflows"));
    if app.linked_workflows.is_empty() {
        ui.label(RichText::new(tr(lang, "details.no_matches")).small().weak());
        return false;
    }

    let mut jump = None;
    for (wf_id, wf_section, wf_title) in &app.linked_workflows {
        if ui.link(wf_title).clicked() {
            jump = Some((*wf_id, *wf_section));
        }
    }
    if let Some((wf_id, wf_section)) = jump {
        app.navigate_to(wf_id, Scope::Section(wf_section), Some(EntryKind::Workflow));
        return true;
    }
    false
}

/// Returns `true` when navigation occurred and the caller should stop rendering the previous entry.
fn show_workflow_credentials(app: &mut App, ui: &mut egui::Ui) -> bool {
    let mut jump = None;
    {
        let detail = app.selected_detail.as_ref().unwrap();
        if detail.summary.kind != EntryKind::Workflow || detail.workflow_creds.is_empty() {
            return false;
        }
        ui.separator();
        egui::CollapsingHeader::new(format!("Credentials ({})", detail.workflow_creds.len()))
            .default_open(true)
            .show(ui, |ui| {
                for c in &detail.workflow_creds {
                    let matching = app.unique_credential(&c.name);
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
            });
    }
    if let Some((cid, csec)) = jump {
        app.navigate_to(cid, Scope::Section(csec), Some(EntryKind::Credential));
        return true;
    }
    false
}

fn show_tags_bar(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    let (entry_id, mut tags) = {
        let Some(detail) = app.selected_detail.as_ref() else {
            return;
        };
        (detail.summary.id, detail.summary.tags.clone())
    };

    let mut filter_tag: Option<String> = None;
    let mut remove_idx: Option<usize> = None;
    let mut add_submitted = false;

    ui.add_space(2.);
    ui.horizontal_wrapped(|ui| {
        for (idx, tag) in tags.iter().enumerate() {
            let active = app
                .tag_filter
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(tag));
            if ui
                .selectable_label(active, format!("#{tag}"))
                .on_hover_text(tr(lang, "details.tag_filter_tip"))
                .clicked()
            {
                filter_tag = Some(tag.clone());
            }
            if ui
                .small_button("×")
                .on_hover_text(tr(lang, "details.tag_remove_tip"))
                .clicked()
            {
                remove_idx = Some(idx);
            }
        }
        let edit = ui.add_sized(
            [115., 24.],
            egui::TextEdit::singleline(&mut app.new_tag_input)
                .hint_text(tr(lang, "details.tag_add_hint")),
        );
        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            add_submitted = true;
        }
        if !app.new_tag_input.trim().is_empty() && ui.small_button("+").clicked() {
            add_submitted = true;
        }
    });

    if let Some(tag) = filter_tag {
        if app
            .tag_filter
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case(&tag))
        {
            app.tag_filter = None;
        } else {
            app.scope = Scope::All;
            app.tag_filter = Some(tag);
        }
    }

    let mut updated = false;
    if let Some(idx) = remove_idx {
        tags.remove(idx);
        updated = true;
    }
    if add_submitted {
        let added = crate::library::parse_tags_input(&app.new_tag_input);
        if !added.is_empty() {
            tags.extend(added);
            app.new_tag_input.clear();
            updated = true;
        }
    }
    if updated {
        let res = app
            .library
            .as_mut()
            .unwrap()
            .set_entry_tags(entry_id, &tags)
            .and_then(|()| app.reload());
        app.report(res);
    }
}

fn default_export_filename(title: &str, kind: EntryKind, asset: Option<&str>) -> String {
    let clean: String = title
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem = clean.trim().trim_matches('.');
    let stem = if stem.is_empty() { "export" } else { stem };
    let ext = match kind {
        EntryKind::Note | EntryKind::Prompt | EntryKind::Joplin => "md",
        EntryKind::Snippet => "txt",
        EntryKind::Workflow => "json",
        EntryKind::Table => {
            if asset.is_some_and(|a| a.to_ascii_lowercase().ends_with(".csv")) {
                "csv"
            } else {
                "json"
            }
        }
        _ => asset
            .and_then(|a| std::path::Path::new(a).extension())
            .and_then(|e| e.to_str())
            .unwrap_or("bin"),
    };
    if stem.to_ascii_lowercase().ends_with(&format!(".{ext}")) {
        stem.to_owned()
    } else {
        format!("{stem}.{ext}")
    }
}

fn show_revisions(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    let mut compare = None;
    let mut rollback_id: Option<(i64, i64)> = None;
    {
        let Some(detail) = app.selected_detail.as_ref() else {
            return;
        };
        for (title, asset) in &detail.damaged_snapshots {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr_fmt(
                    lang,
                    "details.damaged_snapshot",
                    &[("title", title)],
                ));
                if ui.small_button(tr(lang, "details.open_folder")).clicked() {
                    let root = &app.library.as_ref().unwrap().root;
                    if let Err(e) = asset_path(root, asset)
                        .and_then(|path| desktop::open_in_file_manager(&path))
                    {
                        app.status = e.to_string();
                    }
                }
            });
        }
        if detail.revisions.is_empty() {
            return;
        }
        let entry_id = detail.summary.id;
        ui.separator();
        egui::CollapsingHeader::new(tr_fmt(
            lang,
            "details.revisions",
            &[("count", &detail.revisions.len().to_string())],
        ))
        .default_open(false)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("versions", entry_id))
                .max_height(155.)
                .show(ui, |ui| {
                    for rev in &detail.revisions {
                        ui.horizontal_wrapped(|ui| {
                            let ts = format_utc_timestamp(rev.created_at);
                            let label = if rev.diff_summary.is_empty() {
                                format!("{ts} · {}", rev.title)
                            } else {
                                format!("{ts} · {} · {}", rev.title, rev.diff_summary)
                            };
                            ui.label(
                                RichText::new(label)
                                    .small()
                                    .color(appearance::secondary_text(ui)),
                            );
                            if (crate::workspace::versioned(detail.summary.kind)
                                || detail.summary.kind == EntryKind::Workflow)
                                && ui.small_button(tr(lang, "book.compare")).clicked()
                            {
                                compare = Some((entry_id, rev.id, detail.summary.kind));
                            }
                            if ui.small_button(tr(lang, "details.rollback")).clicked() {
                                rollback_id = Some((entry_id, rev.id));
                            }
                        });
                    }
                });
        });
    }
    if let Some((id, rev, kind)) = compare {
        match crate::notebook::compare(app.library.as_ref().unwrap(), id, rev, kind) {
            Ok(text) => app.changes = Some(text),
            Err(e) => app.status = e.to_string(),
        }
    }
    if let Some((entry_id, rev_id)) = rollback_id {
        let res = app
            .library
            .as_mut()
            .unwrap()
            .restore_version(entry_id, rev_id)
            .and_then(|status| {
                app.reload()?;
                app.status = status.into();
                Ok(())
            });
        app.report(res);
    }
}

fn format_utc_timestamp(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {hour:02}:{min:02} UTC")
}

fn show_skill_meta(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    let mut open_rel: Option<String> = None;
    {
        let Some(detail) = app.selected_detail.as_ref() else {
            return;
        };
        let Some(skill) = detail.skill.as_ref() else {
            return;
        };
        if skill.name.is_none() && skill.description.is_none() && skill.files.is_empty() {
            return;
        }
        ui.separator();
        if let Some(name) = &skill.name {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tr(lang, "details.skill_label"))
                        .small()
                        .weak(),
                );
                ui.strong(name);
            });
        }
        if let Some(desc) = &skill.description {
            ui.add(
                egui::Label::new(
                    RichText::new(desc)
                        .small()
                        .color(appearance::secondary_text(ui)),
                )
                .wrap(),
            );
        }
        if !skill.files.is_empty() {
            egui::CollapsingHeader::new(tr_fmt(
                lang,
                "details.skill_files",
                &[("count", &skill.files.len().to_string())],
            ))
            .default_open(false)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(150.)
                    .id_salt("skill-files")
                    .show(ui, |ui| {
                        for rel in &skill.files {
                            if ui.link(rel).clicked() {
                                open_rel = Some(rel.clone());
                            }
                        }
                    });
            });
        }
    }
    if let Some(rel) = open_rel {
        let res = (|| -> Result<()> {
            let root = &app.library.as_ref().unwrap().root;
            let asset = app
                .selected_detail
                .as_ref()
                .and_then(|d| d.summary.asset.as_deref())
                .context(msg("error.skill_folder"))?;
            let skill_dir = asset_path(root, asset)?;
            let target = skill_dir.join(&rel).canonicalize()?;
            anyhow::ensure!(target.starts_with(&skill_dir), msg("error.outside_skill"));
            desktop::open_path(target);
            Ok(())
        })();
        app.report(res);
    }
}

fn show_joplin_meta(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    let mut open_att: Option<(String, bool)> = None;
    {
        let Some(jmeta) = app.selected_detail.as_ref().and_then(|d| d.joplin.as_ref()) else {
            return;
        };
        if jmeta.is_todo {
            ui.separator();
            let status = if jmeta.todo_completed {
                tr(lang, "details.todo_done")
            } else {
                tr(lang, "details.todo_open")
            };
            ui.strong(status);
        }
        if jmeta.is_encrypted {
            ui.label(RichText::new(tr(lang, "details.encrypted_note")).weak());
        }
        if !jmeta.attachments.is_empty() {
            egui::CollapsingHeader::new(tr_fmt(
                lang,
                "details.attachments",
                &[("count", &jmeta.attachments.len().to_string())],
            ))
            .default_open(false)
            .show(ui, |ui| {
                for att in &jmeta.attachments {
                    ui.horizontal(|ui| {
                        ui.label(&att.filename);
                        if let Some(rel) = &att.asset {
                            if ui.small_button(tr(lang, "details.open")).clicked() {
                                open_att = Some((rel.clone(), false));
                            }
                            if ui.small_button(tr(lang, "details.folder")).clicked() {
                                open_att = Some((rel.clone(), true));
                            }
                        } else {
                            ui.label(
                                RichText::new(tr(lang, "details.missing_attachment"))
                                    .small()
                                    .weak(),
                            );
                        }
                    });
                }
            });
        }
        if !jmeta.props.is_empty() {
            egui::CollapsingHeader::new(tr(lang, "details.note_fields"))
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

    if let Some((rel, in_folder)) = open_att {
        let root = &app.library.as_ref().unwrap().root;
        let res = asset_path(root, &rel).and_then(|p| {
            if in_folder {
                desktop::open_in_file_manager(&p)
            } else {
                desktop::open_path(p);
                Ok(())
            }
        });
        app.report(res);
    }
}

fn show_body(app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context) {
    let lang = app.lang();
    let (id, kind, asset_rel) = {
        let detail = app.selected_detail.as_ref().unwrap();
        (
            detail.summary.id,
            detail.summary.kind,
            detail.summary.asset.clone(),
        )
    };

    if kind == EntryKind::Table {
        if let Some(path) = asset_rel {
            if app.table.as_ref().is_none_or(|t| t.asset() != path) {
                let root = app.library.as_ref().unwrap().root.clone();
                app.table = Some(TableState::start(root, path, ctx.clone()));
            }
            ui.push_id(id, |ui| match app.table.as_mut().unwrap() {
                TableState::Loading { .. } => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr(lang, "details.loading_table"));
                    });
                }
                TableState::Ready { result, .. } => match result {
                    Ok(table) => {
                        if let Some(cell) = table.show(ui, lang) {
                            ctx.copy_text(cell);
                            app.status = msg("status.cell_copied").into();
                        }
                    }
                    Err(err) => {
                        ui.label(tr_fmt(
                            lang,
                            "details.table_error",
                            &[("err", &format!("{err:#}"))],
                        ));
                    }
                },
            });
            return;
        }
    }

    if app.preview_truncated {
        ui.label(
            RichText::new(tr(lang, "details.preview_truncated"))
                .small()
                .color(appearance::secondary_text(ui)),
        );
        ui.add_space(4.);
    }

    let mut joplin_nav_target: Option<String> = None;
    egui::ScrollArea::vertical()
        .id_salt("body")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let detail = app.selected_detail.as_ref().unwrap();
            if kind == EntryKind::Snippet {
                use egui_extras::syntax_highlighting::{code_view_ui, CodeTheme};
                let theme = CodeTheme::from_memory(ctx, ui.style());
                code_view_ui(ui, &theme, &detail.body, &detail.fields.language);
            } else if kind.supports_markdown() && !app.raw_text_view {
                let is_joplin = kind == EntryKind::Joplin;
                let source = if is_joplin {
                    app.rendered_markdown.as_str()
                } else {
                    detail.body.as_str()
                };
                super::rich::Reader {
                    lang,
                    lib: app.library.as_ref().unwrap(),
                    meta: detail.joplin.as_ref(),
                    cache: &mut app.markdown_cache,
                    images: &mut app.images,
                }
                .show(ui, source);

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
        let batch = app
            .selected_detail
            .as_ref()
            .and_then(|d| d.joplin.as_ref())
            .map(|j| j.batch.clone());
        if let (Some(batch), Some(lib)) = (batch, app.library.as_ref()) {
            match lib.joplin_target_entry(&batch, item_id) {
                Ok(Some(target_entry_id)) => {
                    app.navigate_to(target_entry_id, Scope::All, None);
                }
                Ok(None) => match lib.joplin_attachment(&batch, item_id) {
                    Ok(Some((path, _))) => desktop::open_path(path),
                    Ok(None) => {
                        app.status = msg("error.link_missing").into();
                    }
                    Err(err) => app.status = format!("{err:#}"),
                },
                Err(err) => app.status = format!("{err:#}"),
            }
        }
    }
}
