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
    time::{Duration, Instant},
};

const BACKUP_RETRY: Duration = Duration::from_secs(300);

pub enum BackupJob {
    Check,
    Daily(i64),
}

#[derive(Default)]
pub struct Manager {
    pub transfer: Option<mpsc::Receiver<Result<Option<PathBuf>>>>,
    pub checked: Option<i64>,
    pub backup: Option<BackupJob>,
    pub retry_at: Option<Instant>,
    pub size: Option<u64>,
    pub measure: Option<mpsc::Receiver<Result<u64>>>,
}
impl Manager {
    pub fn finish_backup(&mut self, success: bool) {
        if let Some(BackupJob::Daily(day)) = self.backup.take() {
            if success {
                self.checked = Some(day);
                self.retry_at = None;
            } else {
                self.retry_at = Some(Instant::now() + BACKUP_RETRY);
            }
        }
    }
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
        let mut lib = Library::open(stage.path())?;
        ensure!(
            lib.db
                .query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))?
                == "ok"
                && !lib.db.prepare("PRAGMA foreign_key_check")?.exists([])?,
            msg("error.archive_path")
        );
        lib.inherit_keyring()?;
        lib.entry_summaries()?;
        crate::library::validate_assets(&lib.db, &lib.root)?;
        // A copy must never rotate the original library's automatic backups.
        ensure!(
            lib.db.execute(
                "UPDATE backup_identity SET owner=lower(hex(randomblob(16))) WHERE id=1",
                []
            )? == 1,
            msg("error.catalog")
        );
    }
    Ok(stage)
}

