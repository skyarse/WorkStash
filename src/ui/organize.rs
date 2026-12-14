use super::icons::{Icon, SECTIONS};
use crate::{app::App, catalog::Scope, i18n::tr, workspace::leaf};
use eframe::egui::{self, Color32, RichText};
use std::collections::{HashMap, HashSet};

// Values below the flag are theme-aware swatches, including the original six.
const CUSTOM: usize = 1 << 24;
fn custom_color([r, g, b]: [u8; 3]) -> usize {
    u32::from_be_bytes([1, r, g, b]) as usize
}
fn color(ui: &egui::Ui, index: usize) -> Color32 {
    if index & CUSTOM != 0 {
        let [_, r, g, b] = (index as u32).to_be_bytes();
        return Color32::from_rgb(r, g, b);
    }
    let colors = if ui.visuals().dark_mode {
        [
            [111, 191, 255],
            [102, 216, 165],
            [253, 182, 112],
            [205, 161, 248],
            [249, 148, 174],
            [98, 210, 220],
            [237, 199, 100],
            [250, 140, 129],
            [163, 182, 203],
        ]
    } else {
        [
            [24, 95, 162],
            [15, 114, 82],
            [158, 79, 7],
            [120, 56, 165],
            [170, 43, 82],
            [6, 105, 117],
            [132, 93, 0],
            [177, 52, 39],
            [75, 96, 118],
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
    ui.label(tr(lang, "org.icon"));
    let tint = color(ui, style.color);
    for row in SECTIONS.chunks(6) {
        ui.horizontal(|ui| {
            ui.spacing_mut().button_padding = egui::vec2(4., 4.);
            let width = (ui.available_width() - 5. * ui.spacing().item_spacing.x) / 6.;
            for &(id, icon, label) in row {
                let active = style.icon == id;
                let image = icon.image(
                    ui,
                    18.,
                    if active {
                        tint
                    } else {
                        ui.visuals().text_color()
                    },
                );
                let r = ui.add_sized(
                    [width, 31.],
                    egui::Button::image(image).selected(active).corner_radius(6),
                );
                r.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Button,
                        true,
                        active,
                        tr(lang, label),
                    )
                });
                if r.on_hover_text(tr(lang, label)).clicked() {
                    style.icon = id.into();
                }
            }
        });
    }
    ui.horizontal(|ui| {
        ui.label(tr(lang, "org.custom_icon"));
        let mut custom = if Icon::section(&style.icon).is_some() {
            String::new()
        } else {
            style.icon.clone()
        };
        if ui
            .add(
                egui::TextEdit::singleline(&mut custom)
                    .hint_text("A")
                    .desired_width(60.)
                    .char_limit(3),
            )
            .changed()
        {
            style.icon = custom;
        }
    });
    ui.separator();
    ui.label(tr(lang, "org.color"));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.;
        for i in 0..10 {
            let fill = color(ui, i);
            let name = if i == 0 {
                tr(lang, "org.auto").to_owned()
            } else {
                hex(fill)
            };
            let (rect, r) = ui.allocate_exact_size(egui::Vec2::splat(27.), egui::Sense::click());
            if r.clicked() {
                style.color = i;
            }
            let active = style.color == i;
            r.widget_info(|| {
                egui::WidgetInfo::selected(egui::WidgetType::Button, true, active, &name)
            });
            ui.painter().circle_filled(rect.center(), 10., fill);
            if active || r.hovered() || r.has_focus() {
                ui.painter().circle_stroke(rect.center(), 12.5, (1.5, fill));
            }
            if active {
                let check = if egui::Rgba::from(fill).intensity() > 0.2 {
                    Color32::BLACK
                } else {
                    Color32::WHITE
                };
                Icon::Check.image(ui, 14., check).paint_at(
                    ui,
                    egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(14.)),
                );
            }
            r.on_hover_text(name)
                .on_hover_cursor(egui::CursorIcon::PointingHand);
        }
    });
    ui.horizontal(|ui| {
        ui.label(tr(lang, "org.custom_color"));
        let initial = color(ui, style.color);
        let mut rgb = [initial.r(), initial.g(), initial.b()];
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            style.color = custom_color(rgb);
        }
        ui.monospace(hex(color(ui, style.color)));
    });
}

