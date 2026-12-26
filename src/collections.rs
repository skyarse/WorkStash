use crate::{
    app::App,
    desktop::{self, Picker},
    i18n::{msg, tr},
    library::{unix_now, Library},
};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use std::{
    fs, io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::mpsc,
    time::Duration,
};

#[derive(Default)]
pub struct Manager {
    pub transfer: Option<mpsc::Receiver<Result<Option<PathBuf>>>>,
    pub checked: Option<i64>,
    pub managed: bool,
    pub size: Option<u64>,
    pub measure: Option<mpsc::Receiver<Result<u64>>>,
}
pub fn default_dir() -> Result<PathBuf> {
    let root = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
        .context(msg("error.config"))?
        .join("workstash");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)?;
    Ok(root)
}
fn size(root: &Path) -> Result<u64> {
    let mut dirs = vec![root.to_owned()];
    let mut total = 0;
    while let Some(dir) = dirs.pop() {
        for e in fs::read_dir(dir)? {
            let e = e?;
            let ft = e.file_type()?;
            if ft.is_dir() {
                dirs.push(e.path());
            } else if ft.is_file() {
                total += e.metadata()?.len();
            }
        }
    }
    Ok(total)
}
fn restore(archive: &Path, dest: &Path) -> Result<PathBuf> {
    Ok(restore_temp(archive, dest)?.keep())
}
pub fn restore_temp(archive: &Path, dest: &Path) -> Result<tempfile::TempDir> {
    let stage = tempfile::Builder::new()
        .prefix("WorkStash-")
        .tempdir_in(dest)?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(archive)?));
    let mut bytes = 0u64;
    for (i, e) in tar.entries()?.enumerate() {
        let mut e = e?;
        let path = e.path()?.into_owned();
        let rel = path
            .strip_prefix("WorkStash.library")
            .context(msg("error.archive_path"))?;
        ensure!(
            rel.components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
                && (rel == Path::new("catalog.sqlite3")
                    || rel.starts_with("files")
                    || rel.as_os_str().is_empty()),
            msg("error.archive_path")
        );
        let path = stage.path().join(path);
        bytes = bytes
            .checked_add(e.size())
            .context(msg("error.archive_path"))?;
        ensure!(
            bytes <= 32 * 1024 * 1024 * 1024 && i < 200000,
            msg("error.jex_size")
        );
        if e.header().entry_type().is_dir() {
            fs::create_dir_all(path)?;
            continue;
        }
        ensure!(e.header().entry_type().is_file(), msg("error.archive_path"));
        fs::create_dir_all(path.parent().context(msg("error.parent"))?)?;
        let mut out = fs::File::create_new(path)?;
        let count = io::copy(&mut e, &mut out)?;
        ensure!(count == e.size(), msg("error.archive_path"));
    }
    // Finish gzip decoding to verify its CRC and footer after tar end markers.
    let mut gz = tar.into_inner();
    ensure!(
        io::copy(
            &mut std::io::Read::take(&mut gz, 1024 * 1024),
            &mut io::sink()
        )? < 1024 * 1024,
        msg("error.archive_path")
    );
    let file = stage.path().join("WorkStash.library/catalog.sqlite3");
    ensure!(
        file.is_file() && file.metadata()?.len() > 0,
        msg("error.archive_path")
    );
    {
        let lib = Library::open(stage.path())?;
        ensure!(
            lib.db
                .query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))?
                == "ok"
                && !lib.db.prepare("PRAGMA foreign_key_check")?.exists([])?,
            msg("error.archive_path")
        );
        lib.db.execute("DELETE FROM pending_secret_deletions", [])?;
        lib.entry_summaries()?;
        let mut refs = lib.db.prepare(
            "SELECT asset FROM entries WHERE asset IS NOT NULL
            UNION SELECT asset FROM entry_revisions
            UNION SELECT asset FROM joplin_items WHERE asset IS NOT NULL
            UNION SELECT archive FROM joplin_imports",
        )?;
        for relative in refs.query_map([], |r| r.get::<_, String>(0))? {
            let relative = relative?;
            ensure!(
                crate::library::asset_path(&lib.root, &relative)? == lib.root.join(relative),
                msg("error.asset_path")
            );
        }
    }
    Ok(stage)
}