impl App {
    fn transfer(&mut self, copy: bool, ctx: &egui::Context) {
        if !self.can_close() {
            return;
        }
        let source = self.library.as_ref().unwrap().source.clone();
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
                    !folder.canonicalize()?.starts_with(&source.root),
                    msg("error.backup_location")
                );
                let tmp = tempfile::tempdir_in(&folder)?;
                let file = match input {
                    Some(p) => p,
                    None => {
                        let dest = tmp.path().join("snapshot.tar.gz");
                        source.reopen()?.backup_to_archive(&dest)?;
                        dest
                    }
                };
                restore(&file, &folder).map(Some)
            })();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
    pub fn manage(&mut self, root: &mut egui::Ui) -> bool {
        let ctx = &root.ctx().clone();
        if let Some(rx) = &self.manager.transfer {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    egui::CentralPanel::default().show(root, |ui| {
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
            let now = Instant::now();
            let retry = self.manager.retry_at.filter(|&when| when > now);
            ctx.request_repaint_after(retry.map_or(BACKUP_RETRY, |when| when - now));
            let today = unix_now() / 86400;
            if self.export_job.is_none()
                && self.import_job.is_none()
                && !self.server_busy()
                && self.manager.checked != Some(today)
                && retry.is_none()
            {
                // Starting can fail before the worker exists, e.g. while flushing a draft.
                self.manager.retry_at = Some(now + BACKUP_RETRY);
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

    fn pack_unchecked(root: &Path, archive: &Path) -> Result<()> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            fs::File::create(archive)?,
            flate2::Compression::fast(),
        ));
        tar.append_dir_all("WorkStash.library", root)?;
        tar.into_inner()?.finish()?;
        Ok(())
    }

    #[test]
    fn foreign_database_is_rejected_before_migration_and_empty_library_is_valid() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("WorkStash.library");
        fs::create_dir(&root)?;
        let db = root.join("catalog.sqlite3");
        rusqlite::Connection::open(&db)?.execute_batch(
            "CREATE TABLE shopping_list(label TEXT); INSERT INTO shopping_list VALUES ('milk');",
        )?;
        let before = fs::read(&db)?;
        let archive = tmp.path().join("other.tar.gz");
        pack_unchecked(&root, &archive)?;
        let error = crate::backups::check_manual(&archive).unwrap_err();
        assert!(format!("{error:#}").contains(msg("error.catalog")));
        assert!(restore_temp(&archive, tmp.path()).is_err());
        assert!(Library::open(tmp.path()).is_err());
        assert_eq!(fs::read(&db)?, before);
        assert!(!root.join("files").exists());
        let empty = tempfile::tempdir()?;
        let lib = Library::open(empty.path())?;
        let good = tmp.path().join("empty.tar.gz");
        lib.backup_to_archive(&good)?;
        crate::backups::check_manual(&good)?;
        Ok(())
    }

    #[test]
    fn archives_with_damaged_historical_snapshots_are_rejected() -> Result<()> {
        use crate::model::EntryKind;
        for (kind, key) in [(EntryKind::Workflow, "nodes"), (EntryKind::Table, "rows")] {
            let tmp = tempfile::tempdir()?;
            let mut lib = Library::open(tmp.path())?;
            let (id, _) = lib.snapshot(1, kind, key, "v1", &serde_json::json!({(key):[]}))?;
            let first = lib.entry_detail(id)?.unwrap().summary.asset.unwrap();
            lib.snapshot(1, kind, key, "v2", &serde_json::json!({(key):[{}]}))?;
            fs::write(lib.root.join(&first), "{}")?;
            let archive = tmp.path().join("broken.tar.gz");
            assert!(lib.backup_to_archive(&archive).is_err());
            let root = lib.root.clone();
            drop(lib);
            pack_unchecked(&root, &archive)?;
            let error = crate::backups::check_manual(&archive).unwrap_err();
            assert!(format!("{error:#}").contains(&first));
            assert!(restore_temp(&archive, tmp.path()).is_err());
        }
        Ok(())
    }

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

    #[test]
    fn packing_and_restore_both_require_skill_manifest() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut lib = Library::open(tmp.path())?;
        let folder = tmp.path().join("example");
        fs::create_dir(&folder)?;
        fs::write(folder.join("SKILL.md"), "original")?;
        lib.import(1, &folder)?;
        let asset = lib.entry_summaries()?.remove(0).asset.unwrap();
        fs::remove_file(lib.root.join(asset).join("SKILL.md"))?;
        let archive = tmp.path().join("broken.tar.gz");
        assert!(lib.backup_to_archive(&archive).is_err());
        let root = lib.root.clone();
        drop(lib);
        pack_unchecked(&root, &archive)?;
        let err = restore_temp(&archive, tmp.path()).unwrap_err();
        assert!(format!("{err:#}").contains("SKILL.md"));
        Ok(())
    }

    #[test]
    fn copies_read_inherited_secrets_but_write_and_delete_only_their_own() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut original = Library::open(tmp.path())?;
        let id = original.save_text(
            None,
            1,
            crate::model::EntryKind::Credential,
            "example",
            "",
            &[],
        )?;
        let primary = original.entry_detail(id)?.unwrap().summary.token;
        let named = original.add_secret(id, "secondary")?;
        let (profile, api) = original.save_n8n_profile("example", "https://example.test")?;
        original
            .db
            .execute("INSERT INTO pending_secret_deletions VALUES('old')", [])?;
        let archive = tmp.path().join("copy.tar.gz");
        original.backup_to_archive(&archive)?;
        let dest = restore_temp(&archive, tmp.path())?;
        let mut copy = Library::open(dest.path())?;
        assert!(copy.pending_deletions()?.is_empty());
        assert_eq!(copy.keyring_slot(&primary)?, (primary.clone(), true));
        assert!(copy
            .write_secret(&primary, |_| anyhow::bail!("cancelled"))
            .is_err());
        assert_eq!(copy.keyring_slot(&primary)?, (primary.clone(), true));
        assert_eq!(copy.remove_secret(id, &named)?, None);
        for token in [&primary, &api] {
            copy.write_secret(token, |slot| {
                assert_ne!(slot, token);
                Ok(())
            })?;
            assert_eq!(original.keyring_slot(token)?, (token.clone(), false));
        }
        let local = copy.keyring_slot(&primary)?.0;
        let scheduled = copy.n8n_profiles()?.remove(0).credential_token.unwrap();
        assert_eq!(scheduled, api);
        let local_api = copy.keyring_slot(&scheduled)?.0;
        assert_ne!(local_api, api);
        assert_eq!(copy.entry_detail(id)?.unwrap().summary.token, primary);
        copy.backup_to_archive(&archive)?;
        let nested = restore_temp(&archive, tmp.path())?;
        let mut third = Library::open(nested.path())?;
        assert_eq!(third.keyring_slot(&primary)?, (local.clone(), true));
        third.trash_entries(&[id])?;
        assert!(third.purge_trash(&[id])?.is_empty());
        assert_eq!(third.delete_n8n_profile(profile)?, None);
        assert!(third.pending_deletions()?.is_empty());
        copy.trash_entries(&[id])?;
        assert_eq!(copy.purge_trash(&[id])?, vec![local]);
        assert_eq!(copy.delete_n8n_profile(profile)?, Some(local_api));
        assert_eq!(original.pending_deletions()?, ["old"]);
        Ok(())
    }
}