fn hex(color: Color32) -> String {
    format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b())
}

fn section_button(
    ui: &mut egui::Ui,
    title: &str,
    icon: &str,
    tint: Color32,
    selected: bool,
    inbox: bool,
    count: usize,
) -> egui::Response {
    let symbol = if inbox {
        Some(Icon::Inbox)
    } else {
        Icon::section(icon)
    };
    let button = if let Some(symbol) = symbol {
        egui::Button::image_and_text(
            symbol.image(ui, 16., tint),
            RichText::new(title).color(tint),
        )
    } else {
        egui::Button::new(RichText::new(format!("{icon}   {title}")).color(tint))
    };
    ui.add(
        button
            .shortcut_text(if count == 0 {
                String::new()
            } else {
                count.to_string()
            })
            .sense(egui::Sense::click_and_drag())
            .wrap()
            .min_size(egui::vec2(ui.available_width(), 31.))
            .selected(selected)
            .corner_radius(6),
    )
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
    let mut move_section = None;
    let mut menu = None;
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
            ui.spacing_mut().item_spacing.y = 2.;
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
                        ui.spacing_mut().item_spacing.x = 2.;
                        ui.spacing_mut().button_padding = egui::vec2(6., 5.);
                        ui.spacing_mut().icon_spacing = 7.;
                        ui.add_space(depth.min(5) as f32 * 12.);
                        if let Some(items) = branch {
                            let closed = app.workspace.collapsed.contains(&id);
                            let arrow = if closed { Icon::Right } else { Icon::Down };
                            let hint = tr(lang, if closed { "org.expand" } else { "org.collapse" });
                            ui.spacing_mut().button_padding.x = 2.;
                            let r = ui.add_sized(
                                [19., 31.],
                                egui::Button::image(arrow.image(
                                    ui,
                                    14.,
                                    ui.visuals().text_color(),
                                ))
                                .frame(false),
                            );
                            ui.spacing_mut().button_padding.x = 6.;
                            r.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, hint)
                            });
                            if r.on_hover_text(hint).clicked()
                                && !app.workspace.collapsed.remove(&id)
                            {
                                app.workspace.collapsed.insert(id);
                            }
                            if !app.workspace.collapsed.contains(&id) {
                                stack.extend(items.iter().rev().map(|&v| (v, depth + 1)));
                            }
                        } else {
                            ui.add_space(21.);
                        }
                        let style = app.workspace.sections.get(&id);
                        let label = if depth > 0 { leaf(name) } else { name };
                        let r = section_button(
                            ui,
                            label,
                            style.map_or("", |s| &s.icon),
                            color(ui, style.map_or(0, |s| s.color)),
                            selected,
                            id == 1,
                            app.desk.counts.get(&id).copied().unwrap_or_default(),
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
                        if id != 1 {
                            r.dnd_set_drag_payload(id);
                        }
                        if let Some(source) = r.dnd_release_payload::<i64>() {
                            move_section = Some((*source, if id == 1 { None } else { Some(id) }));
                        }
                        if id != 1 {
                            r.context_menu(|ui| {
                                for (key, n) in [
                                    ("catalog.rename_section", 0),
                                    ("desk.up", 1),
                                    ("desk.down", 2),
                                    ("desk.duplicate", 3),
                                    ("nav.add_section", 4),
                                ] {
                                    if ui.button(tr(lang, key)).clicked() {
                                        menu = Some((id, n, r.clone()));
                                        ui.close_menu();
                                    }
                                }
                            });
                        }
                        r.on_hover_text(name);
                    });
                });
            }
        });
    if let Some((id, parent)) = move_section {
        let mut style = app.workspace.sections.get(&id).cloned().unwrap_or_default();
        style.parent = parent;
        let name = leaf(&app.sections.iter().find(|(k, _)| *k == id).unwrap().1).to_owned();
        let res = app
            .library
            .as_mut()
            .unwrap()
            .configure_section(Some(id), &name, &style)
            .and_then(|_| app.reload());
        app.workspace.expand(id);
        app.report(res);
    }
    if let Some((id, action, anchor)) = menu {
        let style = app.workspace.sections.get(&id).cloned().unwrap_or_default();
        let name = leaf(&app.sections.iter().find(|(k, _)| *k == id).unwrap().1).to_owned();
        match action {
            0 | 4 => {
                app.switch_scope(Scope::Section(id));
                app.section_name = if action == 0 { name } else { String::new() };
                app.workspace.edit = if action == 0 {
                    style
                } else {
                    crate::workspace::Section {
                        parent: Some(id),
                        ..Default::default()
                    }
                };
                app.panel = Some(crate::panel::OpenPanel::at(
                    if action == 0 {
                        crate::panel::Panel::RenameSection
                    } else {
                        crate::panel::Panel::Section
                    },
                    &anchor,
                ));
            }
            3 => {
                let r = app
                    .library
                    .as_mut()
                    .unwrap()
                    .configure_section(None, &format!("{name} (2)"), &style)
                    .and_then(|_| app.reload());
                app.report(r);
            }
            _ => {
                let peers: Vec<_> = app
                    .sections
                    .iter()
                    .filter(|(k, _)| {
                        *k != 1
                            && app.workspace.sections.get(k).and_then(|v| v.parent) == style.parent
                    })
                    .map(|p| p.0)
                    .collect();
                let index = peers.iter().position(|k| *k == id).unwrap();
                let target = if action == 1 {
                    index.saturating_sub(1)
                } else {
                    (index + 1).min(peers.len() - 1)
                };
                let a = app.sections.iter().position(|p| p.0 == id).unwrap();
                let b = app
                    .sections
                    .iter()
                    .position(|p| p.0 == peers[target])
                    .unwrap();
                app.sections.swap(a, b);
                app.desk.layout.order = app.sections.iter().map(|p| p.0).collect();
            }
        }
    }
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
    let mut reorder = None;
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
                                    .sense(egui::Sense::click_and_drag())
                                    .selected(app.selected == Some(id))
                                    .truncate(),
                            )
                            .on_hover_text(title);
                        r.dnd_set_drag_payload((id,));
                        if let Some(source) = r.dnd_release_payload::<(i64,)>() {
                            reorder = Some((source.0, id));
                        }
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
    if let Some((a, b)) = reorder {
        let tabs = &mut app.workspace.tabs;
        if let (Some(i), Some(j)) = (
            tabs.iter().position(|v| *v == a),
            tabs.iter().position(|v| *v == b),
        ) {
            tabs.swap(i, j);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        library::Library,
        workspace::{Section, Workspace},
    };
    #[test]
    fn section_colors_and_icons_survive_reopening_the_library() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut library = Library::open(dir.path())?;
        let id = library.configure_section(
            None,
            "Network",
            &Section {
                icon: "@network".into(),
                color: custom_color([3, 119, 255]),
                ..Default::default()
            },
        )?;
        drop(library);
        let library = Library::open(dir.path())?;
        let mut state = Workspace::default();
        state.refresh(&library.db)?;
        let value = &state.sections[&id];
        assert!(Icon::section(&value.icon) == Some(Icon::Network));
        assert!(Icon::section("◆") == Some(Icon::Layers));
        assert!(Icon::section("J").is_none());
        let ctx = egui::Context::default();
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            ctx.set_theme(theme);
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert_eq!(hex(color(ui, value.color)), "#0377FF");
                    assert_eq!(hex(color(ui, custom_color([0, 0, 0]))), "#000000");
                    assert_eq!(color(ui, 0), ui.visuals().text_color());
                    assert_ne!(color(ui, 4), color(ui, 0));
                });
            });
        }
        Ok(())
    }
}
