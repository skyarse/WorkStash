use crate::{
    app::{config_file, write_atomic, App},
    collections::BackupJob,
    desktop,
    i18n::{msg, msg_fmt, tr},
    library::{unix_now, LibrarySource},
};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::mpsc,
};
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Policy {
    daily: usize,
    weekly: usize,
    monthly: usize,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            daily: 7,
            weekly: 4,
            monthly: 3,
        }
    }
}
#[derive(Serialize, Deserialize)]
struct Receipt {
    #[serde(default)]
    owner: String,
    day: i64,
    nonce: u64,
    digest: [u8; 32],
}
impl Receipt {
    fn path(&self, folder: &Path) -> PathBuf {
        folder.join(format!(
            "WorkStash-auto-{}-{:016x}.tar.gz",
            self.day, self.nonce
        ))
    }
}
fn digest(path: &Path) -> Result<[u8; 32]> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        msg("error.archive_path")
    );
    let mut sha = Sha256::new();
    let mut file = fs::File::open(path)?;
    let mut buf = [0; 32 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => sha.update(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(sha.finalize().into())
}
fn verify(path: &Path, expected: Option<[u8; 32]>) -> Result<[u8; 32]> {
    let hash = digest(path)?;
    ensure!(expected.is_none_or(|h| h == hash), msg("bk.changed"));
    test_restore(path)?;
    Ok(hash)
}

pub fn test_restore(path: &Path) -> Result<()> {
    let scratch = tempfile::tempdir()?;
    crate::collections::restore_temp(path, scratch.path())?;
    Ok(())
}

pub fn check_manual(path: &Path) -> Result<String> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        msg("error.archive_path")
    );
    test_restore(path)?;
    verified_message(path)
}
fn retained(records: &[Receipt], owner: &str, p: Policy) -> BTreeSet<i64> {
    let mut weeks = BTreeSet::new();
    let mut months = BTreeSet::new();
    let mut keep = BTreeSet::new();
    for (i, r) in records
        .iter()
        .rev()
        .filter(|r| r.owner == owner)
        .enumerate()
    {
        let Ok(date) = time::OffsetDateTime::from_unix_timestamp(r.day.saturating_mul(86400))
        else {
            keep.insert(r.day);
            continue;
        };
        let (year, week, _) = date.to_iso_week_date();
        let w = weeks.len() < p.weekly && weeks.insert((year, week));
        let m = months.len() < p.monthly && months.insert((date.year(), date.month()));
        if i < p.daily.max(1) || w || m {
            keep.insert(r.day);
        }
    }
    keep
}

fn backup_owner(db: &rusqlite::Connection) -> Result<String> {
    let owner: String = db.query_row("SELECT owner FROM backup_identity WHERE id=1", [], |r| {
        r.get(0)
    })?;
    ensure!(owner.len() == 32, msg("error.library_changed"));
    Ok(owner)
}

