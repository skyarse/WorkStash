use crate::{
    app::{write_atomic, App},
    catalog::Scope,
    i18n::{msg, tr},
    library::{unix_now, upsert_fts_row, Library},
    ui::palette::PaletteState,
};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use std::{
    fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::mpsc,
};

const MARKER: &str = "X-WorkStash-Action=true";
const CAP: usize = 512 * 1024;
fn entries_from_exec(exec: &str) -> Vec<(&'static str, String)> {
    let mut list = Vec::new();
    for (name, en, ru, icon, flag) in [
        (
            "applications/workstash-note.desktop",
            "Quick note",
            "Быстрая заметка",
            "document-new",
            "--quick-note",
        ),
        (
            "applications/workstash-selection.desktop",
            "Save selection",
            "Сохранить выделение",
            "edit-paste",
            "--selection",
        ),
        (
            "applications/workstash-find.desktop",
            "Search",
            "Поиск",
            "edit-find",
            "--search",
        ),
    ] {
        list.push((name,format!("[Desktop Entry]\nType=Application\nName=WorkStash · {en}\nName[ru]=WorkStash · {ru}\nIcon={icon}\n{exec} {flag}\nTerminal=false\nCategories=Office;\n{MARKER}\n")));
    }
    list.push(("kio/servicemenus/workstash.desktop",format!("[Desktop Entry]\nType=Service\nMimeType=application/octet-stream;inode/directory;\nX-KDE-Protocol=file\nActions=workstash;\n{MARKER}\n\n[Desktop Action workstash]\nName=Add to WorkStash\nName[ru]=Добавить в WorkStash\nIcon=document-import\n{exec} --capture-files %F\n")));
    list
}
fn entries(exe: &Path) -> Result<Vec<(&'static str, String)>> {
    let base = crate::launcher::desktop_entry(exe)?;
    let exec = base
        .lines()
        .find(|line| line.starts_with("Exec="))
        .context(msg("error.config"))?;
    Ok(entries_from_exec(exec))
}
fn entries_for_flatpak(app_id: &str) -> Result<Vec<(&'static str, String)>> {
    let base = crate::launcher::flatpak_desktop_entry(app_id)?;
    let exec = base
        .lines()
        .find(|line| line.starts_with("Exec="))
        .context(msg("error.config"))?;
    Ok(entries_from_exec(exec))
}
fn apply_entries(root: &Path, items: Vec<(&'static str, String)>, install: bool) -> Result<()> {
    for (name, _) in &items {
        let file = root.join(name);
        if file.try_exists()? {
            ensure!(
                file.symlink_metadata()?.is_file()
                    && fs::read_to_string(file)?.lines().any(|l| l == MARKER),
                msg("desktop.external")
            );
        }
    }
    for (name, data) in items {
        let file = root.join(name);
        if install {
            write_atomic(&file, data.as_bytes())?;
            fs::set_permissions(file, fs::Permissions::from_mode(0o700))?;
        } else if file.try_exists()? {
            fs::remove_file(file)?;
        }
    }
    Ok(())
}
fn configure(root: &Path, exe: &Path, install: bool) -> Result<()> {
    apply_entries(root, entries(exe)?, install)
}
fn configure_flatpak(root: &Path, app_id: &str, install: bool) -> Result<()> {
    apply_entries(root, entries_for_flatpak(app_id)?, install)
}
pub fn settings(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    ui.collapsing(tr(lang, "desk.kde"), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(tr(lang, "kde.keys"));
            for key in ["K", "J", "G"] {
                ui.selectable_value(
                    &mut app.desk.settings.jump_key,
                    key.into(),
                    format!("Ctrl+{key}"),
                );
            }
        });
        let mut runner=app.desk.settings.runner;
        if ui.checkbox(&mut runner,tr(lang,"kr.enable")).changed(){
            let plugin="[Desktop Entry]\nType=Service\nName=WorkStash\nIcon=io.github.skyarse.WorkStash\nX-KDE-PluginInfo-Name=workstash\nX-KDE-PluginInfo-EnabledByDefault=true\nX-Plasma-API=DBus\nX-Plasma-DBusRunner-Service=io.github.skyarse.WorkStash.Runner*\nX-Plasma-DBusRunner-Path=/runner\nX-Plasma-Runner-Match-Regex=^ws .+\nX-Plasma-Runner-Min-Letter-Count=4\nX-WorkStash-Action=true\n";
            let result=crate::launcher::host_xdg_data_home().context(msg("error.config")).and_then(|root|apply_entries(&root,vec![("krunner/dbusplugins/workstash.desktop",plugin.into())],runner));
            match result{
                Ok(())=>{app.desk.settings.runner=runner;app.status=tr(lang,"kr.restart").into();ui.ctx().request_repaint();}
                Err(e)=>app.status=e.to_string()
            }
        }
        ui.weak(tr(lang,"kr.about"));
        ui.weak(tr(lang, "kde.about"));
        ui.horizontal_wrapped(|ui| {
            for (install, key) in [(true, "kde.add"), (false, "kde.remove")] {
                if ui.button(tr(lang, key)).clicked() {
                    let r = (|| -> Result<()> {
                        let root =
                            crate::launcher::host_xdg_data_home().context(msg("error.config"))?;
                        if let Some(app_id) = crate::launcher::flatpak_app_id() {
                            return configure_flatpak(&root, &app_id, install);
                        }
                        let exe = std::env::var_os("APPIMAGE")
                            .map(PathBuf::from)
                            .unwrap_or(std::env::current_exe()?);
                        configure(&root, &exe, install)
                    })();
                    app.status = match r {
                        Ok(()) => tr(lang, "kde.done").into(),
                        Err(e) => e.to_string(),
                    };
                }
            }
        });
    });
}

