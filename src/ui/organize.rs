use crate::{app::App, catalog::Scope, i18n::tr, workspace::leaf};
use eframe::egui::{self, Color32, RichText};
use std::collections::{HashMap, HashSet};

fn color(ui: &egui::Ui, index: usize) -> Color32 {
    let colors = if ui.visuals().dark_mode {
        [
            [111, 191, 255],
            [102, 216, 165],
            [253, 182, 112],
            [205, 161, 248],
            [249, 148, 174],
        ]
    } else {
        [
            [24, 95, 162],
            [15, 114, 82],
            [158, 79, 7],
            [120, 56, 165],
            [170, 43, 82],
        ]
    };
    match index.checked_sub(1).and_then(|i| colors.get(i)) {
        Some(&[r, g, b]) => Color32::from_rgb(r, g, b),
        None => ui.visuals().text_color(),
    }
}

pub fn style_settings(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    let editing = app
        .panel
        .filter(|p| p.kind == crate::panel::Panel::RenameSection)
        .and_then(|_| app.scope.section());
    let style = &mut app.workspace.edit;
    ui.label(tr(lang, "org.parent"));
    let root = tr(lang, "org.root");
    egui::ComboBox::from_id_salt("section-parent")
        .width(ui.available_width())
        .selected_text(
            app.sections
                .iter()
                .find(|(id, _)| Some(*id) == style.parent)
                .map_or(root, |(_, n)| n),
        )
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut style.parent, None, root);
            for (id, name) in &app.sections {
                if *id != 1 && Some(*id) != editing {
                    ui.selectable_value(&mut style.parent, Some(*id), name);
                }
            }
        });
    ui.horizontal_wrapped(|ui| {
        ui.label(tr(lang, "org.icon"));
        ui.add(
            egui::TextEdit::singleline(&mut style.icon)
                .desired_width(38.)
                .char_limit(3),
        );
        for icon in ["◆", "★", "●", "#", ">_", "□"] {
            ui.selectable_value(&mut style.icon, icon.into(), icon);
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(tr(lang, "org.color"));
        for i in 0..6 {
            ui.selectable_value(
                &mut style.color,
                i,
                RichText::new("●").color(color(ui, i)).size(18.),
            );
        }
    });
}

pub fn template(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    ui.strong(tr(lang, "org.template"));
    ui.weak(tr(lang, "org.hint"));
    if ui.button(tr(lang, "org.apply")).clicked() {
        let result = app
            .library
            .as_mut()
            .unwrap()
            .template()
            .and_then(|_| app.reload());
        if result.is_ok() {
            app.panel = None;
            app.status = tr(lang, "org.applied").into();
        }
        app.report(result);
    }
}

pub fn tree(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    let mut children: HashMap<Option<i64>, Vec<_>> = HashMap::new();
    for (id, name) in &app.sections {
        let parent = app.workspace.sections.get(id).and_then(|s| s.parent);
        children
            .entry(parent)
            .or_default()
            .push((*id, super::section_label(lang, *id, name)));
    }
    let mut stack = Vec::new();
    let mut visited = HashSet::new();
    let mut destination = None;
    let mut dragged = None;
    let available = (ui.available_height() - 94.).max(40.);
    let height = if app.tags.is_empty() {
        available
    } else {
        (available * 0.68).min((available - 78.).max(36.))
    };
    egui::ScrollArea::vertical()
        .id_salt("sections-list")
        .max_height(height)
        .show(ui, |ui| {
            if let Some(roots) = children.get(&None) {
                stack.extend(roots.iter().rev().map(|&v| (v, 0usize)));
            }
            while let Some(((id, name), depth)) = stack.pop() {
                if !visited.insert(id) {
                    continue;
                }
                let scope = Scope::Section(id);
                let selected = app.scope == scope && app.tag_filter.is_none();
                let branch = children.get(&Some(id));
                ui.push_id(id, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.;
                        ui.add_space(depth.min(5) as f32 * 10.);
                        if let Some(items) = branch {
                            let closed = app.workspace.collapsed.contains(&id);
                            if ui.small_button(if closed { "+" } else { "−" }).clicked()
                                && !app.workspace.collapsed.remove(&id)
                            {
                                app.workspace.collapsed.insert(id);
                            }
                            if !app.workspace.collapsed.contains(&id) {
                                stack.extend(items.iter().rev().map(|&v| (v, depth + 1)));
                            }
                        }
                        let style = app.workspace.sections.get(&id);
                        let label = if depth > 0 { leaf(name) } else { name };
                        let text = match style.filter(|s| !s.icon.is_empty()) {
                            Some(s) => format!("{}  {label}", s.icon),
                            None => label.to_owned(),
                        };
                        let text =
                            RichText::new(text).color(color(ui, style.map_or(0, |s| s.color)));
                        let r = ui.add_sized(
                            [ui.available_width(), 31.],
                            egui::Button::new(text).selected(selected).truncate(),
                        );
                        if r.clicked() {
                            destination = Some(scope);
                        }
                        if r.dnd_hover_payload::<Vec<i64>>().is_some() {
                            ui.painter().rect_stroke(
                                r.rect,
                                6.,
                                ui.visuals().selection.stroke,
                                egui::StrokeKind::Inside,
                            );
                        }
                        if let Some(ids) = r.dnd_release_payload::<Vec<i64>>() {
                            dragged = Some((id, ids));
                        }
                        r.on_hover_text(name);
                    });
                });
            }
        });
    if let Some(s) = destination {
        app.switch_scope(s);
    }
    if let Some((id, ids)) = dragged {
        if !app.flush_draft_now() {
            return;
        }
        let result = app
            .library
            .as_mut()
            .unwrap()
            .move_entries(&ids, id)
            .and_then(|_| app.reload());
        if result.is_ok() {
            app.switch_scope(Scope::Section(id));
        }
        app.report(result);
    }
}

