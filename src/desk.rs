use crate::{
    app::{config_file, write_atomic, App},
    catalog::Scope,
    i18n::{msg, tr},
    model::EntryKind,
    workspace::Workspace,
};
use anyhow::{Context, Result};
use eframe::egui::{self, Color32};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
#[derive(Clone, Default, Serialize, Deserialize)]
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
    baseline: Value,
}
// Merge just the fields changed by this window. Lists are ordered settings, so replace them as a unit.
fn merge_changes(old: &Value, current: &Value, latest: &mut Value) {
    if old == current {
        return;
    }
    let Some(fields) = current.as_object() else {
        *latest = current.clone();
        return;
    };
    if !latest.is_object() {
        *latest = current.clone();
        return;
    }
    let dest = latest.as_object_mut().unwrap();
    if let Some(previous) = old.as_object() {
        for key in previous.keys() {
            if !fields.contains_key(key) {
                dest.remove(key);
            }
        }
    }
    for (key, value) in fields {
        if old.get(key) == Some(value) {
            continue;
        }
        let entry = dest.entry(key).or_insert(Value::Null);
        merge_changes(&old[key], value, entry);
    }
}

impl Desk {
    pub fn enabled(&self, module: &str) -> bool {
        !self.settings.disabled.contains(module)
    }
    pub fn start(&mut self) -> Result<()> {
        let path = config_file()
            .context(msg("error.config"))?
            .with_file_name("workspace.json");
        self.start_at(&path)
    }

    fn start_at(&mut self, path: &Path) -> Result<()> {
        self.settings = if path.try_exists()? {
            serde_json::from_slice(&fs::read(path)?)?
        } else {
            Settings::default()
        };
        if !matches!(self.settings.jump_key.as_str(), "G" | "J") {
            self.settings.jump_key = "K".into();
        }
        self.baseline = serde_json::to_value(&self.settings)?;
        self.live = true;
        Ok(())
    }

    pub fn save(&mut self, root: Option<&PathBuf>, w: &Workspace) -> Result<()> {
        if !self.live {
            return Ok(());
        }
        if let Some(root) = root {
            self.layout.tabs = w.tabs.clone();
            self.layout.collapsed = w.collapsed.clone();
            self.settings
                .layouts
                .insert(root.clone(), self.layout.clone());
        }
        let path = config_file()
            .context(msg("error.config"))?
            .with_file_name("workspace.json");
        self.save_at(&path).context(msg("error.workspace_save"))
    }

    fn save_at(&mut self, path: &Path) -> Result<()> {
        let current = serde_json::to_value(&self.settings)?;
        if current == self.baseline {
            return Ok(());
        }
        let parent = path.parent().context(msg("error.config"))?;
        fs::create_dir_all(parent)?;
        // Atomic replacement changes the inode of workspace.json. Lock its stable parent instead.
        let guard = fs::File::open(parent)?;
        guard.lock()?;
        let mut latest = if path.try_exists()? {
            let bytes = fs::read(path)?;
            serde_json::from_slice::<Settings>(&bytes)?;
            serde_json::from_slice(&bytes)?
        } else {
            self.baseline.clone()
        };
        // Two windows may have opened a library before either saved its default settings.
        let mut baseline = self.baseline.clone();
        for (group, default) in [
            ("layouts", serde_json::to_value(Layout::default())?),
            (
                "retention",
                serde_json::to_value(crate::backups::Policy::default())?,
            ),
            (
                "github",
                serde_json::to_value(crate::github::Account::default())?,
            ),
            (
                "schedules",
                serde_json::to_value(crate::schedule::Plan::default())?,
            ),
        ] {
            if let Some(entries) = current[group].as_object() {
                for key in entries.keys() {
                    if baseline[group].get(key).is_none() && latest[group].get(key).is_some() {
                        baseline[group][key] = default.clone();
                    }
                }
            }
        }
        merge_changes(&baseline, &current, &mut latest);
        serde_json::from_value::<Settings>(latest.clone())?;
        write_atomic(path, &serde_json::to_vec(&latest)?)?;
        self.baseline = current;
        Ok(())
    }
    pub fn appearance(&mut self, ctx: &egui::Context) {
        if !self.live {
            return;
        }
        let dark = ctx.global_style().visuals.dark_mode;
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_window_merges_changes_and_preserves_a_new_backup_policy() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("workspace.json");
        let root = dir.path().join("library");
        let mut a = Desk::default();
        let mut b = Desk::default();
        a.start_at(&path)?;
        b.start_at(&path)?;
        a.settings
            .backups
            .insert(root.clone(), dir.path().join("archives"));
        a.settings
            .layouts
            .entry(root.clone())
            .or_default()
            .tabs
            .push(17);
        a.save_at(&path)?;
        let original = fs::read(&path)?;
        b.save_at(&path)?;
        assert_eq!(fs::read(&path)?, original);
        b.settings.compact = true;
        b.settings.layouts.entry(root.clone()).or_default().manual = true;
        b.save_at(&path)?;
        let latest: Settings = serde_json::from_slice(&fs::read(&path)?)?;
        assert!(latest.compact && latest.backups.contains_key(&root));
        assert_eq!(latest.layouts[&root].tabs, [17]);
        assert!(latest.layouts[&root].manual);
        fs::write(&path, "{")?;
        b.settings.compact = false;
        assert!(b.save_at(&path).is_err());
        assert_eq!(fs::read(&path)?, b"{");
        Ok(())
    }
}