impl App {
    fn transfer(&mut self, copy: bool, ctx: &egui::Context) {
        if !self.can_close() {
            return;
        }
        let root = self.library.as_ref().unwrap().root.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.manager.transfer = Some(rx);
        self.panel = None;
        std::thread::spawn(move || {
            let result = (|| -> Result<_> {
                let input = if copy {
                    None
                } else {
                    let Some(file) = rfd::FileDialog::new()
                        .add_filter(msg("picker.tar_filter"), &["gz", "tgz"])
                        .pick_file()
                    else {
                        return Ok(None);
                    };
                    Some(file)
                };
                let Some(folder) = rfd::FileDialog::new()
                    .set_title(msg("libs.dest"))
                    .pick_folder()
                else {
                    return Ok(None);
                };
                ensure!(
                    !folder.canonicalize()?.starts_with(&root),
                    msg("error.backup_location")
                );
                let tmp = tempfile::tempdir_in(&folder)?;
                let file = match input {
                    Some(p) => p,
                    None => {
                        let dest = tmp.path().join("snapshot.tar.gz");
                        Library::open(root.parent().unwrap())?.backup_to_archive(&dest)?;
                        dest
                    }
                };
                restore(&file, &folder).map(Some)
            })();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
    pub fn manage(&mut self, ctx: &egui::Context) -> bool {
        if let Some(rx) = &self.manager.transfer {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.spinner();
                        ui.label(msg("libs.busy"));
                    });
                    ctx.request_repaint_after(Duration::from_millis(300));
                    return true;
                }
                value => {
                    self.manager.transfer = None;
                    let r = value
                        .context(msg("libs.busy"))
                        .and_then(|r| r)
                        .and_then(|p| match p {
                            Some(p) => self.apply_library_path(p),
                            None => Ok(()),
                        });
                    self.report(r);
                }
            }
        }
        if let Some(rx) = &self.manager.measure {
            if let Ok(r) = rx.try_recv() {
                self.manager.measure = None;
                match r {
                    Ok(n) => self.manager.size = Some(n),
                    Err(e) => self.status = e.to_string(),
                }
            }
        }
        if self
            .library
            .as_ref()
            .is_some_and(|l| self.desk.settings.backups.contains_key(&l.root))
        {
            ctx.request_repaint_after(Duration::from_secs(300));
            let today = unix_now() / 86400;
            if self.export_job.is_none()
                && self.import_job.is_none()
                && !self.server_busy()
                && self.manager.checked != Some(today)
                && self.flush_draft_now()
            {
                self.manager.checked = Some(today);
                crate::backups::start(self, ctx, false);
            }
        }
        false
    }
}
pub fn panel(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    let Some(lib) = &app.library else { return };
    let root = lib.root.clone();
    let busy = app.import_job.is_some()
        || app.export_job.is_some()
        || app.picker_job.is_some()
        || !app.secret_jobs.is_empty()
        || app.server_busy();
    ui.collapsing(tr(lang, "libs.title"), |ui| {
        ui.label(root.display().to_string());
        if let Some(name) = app.desk.settings.names.get_mut(&root) {
            ui.text_edit_singleline(name);
        }
        if ui.button(tr(lang, "libs.show")).clicked() {
            desktop::open_path(root.clone());
        }
        if ui.button(tr(lang, "libs.size")).clicked() {
            let (tx, rx) = mpsc::channel();
            app.manager.measure = Some(rx);
            let path = root.clone();
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let _ = tx.send(size(&path));
                ctx.request_repaint();
            });
        }
        if let Some(n) = app.manager.size {
            ui.label(format!("{:.2} MiB", n as f64 / 1048576.));
        }
        ui.separator();
        ui.add_enabled_ui(!busy, |ui| {
            let mut chosen = None;
            for (path, name) in &app.desk.settings.names {
                if path != &root
                    && ui
                        .button(name)
                        .on_hover_text(path.display().to_string())
                        .clicked()
                {
                    chosen = Some(path.clone());
                }
            }
            if let Some(path) = chosen {
                let r = if path.join("catalog.sqlite3").is_file() {
                    app.apply_library_path(path)
                } else {
                    Err(anyhow::anyhow!(msg("error.open_library")))
                };
                app.report(r);
                return;
            }
            if ui.button(tr(lang, "libs.new")).clicked() {
                app.start_picker(Picker::Library, ui.ctx());
            }
            ui.weak(tr(lang, "libs.trust"));
            if ui.button(tr(lang, "libs.restore")).clicked() {
                app.transfer(false, ui.ctx());
            }
            if ui.button(tr(lang, "libs.copy")).clicked() {
                app.transfer(true, ui.ctx());
            }
            if let Some(p) = app.desk.settings.backups.get(&root) {
                ui.label(p.display().to_string());
                crate::backups::options(app, &root, ui);
                if ui.button(tr(lang, "libs.stop")).clicked() {
                    app.desk.settings.backups.remove(&root);
                }
            } else if ui.button(tr(lang, "libs.auto")).clicked() {
                app.start_picker(Picker::Schedule, ui.ctx());
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_restore_rejects_missing_referenced_asset() -> Result<()> {
        let d = tempfile::tempdir()?;
        let lib = Library::open(d.path())?;
        lib.db.execute("INSERT INTO entries(section,title,kind,asset) VALUES(1,'sample','file','files/absent')",[])?;
        let db = lib.root.join("catalog.sqlite3");
        drop(lib);
        let archive = d.path().join("broken.tar.gz");
        let out =
            flate2::write::GzEncoder::new(fs::File::create(&archive)?, flate2::Compression::fast());
        let mut tar = tar::Builder::new(out);
        tar.append_path_with_name(db, "WorkStash.library/catalog.sqlite3")?;
        tar.into_inner()?.finish()?;
        assert!(restore_temp(&archive, d.path()).is_err());
        assert_eq!(fs::read_dir(d.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn restore_creates_independent_copy_and_rejects_bad_archive() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut lib = Library::open(tmp.path())?;
        lib.save_text(None, 1, crate::model::EntryKind::Note, "N", "Text", &[])?;
        let out = tmp.path().join("test.tar.gz");
        lib.backup_to_archive(&out)?;
        let restored = restore(&out, tmp.path())?;
        assert_ne!(restored, tmp.path());
        assert_eq!(Library::open(&restored)?.entry_summaries()?.len(), 1);
        fs::write(&out, b"bad")?;
        assert!(restore(&out, tmp.path()).is_err());
        assert_eq!(lib.entry_summaries()?.len(), 1);
        Ok(())
    }
}