fn process(
    source: &LibrarySource,
    folder: &Path,
    p: Policy,
    index: &Path,
    day: i64,
    check_only: bool,
) -> Result<String> {
    ensure!(
        folder.is_dir() && !folder.canonicalize()?.starts_with(&source.root),
        msg("error.backup_location")
    );
    let lib = source.reopen()?;
    let owner = backup_owner(&lib.db)?;
    let guard = fs::File::open(folder)?;
    guard.try_lock().context(msg("error.backup_busy"))?;
    let mut records: Vec<Receipt> = if index.try_exists()? {
        serde_json::from_slice(&fs::read(index)?)?
    } else {
        vec![]
    };
    records.sort_by_key(|r| r.day);
    let owned = || records.iter().rev().filter(|r| r.owner == owner);
    let latest = owned().next();
    let clock_back = !check_only && latest.is_some_and(|r| r.day > day);
    let existing = if check_only {
        Some(latest.context(msg("bk.none"))?)
    } else {
        owned().find(|r| r.day == day && r.path(folder).is_file())
    };
    let path = if let Some(r) = existing {
        let path = r.path(folder);
        verify(&path, Some(r.digest))?;
        source.verify()?;
        path
    } else {
        let mut r = Receipt {
            owner: owner.clone(),
            day,
            nonce: rand::random(),
            digest: [0; 32],
        };
        let path = r.path(folder);
        lib.write_archive(&path, false)?;
        r.digest = verify(&path, None)?;
        source.verify()?;
        records.push(r);
        records.sort_by_key(|r| r.day);
        write_atomic(index, &serde_json::to_vec(&records)?)?;
        // A future receipt would evict the archive just created after a clock correction.
        if !clock_back {
            let keep = retained(&records, &owner, p);
            let mut saved = vec![];
            for r in records {
                let file = r.path(folder);
                if r.owner != owner || keep.contains(&r.day) {
                    saved.push(r);
                    continue;
                }
                if !file.try_exists()? {
                    continue;
                }
                ensure!(digest(&file)? == r.digest, msg("bk.changed"));
                source.verify()?;
                fs::remove_file(file)?;
            }
            write_atomic(index, &serde_json::to_vec(&saved)?)?;
        }
        path
    };
    let mut status = verified_message(&path)?;
    if clock_back {
        status.push(' ');
        status.push_str(msg("bk.clock"));
    }
    Ok(status)
}