#[derive(Default)]
pub enum Capture {
    #[default]
    None,
    Search,
    Selection,
    Files(Vec<PathBuf>),
    Note {
        title: String,
        body: String,
        rx: Option<mpsc::Receiver<Result<String>>>,
    },
}
impl Capture {
    pub fn note() -> Self {
        Self::Note {
            title: String::new(),
            body: String::new(),
            rx: None,
        }
    }
    pub fn from_args() -> Self {
        let mut args = std::env::args_os().skip(1);
        match args.next().and_then(|v| v.into_string().ok()).as_deref() {
            Some("--search") => Self::Search,
            Some("--selection") => Self::Selection,
            Some("--quick-note") => Self::note(),
            Some("--capture-files") => Self::Files(
                args.map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .collect(),
            ),
            _ => Self::None,
        }
    }
    pub fn pending(&self) -> bool {
        matches!(self,Self::Note{body,title,..} if !body.is_empty() || !title.is_empty())
    }
}
fn selection() -> Result<String> {
    use wl_clipboard_rs::paste::{get_contents, ClipboardType, MimeType, Seat};
    let (pipe, _) = get_contents(ClipboardType::Primary, Seat::Unspecified, MimeType::Text)
        .context(msg("kde.failed"))?;
    let mut s = String::new();
    pipe.take(CAP as u64 + 1).read_to_string(&mut s)?;
    ensure!(!s.is_empty() && s.len() <= CAP, msg("kde.failed"));
    Ok(s)
}
fn save(lib: &mut Library, title: &str, body: &str) -> Result<i64> {
    let title = if title.trim().is_empty() {
        body.trim()
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(80)
            .collect::<String>()
    } else {
        title.trim().to_owned()
    };
    ensure!(!title.is_empty(), msg("error.title"));
    let tx = lib.db.transaction()?;
    tx.execute("INSERT INTO entries(section,kind,title,body,created_at,updated_at) VALUES(1,'note',?1,?2,?3,?3)",rusqlite::params![title,body,unix_now()])?;
    let id = tx.last_insert_rowid();
    upsert_fts_row(&tx, id, &title, body, &[])?;
    tx.commit()?;
    Ok(id)
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    if app.library.is_none() {
        return;
    }
    if matches!(app.capture, Capture::None)
        && app.desk.enabled("kind.note")
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::N))
    {
        app.capture = Capture::note();
    }
    let lang = app.lang();
    let mut cancel = false;
    match &mut app.capture {
        Capture::None => return,
        Capture::Search => {
            app.palette = Some(PaletteState::open());
            cancel = true;
        }
        Capture::Selection => {
            let (tx, rx) = mpsc::channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(selection());
                ctx.request_repaint();
            });
            app.capture = Capture::Note {
                title: String::new(),
                body: String::new(),
                rx: Some(rx),
            };
        }
        Capture::Files(files) => {
            let mut add = false;
            egui::Window::new(tr(lang, "kde.files"))
                .collapsible(false)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(240.)
                        .show(ui, |ui| {
                            for p in files.iter() {
                                ui.label(p.display().to_string());
                            }
                        });
                    add = ui.button(tr(lang, "kde.files")).clicked();
                    cancel = ui.button(tr(lang, "popup.close")).clicked();
                });
            if add {
                let files = files.clone();
                let result = app.import(files, ctx);
                cancel = result.is_ok();
                app.report(result);
            }
        }
        Capture::Note { title, body, rx } => {
            if let Some(result) = rx.as_ref().and_then(|r| r.try_recv().ok()) {
                *rx = None;
                match result {
                    Ok(s) => *body = s,
                    Err(_) => app.status = tr(lang, "kde.failed").into(),
                }
            }
            let mut add = false;
            egui::Window::new(tr(lang, "kde.quick"))
                .collapsible(false)
                .default_width(420.)
                .show(ctx, |ui| {
                    ui.weak(tr(lang, "kde.plain"));
                    ui.add(
                        egui::TextEdit::singleline(title)
                            .hint_text(tr(lang, "kde.title"))
                            .desired_width(f32::INFINITY),
                    );
                    if rx.is_some() {
                        ui.spinner();
                    }
                    egui::ScrollArea::vertical()
                        .max_height(240.)
                        .show(ui, |ui| {
                            ui.add_enabled(
                                rx.is_none(),
                                egui::TextEdit::multiline(body)
                                    .desired_rows(7)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                    ui.horizontal(|ui| {
                        add = ui
                            .add_enabled(rx.is_none(), egui::Button::new(tr(lang, "kde.save")))
                            .clicked();
                        cancel = ui.button(tr(lang, "skill.cancel")).clicked();
                    });
                });
            if add {
                match save(app.library.as_mut().unwrap(), title, body) {
                    Ok(id) => {
                        cancel = true;
                        let r = app.reload();
                        app.report(r);
                        if app.draft.is_none() {
                            app.navigate_to(id, Scope::All, None);
                        }
                    }
                    Err(e) => app.status = e.to_string(),
                }
            }
        }
    }
    if cancel {
        app.capture = Capture::None;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kde_files_are_opt_in_and_foreign_files_are_preserved() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let exe = Path::new("/opt/Test Dir/a%b");
        configure(temp.path(), exe, true)?;
        let menu = temp.path().join("kio/servicemenus/workstash.desktop");
        let text = fs::read_to_string(&menu)?;
        assert!(text.contains("a%%b\" --capture-files %F"));
        configure(temp.path(), exe, false)?;
        assert!(!menu.exists());
        fs::write(&menu, "custom")?;
        assert!(configure(temp.path(), exe, true).is_err());
        assert_eq!(fs::read_to_string(menu)?, "custom");
        Ok(())
    }
    #[test]
    fn quick_note_uses_inbox_without_replacing_drafts() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut lib = Library::open(temp.path())?;
        let id = save(&mut lib, "", "one\ntwo")?;
        let note = lib.entry_detail(id)?.unwrap();
        assert_eq!(note.summary.title, "one");
        assert_eq!(note.summary.section, 1);
        assert_eq!(note.body, "one\ntwo");
        Ok(())
    }
    #[test]
    fn kde_files_support_flatpak_launch() -> Result<()> {
        let temp = tempfile::tempdir()?;
        configure_flatpak(temp.path(), "io.github.skyarse.WorkStash", true)?;
        let menu = temp.path().join("kio/servicemenus/workstash.desktop");
        let text = fs::read_to_string(&menu)?;
        assert!(text.contains("Exec=flatpak run io.github.skyarse.WorkStash --capture-files %F"));
        let note = temp.path().join("applications/workstash-note.desktop");
        let note_text = fs::read_to_string(&note)?;
        assert!(note_text.contains("Exec=flatpak run io.github.skyarse.WorkStash --quick-note"));
        configure_flatpak(temp.path(), "io.github.skyarse.WorkStash", false)?;
        assert!(!menu.exists());
        Ok(())
    }
}