pub fn open_tab(app: &mut App, id: i64) {
    if !app.flush_draft_now() {
        return;
    }
    for entry in app.selected.into_iter().chain([id]) {
        if !app.workspace.tabs.contains(&entry) {
            app.workspace.tabs.push(entry);
        }
    }
    app.navigate_to(id, Scope::All, None);
    app.palette = None;
}

pub fn tabs(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    if app.selected.is_some() || app.draft.is_some() {
        ui.horizontal_wrapped(|ui| {
            if ui
                .small_button(tr(
                    lang,
                    if app.workspace.focus {
                        "org.exit"
                    } else {
                        "org.focus"
                    },
                ))
                .clicked()
            {
                app.workspace.focus = !app.workspace.focus;
            }
            if let Some(id) = app.selected.filter(|id| !app.workspace.tabs.contains(id)) {
                if ui.small_button(tr(lang, "org.tab")).clicked() {
                    app.workspace.tabs.push(id);
                }
            }
        });
    }
    if app.workspace.tabs.is_empty() {
        return;
    }
    let mut switch = None;
    let mut close = None;
    egui::ScrollArea::horizontal()
        .id_salt("tabs")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for &id in &app.workspace.tabs {
                    if let Some(i) = app.entry_index(id) {
                        let title = &app.entries[i].title;
                        let r = ui
                            .add_sized(
                                [122., 28.],
                                egui::Button::new(title)
                                    .selected(app.selected == Some(id))
                                    .truncate(),
                            )
                            .on_hover_text(title);
                        if r.clicked() {
                            switch = Some(id);
                        }
                        if r.middle_clicked() || ui.small_button("×").clicked() {
                            close = Some(id);
                        }
                    }
                }
            });
        });
    if let Some(id) = close {
        if !app.flush_draft_now() {
            return;
        }
        app.workspace.tabs.retain(|v| *v != id);
        if app.selected == Some(id) {
            switch = app.workspace.tabs.last().copied();
            if switch.is_none() {
                app.clear_selection();
            }
        }
    }
    if let Some(id) = switch {
        app.navigate_to(id, Scope::All, None);
    }
}

pub fn links(app: &mut App, ui: &mut egui::Ui) -> bool {
    let lang = app.lang();
    let detail = app.selected_detail.as_ref().unwrap();
    let id = detail.summary.id;
    let mut change = None;
    let mut jump = None;
    ui.horizontal_wrapped(|ui| {
        ui.toggle_value(&mut app.workspace.linking, tr(lang, "org.links"));
        for &target in &detail.related {
            if let Some(idx) = app.entries.iter().position(|e| e.id == target) {
                if ui.link(&app.entries[idx].title).clicked() {
                    jump = Some(target);
                }
                if app.workspace.linking && ui.small_button("×").clicked() {
                    change = Some((target, false));
                }
            }
        }
    });
    if app.workspace.linking {
        ui.add(
            egui::TextEdit::singleline(&mut app.workspace.link_search)
                .hint_text(tr(lang, "org.find")),
        );
        let query = app.workspace.link_search.trim().to_lowercase();
        egui::ScrollArea::vertical()
            .id_salt("related")
            .max_height(100.)
            .show(ui, |ui| {
                for e in app
                    .entries
                    .iter()
                    .filter(|e| {
                        e.id != id
                            && !detail.related.contains(&e.id)
                            && e.title.to_lowercase().contains(&query)
                    })
                    .take(80)
                {
                    if ui
                        .button(format!("+ {} · {}", e.title, e.kind.label(lang)))
                        .clicked()
                    {
                        change = Some((e.id, true));
                    }
                }
            });
    }
    if let Some((target, add)) = change {
        let r = app.library.as_ref().unwrap().link(id, target, add);
        if r.is_ok() {
            app.workspace.linking = false;
            app.workspace.link_search.clear();
            app.load_selected_detail(id);
        }
        app.report(r);
    }
    if let Some(id) = jump {
        app.navigate_to(id, Scope::All, None);
        return true;
    }
    false
}