fn verified_message(path: &Path) -> Result<String> {
    Ok(msg_fmt(
        "bk.ok",
        &[
            (
                "size",
                &format!("{:.2}", path.metadata()?.len() as f64 / 1048576.),
            ),
            ("path", &path.display().to_string()),
        ],
    ))
}
pub fn start(app: &mut App, ctx: &egui::Context, check_only: bool) {
    if app.export_job.is_some() || !app.flush_draft_now() {
        return;
    }
    let Some(lib) = &app.library else { return };
    let source = lib.source.clone();
    let root = lib.root.clone();
    let Some(folder) = app.desk.settings.backups.get(&root).cloned() else {
        return;
    };
    let Some(config) = config_file() else {
        app.status = msg("error.config").into();
        return;
    };
    let id = Sha256::digest(serde_json::to_vec(&(&root, &folder)).unwrap_or_default());
    // Older builds interpret every receipt in their index as belonging to the current path.
    let index = config.with_file_name(format!(
        "backups-v2-{}.json",
        data_encoding::HEXLOWER.encode(&id)
    ));
    let policy = *app.desk.settings.retention.entry(root.clone()).or_default();
    let notify = app.desk.settings.notifications;
    let (tx, rx) = mpsc::channel();
    app.export_job = Some(rx);
    let day = unix_now() / 86400;
    app.manager.backup = Some(if check_only {
        BackupJob::Check
    } else {
        BackupJob::Daily(day)
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = process(&source, &folder, policy, &index, day, check_only);
        let k = if result.is_err() {
            "bk.error"
        } else {
            "bk.verified"
        };
        if let Ok(lib) = source.reopen() {
            let _ = crate::projects::record(&lib.db, k, None);
        }
        if notify {
            desktop::notify(msg(k));
        }
        let _ = tx.send(result.context(msg("bk.error")));
        ctx.request_repaint();
    });
}
pub fn options(app: &mut App, root: &Path, ui: &mut egui::Ui) {
    let lang = app.lang();
    let p = app.desk.settings.retention.entry(root.into()).or_default();
    ui.weak(tr(lang, "bk.note"));
    ui.add(egui::Slider::new(&mut p.daily, 1..=90).text(tr(lang, "bk.daily")));
    ui.add(egui::Slider::new(&mut p.weekly, 0..=52).text(tr(lang, "bk.weekly")));
    ui.add(egui::Slider::new(&mut p.monthly, 0..=36).text(tr(lang, "bk.monthly")));
    if ui.button(tr(lang, "bk.test")).clicked() {
        start(app, ui.ctx(), true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Library;
    #[test]
    fn backup_digest_includes_partial_final_buffer() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let data = vec![0x5a; 65_537];
        fs::write(file.path(), &data)?;
        let expected: [u8; 32] = Sha256::digest(&data).into();
        assert_eq!(digest(file.path())?, expected);
        Ok(())
    }

    #[test]
    fn manual_check_preserves_existing_backup_on_failed_restore() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let lib = Library::open(tmp.path())?;
        let path = tmp.path().join("manual.tar.gz");
        lib.backup_to_archive(&path)?;
        let original = fs::read(&path)?;
        check_manual(&path)?;

        // The SQLite snapshot can be written, but restore must catch the orphaned reference.
        lib.db
            .execute_batch("PRAGMA foreign_keys = OFF; INSERT INTO pinned(entry) VALUES (999);")?;
        assert!(lib.backup_to_archive(&path).is_err());
        assert_eq!(fs::read(&path)?, original);
        check_manual(&path)?;
        fs::write(&path, &original[..original.len() - 1])?;
        assert!(check_manual(&path).is_err());
        assert_eq!(fs::read(&path)?, original[..original.len() - 1]);
        Ok(())
    }

    #[test]
    fn reversed_clock_keeps_the_fresh_archive_until_rotation_can_resume() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = Library::open(tmp.path())?.source;
        let folder = tmp.path().join("auto");
        fs::create_dir(&folder)?;
        let policy = Policy {
            daily: 1,
            weekly: 0,
            monthly: 0,
        };
        let index = tmp.path().join("records");
        let run = |day| process(&root, &folder, policy, &index, day, false);

        run(20002)?;
        let status = run(20001)?;
        assert!(status.contains(msg("bk.clock")));
        let records: Vec<Receipt> = serde_json::from_slice(&fs::read(&index)?)?;
        assert_eq!(
            records.iter().map(|r| r.day).collect::<Vec<_>>(),
            [20001, 20002]
        );
        for r in &records {
            verify(&r.path(&folder), Some(r.digest))?;
        }
        let before = fs::read(&index)?;
        run(20001)?;
        assert_eq!(fs::read(&index)?, before);
        assert_eq!(fs::read_dir(&folder)?.count(), 2);

        run(20003)?;
        let records: Vec<Receipt> = serde_json::from_slice(&fs::read(&index)?)?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].day, 20003);
        assert_eq!(fs::read_dir(&folder)?.count(), 1);
        verify(&records[0].path(&folder), Some(records[0].digest))?;
        Ok(())
    }

    #[test]
    fn keeps_calendar_buckets() {
        let records: Vec<_> = (20000..20130)
            .map(|day| Receipt {
                owner: "test".into(),
                day,
                nonce: day as u64,
                digest: [0; 32],
            })
            .collect();
        let kept = retained(&records, "test", Policy::default());
        assert!((20123..20130).all(|d| kept.contains(&d)));
        assert!((9..=14).contains(&kept.len()));
        assert!(!kept.contains(&20000));
    }
    #[test]
    fn never_prune_manual_or_modified_copies() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = Library::open(tmp.path())?.source;
        let f = tmp.path().join("auto");
        fs::create_dir(&f)?;
        let manual = f.join("WorkStash-auto-0-0000000000000000.tar.gz");
        fs::write(&manual, "manual")?;
        let p = Policy {
            daily: 1,
            weekly: 0,
            monthly: 0,
        };
        let index = tmp.path().join("records");
        let run = |day, check| process(&root, &f, p, &index, day, check);
        run(1, false)?;
        run(2, false)?;
        run(2, true)?;
        assert_eq!(fs::read_dir(&f)?.count(), 2);
        let records: Vec<Receipt> = serde_json::from_slice(&fs::read(&index)?)?;
        let file = records[0].path(&f);
        let mut data = fs::read(&file)?;
        data.pop();
        fs::write(&file, data)?;
        assert!(verify(&file, None).is_err());
        assert!(run(2, true).is_err());
        assert!(run(3, false).is_err());
        assert!(file.exists() && manual.exists());
        Ok(())
    }

    #[test]
    fn schema_ten_upgrade_assigns_a_stable_owner_without_adopting_old_archives() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut original = Library::open(tmp.path())?;
        let id = original.save_text(None, 1, crate::model::EntryKind::Note, "A", "before", &[])?;
        original.db.execute_batch(
            "DROP TABLE backup_identity; DROP TABLE damaged_snapshots; PRAGMA user_version=10;",
        )?;
        drop(original);
        let upgraded = Library::open(tmp.path())?;
        assert_eq!(upgraded.entry_detail(id)?.unwrap().body, "before");
        let owner = backup_owner(&upgraded.db)?;
        drop(upgraded);
        let reopened = Library::open(tmp.path())?;
        assert_eq!(backup_owner(&reopened.db)?, owner);
        let legacy: Receipt = serde_json::from_value(serde_json::json!({
            "day": 1, "nonce": 42, "digest": vec![0u8;32]
        }))?;
        assert!(legacy.owner.is_empty());
        assert!(retained(&[legacy], &owner, Policy::default()).is_empty());
        reopened.backup_to_archive(&tmp.path().join("upgraded.tar.gz"))?;
        Ok(())
    }

    #[test]
    fn reopened_path_does_not_reuse_or_prune_another_catalogs_archives() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let folder = tmp.path().join("auto");
        fs::create_dir(&folder)?;
        let index = tmp.path().join("index");
        let policy = Policy {
            daily: 1,
            weekly: 0,
            monthly: 0,
        };
        let run =
            |lib: &Library, day, check| process(&lib.source, &folder, policy, &index, day, check);
        let history =
            || -> Result<Vec<Receipt>> { Ok(serde_json::from_slice(&fs::read(&index)?)?) };
        let mut a = Library::open(tmp.path())?;
        a.save_text(None, 1, crate::model::EntryKind::Note, "A", "first", &[])?;
        run(&a, 1, false)?;
        let first = history()?.remove(0);
        let archive = first.path(&folder);
        let root = a.root.clone();
        drop(a);
        fs::rename(root, tmp.path().join("moved"))?;

        let mut b = Library::open(tmp.path())?;
        b.save_text(None, 1, crate::model::EntryKind::Note, "B", "second", &[])?;
        assert!(run(&b, 1, true).is_err());
        run(&b, 1, false)?;
        let entries = history()?;
        assert_eq!(entries.len(), 2);
        assert_ne!(entries[1].owner, first.owner);
        let second = entries[1].path(&folder);
        let copy = crate::collections::restore_temp(&second, tmp.path())?;
        let copy = Library::open(copy.path())?;
        assert_eq!(copy.entry_summaries()?[0].title, "B");
        assert_ne!(backup_owner(&copy.db)?, entries[1].owner);
        drop(b);
        let b = Library::open(tmp.path())?;
        run(&b, 1, false)?;
        assert_eq!(history()?.len(), 2);
        run(&b, 2, false)?;
        assert!(!second.exists());
        verify(&archive, Some(first.digest))?;
        assert_eq!(history()?.len(), 2);
        Ok(())
    }

    #[test]
    fn missing_or_replaced_library_never_rotates_backups() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut lib = Library::open(temp.path())?;
        lib.save_text(None, 1, crate::model::EntryKind::Note, "saved", "keep", &[])?;
        let folder = temp.path().join("auto");
        fs::create_dir(&folder)?;
        let index = temp.path().join("index");
        let p = Policy {
            daily: 1,
            weekly: 0,
            monthly: 0,
        };
        let run = |day| process(&lib.source, &folder, p, &index, day, false);
        run(1)?;
        let original = fs::read(&index)?;
        let archive = serde_json::from_slice::<Vec<Receipt>>(&original)?[0].path(&folder);
        fs::rename(&lib.root, temp.path().join("moved"))?;
        assert!(run(2).is_err());
        assert!(!lib.root.exists());
        let replacement = Library::open(temp.path())?;
        assert!(run(3).is_err());
        assert!(replacement.entry_summaries()?.is_empty());
        assert_eq!(fs::read(index)?, original);
        assert_eq!(fs::read_dir(&folder)?.count(), 1);
        test_restore(&archive)?;
        Ok(())
    }
}
