use crate::{
    app::{config_file, write_atomic, App},
    catalog::Scope,
    i18n::tr,
    model::EntryKind,
    workspace::Workspace,
};
use eframe::egui::{self, Color32};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::PathBuf,
};
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub tabs: Vec<i64>,
    pub notified_day: i64,
    pub manual: bool,
    pub collapsed: HashSet<i64>,
    pub order: Vec<i64>,
    pub rows: Vec<i64>,
    pub use_count: HashMap<i64, u64>,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub runner: bool,
    pub schedules: HashMap<PathBuf, crate::schedule::Plan>,
    pub github: HashMap<PathBuf, crate::github::Account>,
    pub hidden: HashSet<String>,
    pub jump_key: String,
    pub compact: bool,
    pub oled: bool,
    pub mono: bool,
    pub accent: Option<[u8; 3]>,
    pub size: i32,
    pub disabled: HashSet<String>,
    pub names: HashMap<PathBuf, String>,
    pub layouts: HashMap<PathBuf, Layout>,
    pub retention: HashMap<PathBuf, crate::backups::Policy>,
    pub backups: HashMap<PathBuf, PathBuf>,
    pub auto_lock: u32,
    pub notifications: bool,
}
#[derive(Default)]
pub struct Desk {
    pub featured: Option<[Vec<usize>; 5]>,
    pub settings: Settings,
    pub home: bool,
    pub hide_left: bool,
    pub hide_right: bool,
    pub counts: HashMap<i64, usize>,
    pub deadlines: Vec<(i64, String)>,
    pub layout: Layout,
    pub last_style: Option<bool>,
    pub live: bool,
}
impl Desk {
    pub fn enabled(&self, module: &str) -> bool {
        !self.settings.disabled.contains(module)
    }
    pub fn start(&mut self) {
        self.live = true;
        self.settings = config_file()
            .and_then(|p| fs::read(p.with_file_name("workspace.json")).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if !matches!(self.settings.jump_key.as_str(), "G" | "J") {
            self.settings.jump_key = "K".into();
        }
    }
    pub fn save(&mut self, root: Option<&PathBuf>, w: &Workspace) {
        if !self.live {
            return;
        }
        if let Some(root) = root {
            self.layout.tabs = w.tabs.clone();
            self.layout.collapsed = w.collapsed.clone();
            self.settings
                .layouts
                .insert(root.clone(), std::mem::take(&mut self.layout));
        }
        if let Some(path) = config_file() {
            if let Ok(bytes) = serde_json::to_vec(&self.settings) {
                let _ = write_atomic(&path.with_file_name("workspace.json"), &bytes);
            }
        }
    }
    pub fn appearance(&mut self, ctx: &egui::Context) {
        if !self.live {
            return;
        }
        let dark = ctx.style().visuals.dark_mode;
        if self.last_style == Some(dark) {
            return;
        }
        self.last_style = Some(dark);
        crate::appearance::configure(ctx);
        let s = &self.settings;
        ctx.all_styles_mut(|st| {
            if s.compact {
                st.spacing.item_spacing.y = 3.;
                st.spacing.interact_size.y = 23.;
                st.spacing.button_padding = egui::vec2(7., 3.);
            }
            if s.oled && st.visuals.dark_mode {
                st.visuals.panel_fill = Color32::BLACK;
                st.visuals.window_fill = Color32::from_gray(6);
                st.visuals.extreme_bg_color = Color32::BLACK;
            }
            if let Some([r, g, b]) = s.accent {
                let color = Color32::from_rgb(r, g, b);
                st.visuals.selection.stroke.color = color;
                st.visuals.selection.bg_fill = st.visuals.panel_fill.lerp_to_gamma(color, 0.36);
            }
            st.text_styles
                .insert(egui::TextStyle::Monospace, egui::FontId::monospace(13.));
            for font in st.text_styles.values_mut() {
                font.size += s.size.clamp(-2, 4) as f32;
                if s.mono {
                    font.family = egui::FontFamily::Monospace;
                }
            }
        });
    }
}
impl App {
    pub fn refresh_desk(&mut self) {
        let d = &mut self.desk;
        d.featured = None;
        d.counts.clear();
        let mut descendants = HashMap::<i64, HashSet<i64>>::new();
        let mut counts = HashMap::<i64, usize>::new();
        for e in &self.entries {
            *counts.entry(e.section).or_default() += 1;
        }
        for (id, _) in &self.sections {
            let mut cur = Some(*id);
            while let Some(p) = cur {
                if !descendants.entry(p).or_default().insert(*id) {
                    break;
                }
                *d.counts.entry(p).or_default() += counts.get(id).copied().unwrap_or_default();
                cur = self.workspace.sections.get(&p).and_then(|s| s.parent);
            }
        }
        self.catalog_view.descendants = descendants;
        let order: HashMap<_, _> = d
            .layout
            .order
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i))
            .collect();
        self.sections
            .sort_by_key(|(id, _)| order.get(id).copied().unwrap_or(usize::MAX));
        d.deadlines.clear();
        if let Some(lib) = &self.library {
            let deadlines = "SELECT id,json_extract(fields,'$.expires') FROM entries
                WHERE kind='credential' AND trashed_at IS NULL AND json_valid(fields)
                AND date(json_extract(fields,'$.expires'))<=date('now','+14 days') ORDER BY 2";
            if let Ok(mut stmt) = lib.db.prepare(deadlines) {
                if let Ok(rows) = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))) {
                    d.deadlines = rows.flatten().collect();
                }
            }
        }
    }
}
pub fn settings(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    ui.collapsing(tr(lang, "pr.widgets"), |ui| {
        let hidden = &mut app.desk.settings.hidden;
        for key in [
            "pr.title",
            "desk.due",
            "desk.pinned",
            "nav.recent",
            "desk.commands",
            "desk.prompts",
            "sort.updated",
        ] {
            let mut show = !hidden.contains(key);
            if ui.checkbox(&mut show, tr(lang, key)).changed() {
                if show {
                    hidden.remove(key);
                } else {
                    hidden.insert(key.to_owned());
                }
            }
        }
    });
    ui.collapsing(tr(lang, "desk.look"), |ui| {
        let s = &mut app.desk.settings;
        ui.checkbox(&mut s.notifications, tr(lang, "desk.notifications"));
        let mut changed = ui
            .checkbox(&mut s.compact, tr(lang, "desk.compact"))
            .changed();
        changed |= ui.checkbox(&mut s.mono, tr(lang, "rich.mono")).changed();
        changed |= ui.checkbox(&mut s.oled, tr(lang, "desk.oled")).changed();
        changed |= ui
            .add(egui::Slider::new(&mut s.size, -2..=4).text(tr(lang, "rich.size")))
            .changed();
        ui.horizontal(|ui| {
            ui.label(tr(lang, "desk.accent"));
            let mut c = s.accent.unwrap_or([54, 153, 148]);
            if ui.color_edit_button_srgb(&mut c).changed() {
                s.accent = Some(c);
                changed = true;
            }
            if ui.small_button(tr(lang, "nav.reset")).clicked() {
                s.accent = None;
                changed = true;
            }
        });
        if changed {
            app.desk.last_style = None;
        }
    });
    ui.collapsing(tr(lang, "desk.modules"), |ui| {
        for key in [
            "kind.note",
            "kind.credential",
            "kind.prompt",
            "kind.workflow",
            "desk.hosts",
            "desk.kde",
        ] {
            let mut enabled = app.desk.enabled(key);
            if ui.checkbox(&mut enabled, tr(lang, key)).changed() {
                if enabled {
                    app.desk.settings.disabled.remove(key);
                } else {
                    app.desk.settings.disabled.insert(key.to_owned());
                }
            }
        }
        ui.weak(tr(lang, "desk.modules_hint"));
    });
}
pub fn home(app: &mut App, ui: &mut egui::Ui) {
    if app.desk.featured.is_none() {
        app.desk.featured = Some(std::array::from_fn(|index| {
            let mut rows: Vec<_> = app
                .entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| {
                    let score = match index {
                        0 if app.workspace.pinned.contains(&e.id) => e.updated_at,
                        1 if e.last_used > 0 => e.last_used,
                        2 if e.kind == EntryKind::Snippet => {
                            app.desk
                                .layout
                                .use_count
                                .get(&e.id)
                                .copied()
                                .unwrap_or_default() as i64
                        }
                        3 if e.kind == EntryKind::Prompt && e.favorite => e.updated_at,
                        4 => e.updated_at,
                        _ => return None,
                    };
                    Some((std::cmp::Reverse(score), i))
                })
                .collect();
            if rows.len() > 6 {
                rows.select_nth_unstable(6);
                rows.truncate(6);
            }
            rows.sort_unstable();
            rows.into_iter().map(|(_, i)| i).collect()
        }));
    }
    let lang = app.lang();
    ui.horizontal(|ui| {
        ui.heading(tr(lang, "desk.home"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let add = ui.add_sized(
                [112., 34.],
                crate::appearance::primary_button(ui, tr(lang, "catalog.add")),
            );
            app.trigger(&add, crate::panel::Panel::Add);
        });
    });
    ui.weak(format!(
        "{} {}   ·   {} {}",
        tr(lang, "nav.sections"),
        app.sections.len(),
        tr(lang, "nav.all"),
        app.entries.len()
    ));
    if app.palette.is_some() {
        crate::ui::palette::show(app, ui);
        return;
    }
    let mut query = String::new();
    let hint = tr(lang, "catalog.search_hint").replace(
        "Ctrl+K",
        match app.desk.settings.jump_key.as_str() {
            "J" => "Ctrl+J",
            "G" => "Ctrl+G",
            _ => "Ctrl+K",
        },
    );
    let input = crate::ui::catalog::search_input(ui, &mut query, "home-find", &hint);
    if input.gained_focus() || input.changed() {
        app.palette = Some(crate::ui::palette::PaletteState {
            query,
            ..crate::ui::palette::PaletteState::open()
        });
        ui.ctx().request_repaint();
    }
    ui.horizontal_wrapped(|ui| {
        for kind in [
            EntryKind::Note,
            EntryKind::Prompt,
            EntryKind::Snippet,
            EntryKind::Credential,
        ] {
            if app.desk.enabled(kind_key(kind))
                && ui.button(format!("+ {}", kind.label(lang))).clicked()
            {
                app.new_draft(kind);
            }
        }
    });
    ui.separator();
    let mut jump = None;
    let mut copy = None;
    egui::ScrollArea::vertical().id_salt("home").show(ui, |ui| {
        crate::projects::home(app, ui);
        if !app.desk.settings.hidden.contains("desk.due") && !app.desk.deadlines.is_empty() {
            ui.strong(tr(lang, "desk.due"));
            for (id, date) in &app.desk.deadlines {
                if let Some(i) = app.entry_index(*id) {
                    if ui
                        .link(format!("{date}    {}", app.entries[i].title))
                        .clicked()
                    {
                        jump = Some(*id);
                    }
                }
            }
        }
        if app.entries.is_empty() {
            ui.label(tr(lang, "desk.start"));
            crate::ui::organize::template(app, ui);
        }
        for (index, key) in [
            "desk.pinned",
            "nav.recent",
            "desk.commands",
            "desk.prompts",
            "sort.updated",
        ]
        .into_iter()
        .enumerate()
        {
            if app.desk.settings.hidden.contains(key) {
                continue;
            }
            let list = &app.desk.featured.as_ref().unwrap()[index];
            if list.is_empty() {
                continue;
            }
            ui.add_space(7.);
            ui.strong(tr(lang, key));
            for &i in list {
                let e = &app.entries[i];
                ui.horizontal(|ui| {
                    if ui.link(&e.title).clicked() {
                        jump = Some(e.id);
                    }
                    ui.weak(e.kind.label(lang));
                    if e.kind != EntryKind::Credential
                        && ui.small_button(tr(lang, "catalog.copy_text")).clicked()
                    {
                        copy = Some(e.id);
                    }
                });
            }
        }
    });
    if let Some(id) = jump {
        app.navigate_to(id, Scope::All, None);
    }
    if let Some(id) = copy {
        app.copy_entry_text(id, ui.ctx());
    }
}
pub fn kind_key(k: EntryKind) -> &'static str {
    match k {
        EntryKind::Note => "kind.note",
        EntryKind::Credential => "kind.credential",
        EntryKind::Prompt | EntryKind::Skill => "kind.prompt",
        EntryKind::Workflow | EntryKind::Table => "kind.workflow",
        _ => "",
    }
}
