use crate::i18n::{msg, msg_fmt};
use crate::model::{
    Draft, DraftRecord, EntryDetail, EntryFields, EntryKind, EntryRevision, EntrySummary,
    JoplinAttachment, JoplinMeta, N8nProfile, SkillMeta, WorkflowCredential,
};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const SCHEMA_VERSION: i32 = 11;
pub const MAX_IMPORT_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_IMPORT_FILES: usize = 10_000;
pub const PREVIEW_LIMIT: usize = 64 * 1024;
const WORKFLOW_JSON_LIMIT: u64 = 32 * 1024 * 1024;
pub const MAX_WORKFLOW_REVISIONS: usize = 30;
const MAX_TABLE_REVISIONS: usize = 3;

pub enum SnapshotChange {
    New,
    Same,
    Updated(String),
}
#[derive(Clone, PartialEq, Eq)]
pub struct LibrarySource {
    pub root: PathBuf,
    catalog: (u64, u64),
    files: (u64, u64),
}

impl LibrarySource {
    pub fn capture(root: &Path) -> Result<Self> {
        let catalog = fs::symlink_metadata(root.join("catalog.sqlite3"))?;
        let files = fs::symlink_metadata(root.join("files"))?;
        ensure!(
            catalog.is_file() && files.is_dir(),
            msg("error.library_changed")
        );
        Ok(Self {
            root: root.into(),
            catalog: (catalog.dev(), catalog.ino()),
            files: (files.dev(), files.ino()),
        })
    }

    pub fn verify(&self) -> Result<()> {
        ensure!(
            *self == Self::capture(&self.root)?,
            msg("error.library_changed")
        );
        Ok(())
    }

    pub fn reopen(&self) -> Result<Library> {
        self.verify()?;
        let db = Connection::open_with_flags(
            self.root.join("catalog.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        self.verify()?;
        Library::initialize(db, self.clone(), false)
    }
}

pub struct Library {
    pub source: LibrarySource,
    pub workflow_limit: usize,
    pub root: PathBuf,
    pub db: Connection,
}

// Check the common schema of existing catalogs before migrations can create missing tables.
fn is_catalog(path: &Path) -> rusqlite::Result<bool> {
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tables: i64 = db.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE type='table'
         AND name IN ('sections','entries','drafts')",
        [],
        |r| r.get(0),
    )?;
    if tables != 3 {
        return Ok(false);
    }
    db.prepare("SELECT id,section,kind,title,body,asset,source,token FROM entries LIMIT 0")?;
    db.prepare("SELECT slot,section,kind,title,body FROM drafts LIMIT 0")?;
    let mut inbox = db.prepare("SELECT name FROM sections WHERE id=1")?;
    inbox.exists([])
}

impl Library {
    pub fn open(parent: &Path) -> Result<Self> {
        ensure!(parent.is_dir(), msg("error.folder"));
        let root = parent.canonicalize()?.join("WorkStash.library");
        let catalog = root.join("catalog.sqlite3");
        if catalog.try_exists()? {
            ensure!(
                is_catalog(&catalog).context(msg("error.catalog"))?,
                msg("error.catalog")
            );
        }
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(root.join("files"))?;
        let db = Connection::open(catalog)?;
        Self::initialize(db, LibrarySource::capture(&root)?, true)
    }

    fn initialize(mut db: Connection, source: LibrarySource, migrate_schema: bool) -> Result<Self> {
        let root = source.root.clone();
        db.busy_timeout(Duration::from_secs(5))?;
        let version: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(version <= SCHEMA_VERSION, msg("error.newer_schema"));
        db.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )?;
        if migrate_schema {
            migrate(&mut db, &root, version)?;
        } else {
            ensure!(version == SCHEMA_VERSION, msg("error.library_changed"));
        }
        Ok(Self {
            source,
            root,
            db,
            workflow_limit: MAX_WORKFLOW_REVISIONS,
        })
    }

    // Linux directory locks coordinate all library connections, including other processes.
    pub fn asset_write_guard(&self) -> Result<fs::File> {
        self.source.verify()?;
        let files = fs::File::open(self.root.join("files"))?;
        files.try_lock_shared().context(msg("error.backup_busy"))?;
        Ok(files)
    }

    pub fn sections(&self) -> Result<Vec<(i64, String)>> {
        let mut stmt = self
            .db
            .prepare("SELECT id, name FROM sections ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    #[cfg(test)]
    pub fn add_section(&self, name: &str) -> Result<i64> {
        let name = name.trim();
        ensure!(!name.is_empty(), msg("error.section_name"));
        self.db
            .execute("INSERT INTO sections(name) VALUES(?)", [name])
            .context(msg("error.section_create"))?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn delete_section(&mut self, id: i64, trash_entries: bool) -> Result<()> {
        ensure!(id != 1, msg("error.delete_inbox"));
        let tx = self.db.transaction()?;
        let entry_ids: Vec<i64> = {
            let mut stmt = tx.prepare("SELECT id FROM entries WHERE section = ?")?;
            let rows = stmt.query_map([id], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        move_entries_tx(&tx, &entry_ids, 1)?;
        if trash_entries {
            trash_tx(&tx, &entry_ids)?;
        }
        crate::workspace::promote_children(&tx, id)?;
        let affected = tx.execute("DELETE FROM sections WHERE id = ?", [id])?;
        ensure!(affected == 1, msg("error.section_missing"));
        tx.execute("UPDATE drafts SET section = 1 WHERE section = ?", [id])?;
        tx.commit()?;

        Ok(())
    }

    pub fn trash_entries(&mut self, ids: &[i64]) -> Result<()> {
        let tx = self.db.transaction()?;
        trash_tx(&tx, ids)?;
        Ok(tx.commit()?)
    }

    pub fn trash(&self) -> Result<Vec<(i64, String)>> {
        let mut stmt = self.db.prepare(
            "SELECT id,title FROM entries WHERE trashed_at IS NOT NULL
             ORDER BY trashed_at DESC,id DESC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn restore(&self, id: i64) -> Result<()> {
        ensure!(
            self.db.execute(
                "UPDATE entries SET trashed_at=NULL WHERE id=? AND trashed_at IS NOT NULL",
                [id]
            )? == 1,
            msg("error.entry")
        );
        Ok(())
    }

    pub fn record_use(&self, id: i64) -> Result<i64> {
        Ok(self.db.query_row(
            "UPDATE entries SET last_used = (SELECT COALESCE(MAX(last_used),0)+1 FROM entries)
            WHERE id=? AND trashed_at IS NULL RETURNING last_used",
            [id],
            |r| r.get(0),
        )?)
    }

    pub fn add_secret(&self, id: i64, name: &str) -> Result<String> {
        let name = name.trim();
        ensure!(!name.is_empty(), msg("error.title"));
        let normalized = name.to_lowercase();
        ensure!(
            ![crate::i18n::Lang::En, crate::i18n::Lang::Ru]
                .iter()
                .any(|&lang| crate::i18n::tr(lang, "access.primary").to_lowercase() == normalized),
            msg("access.duplicate")
        );
        self.db
            .query_row(
                "INSERT INTO credential_secrets(entry_id,name)
             SELECT id,? FROM entries WHERE id=? AND kind='credential' AND trashed_at IS NULL
             ON CONFLICT(entry_id,name) DO NOTHING RETURNING token",
                params![name, id],
                |row| row.get(0),
            )
            .optional()?
            .context(msg("access.duplicate"))
    }

    pub fn remove_secret(&mut self, id: i64, token: &str) -> Result<Option<String>> {
        let tx = self.db.transaction()?;
        ensure!(
            tx.execute(
                "DELETE FROM credential_secrets WHERE entry_id=? AND token=?",
                params![id, token]
            )? == 1,
            msg("error.entry")
        );
        let slot = crate::keyring::detach(&tx, token)?;
        tx.commit()?;
        Ok(slot)
    }

    pub fn entry_summaries(&self) -> Result<Vec<EntrySummary>> {
        let mut tags_by_entry: HashMap<i64, Vec<String>> = HashMap::new();
        {
            let mut stmt = self
                .db
                .prepare("SELECT entry_id, tag FROM entry_tags JOIN entries ON entries.id=entry_id WHERE trashed_at IS NULL ORDER BY tag")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (entry_id, tag) = row?;
                tags_by_entry.entry(entry_id).or_default().push(tag);
            }
        }
        let mut stmt = self.db.prepare(
            "SELECT e.id, e.section, e.kind, e.title, e.asset, e.source, e.token,
                    f.entry IS NOT NULL, e.created_at, e.updated_at, e.last_used
             FROM entries e
             LEFT JOIN favorites f ON f.entry = e.id
             WHERE e.trashed_at IS NULL
             ORDER BY e.updated_at DESC, e.id DESC",
        )?;
        let rows = stmt.query_map([], row_to_summary)?;
        let mut out = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        for entry in &mut out {
            if let Some(tags) = tags_by_entry.remove(&entry.id) {
                entry.tags = tags;
            }
        }
        Ok(out)
    }

    pub fn all_tags(&self) -> Result<Vec<(String, usize)>> {
        let mut stmt = self.db.prepare(
            "SELECT tag, COUNT(*) AS cnt
             FROM entry_tags JOIN entries ON entries.id=entry_id WHERE trashed_at IS NULL
             GROUP BY tag
             ORDER BY cnt DESC, tag ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_entry_tags(&mut self, entry_id: i64, tags: &[String]) -> Result<()> {
        let clean = normalize_tags(tags);
        let tx = self.db.transaction()?;
        ensure!(
            tx.prepare("SELECT 1 FROM entries WHERE id = ?")?
                .exists([entry_id])?,
            msg("error.entry")
        );
        replace_entry_tags_tx(&tx, entry_id, &clean)?;
        let joined = clean.join(" ");
        for sql in [
            "UPDATE entries_fts SET tags = ? WHERE rowid = ?",
            "UPDATE entries_fts_trigram SET tags = ? WHERE rowid = ?",
        ] {
            ensure!(
                tx.execute(sql, params![&joined, entry_id])? == 1,
                msg("error.entry")
            );
        }
        tx.commit()?;
        Ok(())
    }

    pub fn entry_detail(&self, id: i64) -> Result<Option<EntryDetail>> {
        let row = self
            .db
            .query_row(
                "SELECT e.id, e.section, e.kind, e.title, e.asset, e.source, e.token,
                        f.entry IS NOT NULL, e.created_at, e.updated_at, e.last_used, e.body, e.fields, e.token || ':' || e.edit_version
                 FROM entries e
                 LEFT JOIN favorites f ON f.entry = e.id
                 WHERE e.id = ? AND e.trashed_at IS NULL",
                [id],
                |r| Ok((row_to_summary(r)?, r.get::<_, String>(11)?, r.get::<_, String>(12)?, r.get::<_, String>(13)?)),
            )
            .optional()?;
        let Some((mut summary, body, raw_fields, origin)) = row else {
            return Ok(None);
        };
        summary.tags = load_entry_tags(&self.db, id)?;
        let workflow_creds = if summary.kind == EntryKind::Workflow {
            let mut stmt = self.db.prepare(
                "SELECT cred_name, cred_type, cred_id
                 FROM workflow_credentials
                 WHERE entry_id = ?
                 ORDER BY cred_name, cred_type",
            )?;
            let rows = stmt.query_map([id], |r| {
                Ok(WorkflowCredential {
                    name: r.get(0)?,
                    cred_type: r.get(1)?,
                    cred_id: r.get(2)?,
                })
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        } else {
            Vec::new()
        };
        let joplin = if summary.kind == EntryKind::Joplin {
            self.load_joplin_meta(id, &body)?
        } else {
            None
        };
        let skill = if summary.kind == EntryKind::Skill {
            summary
                .asset
                .as_deref()
                .and_then(|rel| self.load_skill_meta(rel).ok())
        } else {
            None
        };
        let mut damaged_snapshots = Vec::new();
        let revisions = if matches!(summary.kind, EntryKind::Workflow | EntryKind::Table) {
            let mut stmt = self.db.prepare(
                "SELECT title,asset FROM damaged_snapshots WHERE entry_id=? ORDER BY created_at DESC"
            )?;
            damaged_snapshots = stmt
                .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            self.entry_revisions(id)?
        } else if crate::workspace::versioned(summary.kind) {
            self.history(id)?
        } else {
            Vec::new()
        };
        let secrets = if summary.kind == EntryKind::Credential {
            let mut stmt = self.db.prepare(
                "SELECT name,token FROM credential_secrets WHERE entry_id=? ORDER BY name",
            )?;
            let rows = stmt.query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        } else {
            Vec::new()
        };
        let mut fields: EntryFields = serde_json::from_str(&raw_fields)?;
        fields.joplin_batch = joplin.as_ref().map(|meta| meta.batch.clone());
        Ok(Some(EntryDetail {
            origin,
            related: self.related(id)?,
            fields,
            secrets,
            summary,
            body,
            workflow_creds,
            joplin,
            skill,
            revisions,
            damaged_snapshots,
        }))
    }

    pub fn entry_revisions(&self, entry_id: i64) -> Result<Vec<EntryRevision>> {
        let mut stmt = self.db.prepare(
            "SELECT id, title, diff_summary, created_at
             FROM entry_revisions
             WHERE entry_id = ?
             ORDER BY id DESC",
        )?;
        let rows = stmt.query_map([entry_id], |r| {
            Ok(EntryRevision {
                id: r.get(0)?,
                title: r.get(1)?,
                diff_summary: r.get(2)?,
                created_at: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn rollback_revision(&mut self, entry_id: i64, revision_id: i64) -> Result<&'static str> {
        let _guard = self.asset_write_guard()?;
        let tx = self.db.transaction()?;
        let current: Option<(String, String, String, Option<String>, i64)> = tx
            .query_row(
                "SELECT kind, title, body, asset, updated_at FROM entries WHERE id = ?",
                [entry_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((kind_str, cur_title, cur_body, cur_asset, cur_updated)) = current else {
            bail!(msg("error.entry"));
        };
        let kind = EntryKind::from_db_str(&kind_str);
        let rev: Option<(String, String, String)> = tx
            .query_row(
                "SELECT title, body, asset FROM entry_revisions WHERE id = ? AND entry_id = ?",
                params![revision_id, entry_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((rev_title, rev_body, rev_asset)) = rev else {
            bail!(msg("error.revision"));
        };
        let value = read_snapshot(&self.root, &rev_asset, kind)?.valid()?;
        let creds = if kind == EntryKind::Workflow {
            extract_workflow_credentials(&value)
        } else {
            Vec::new()
        };

        let outgoing = previous_snapshot(&self.root, cur_asset.as_deref(), kind)?;
        let now = unix_now();
        tx.execute(
            "DELETE FROM entry_revisions WHERE id = ? AND entry_id = ?",
            params![revision_id, entry_id],
        )?;
        let status = match outgoing {
            Some(Snapshot::Valid(_)) => {
                tx.execute(
                    "INSERT INTO entry_revisions(entry_id, title, body, asset, diff_summary, created_at)
                     VALUES(?, ?, ?, ?, ?, ?)",
                    params![
                        entry_id,
                        cur_title,
                        cur_body,
                        cur_asset,
                        msg("revision.before"),
                        cur_updated
                    ],
                )?;
                msg("status.rolled_back")
            }
            Some(Snapshot::Damaged(_)) => {
                // Preserve the bytes in place without offering a broken rollback target.
                tx.execute(
                    "INSERT INTO damaged_snapshots(entry_id,title,body,asset,created_at)
                     VALUES(?,?,?,?,?)",
                    params![entry_id, cur_title, cur_body, cur_asset, cur_updated],
                )?;
                msg("snapshot.salvaged")
            }
            None => msg("snapshot.repaired"),
        };
        tx.execute(
            "UPDATE entries SET title = ?, body = ?, asset = ?, updated_at = ? WHERE id = ?",
            params![&rev_title, &rev_body, &rev_asset, now, entry_id],
        )?;
        replace_workflow_credentials(&tx, entry_id, &creds)?;
        let tags = load_entry_tags(&tx, entry_id)?;
        upsert_fts_row(&tx, entry_id, &rev_title, &rev_body, &tags)?;
        let pruned = prune_revisions_tx(&tx, entry_id, revision_limit(kind, self.workflow_limit))?;
        tx.commit()?;

        for asset in pruned {
            remove_owned_asset_dir(&self.root, &asset);
        }
        Ok(status)
    }

    pub fn backup_to_archive(&self, dest: &Path) -> Result<()> {
        self.write_archive(dest, true)
    }
    pub fn write_archive(&self, dest: &Path, overwrite: bool) -> Result<()> {
        let parent = dest.parent().context(msg("error.destination"))?;
        ensure!(parent.is_dir(), msg("error.folder"));
        let parent_real = parent.canonicalize()?;
        ensure!(
            !parent_real.starts_with(&self.root),
            msg("error.backup_location")
        );
        self.source.verify()?;
        let guard = fs::File::open(self.root.join("files"))?;
        guard.try_lock().context(msg("error.files_busy"))?;
        let staging = tempfile::tempdir()?;
        let db_copy = staging.path().join("catalog.sqlite3");
        let db_copy_str = db_copy
            .to_str()
            .context(msg("error.temp_path"))?
            .replace('\'', "''");
        self.db
            .execute_batch(&format!("VACUUM INTO '{db_copy_str}';"))?;

        // Validate the actual snapshot, including historical revisions and JEX attachments.
        let copy =
            Connection::open_with_flags(&db_copy, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        validate_assets(&copy, &self.root)?;
        let tmp_archive = tempfile::NamedTempFile::new_in(&parent_real)?;
        {
            let gz = flate2::write::GzEncoder::new(
                tmp_archive.as_file(),
                flate2::Compression::default(),
            );
            let mut tar = tar::Builder::new(gz);
            tar.append_dir("WorkStash.library", &self.root)?;
            tar.append_path_with_name(&db_copy, "WorkStash.library/catalog.sqlite3")?;
            let files_dir = self.root.join("files");
            tar.append_dir("WorkStash.library/files", &files_dir)?;
            append_dir_to_tar(&mut tar, &files_dir, &self.root)?;
            let gz = tar.into_inner()?;
            gz.finish()?;
            tmp_archive.as_file().flush()?;
        }
        drop(guard);
        if overwrite {
            // Keep the previous manual backup until the new archive passes a test restore.
            crate::backups::test_restore(tmp_archive.path()).context(msg("bk.error"))?;
            self.source.verify()?;
            tmp_archive.persist(dest)?;
        } else {
            self.source.verify()?;
            tmp_archive.persist_noclobber(dest)?;
        }
        Ok(())
    }

    fn export_markdown(&self, id: i64, dest: &Path, text: &str) -> Result<()> {
        use base64::{engine::general_purpose::STANDARD, write::EncoderWriter};
        let mut file =
            tempfile::NamedTempFile::new_in(dest.parent().context(msg("error.destination"))?)?;
        let mut images = self
            .db
            .prepare("SELECT data FROM note_images WHERE entry=? AND key=?")?;
        let mut rest = text;
        let mut written = text.len() as u64;
        for (start, prefix) in text.match_indices("](workstash-image:") {
            let tail = &text[start + prefix.len()..];
            let Some(key) = tail
                .get(..32)
                .filter(|_| tail.as_bytes().get(32) == Some(&b')'))
            else {
                continue;
            };
            if !key.bytes().all(|v| v.is_ascii_hexdigit()) {
                continue;
            }
            let Some(bytes) = images
                .query_row(params![id, key], |r| r.get::<_, Vec<u8>>(0))
                .optional()?
            else {
                continue;
            };
            written += (bytes.len() as u64).div_ceil(3) * 4;
            ensure!(written <= MAX_IMPORT_BYTES, msg("rich.export_limit"));
            file.write_all(&text.as_bytes()[text.len() - rest.len()..start])?;
            file.write_all(b"](data:image/png;base64,")?;
            let mut writer = EncoderWriter::new(&mut file, &STANDARD);
            writer.write_all(&bytes)?;
            writer.finish()?;
            rest = &tail[32..];
        }
        file.write_all(rest.as_bytes())?;
        file.persist(dest)?;
        Ok(())
    }

    pub fn export_entry_file(&self, id: i64, dest: &Path) -> Result<()> {
        let parent = dest.parent().context(msg("error.destination"))?;
        ensure!(parent.is_dir(), msg("error.folder"));
        let parent_real = parent.canonicalize()?;
        ensure!(
            !parent_real.starts_with(&self.root),
            msg("error.external_folder")
        );
        let row: Option<(String, Option<String>)> = self
            .db
            .query_row("SELECT kind, asset FROM entries WHERE id = ?", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let Some((kind_str, asset)) = row else {
            bail!(msg("error.entry"));
        };
        let kind = EntryKind::from_db_str(&kind_str);
        if matches!(
            kind,
            EntryKind::Note
                | EntryKind::Prompt
                | EntryKind::Joplin
                | EntryKind::Skill
                | EntryKind::Snippet
        ) {
            let text = self.full_entry_text(id)?.context(msg("error.text"))?;
            if text.contains("](workstash-image:") {
                self.export_markdown(id, dest, &text)?;
            } else {
                crate::app::write_atomic(dest, text.as_bytes())?;
            }
        } else if let Some(rel) = asset {
            let src = asset_path(&self.root, &rel)?;
            ensure!(src.is_file(), msg("error.single_file"));
            let mut tmp = tempfile::NamedTempFile::new_in(&parent_real)?;
            let mut reader = fs::File::open(&src)?;
            std::io::copy(&mut reader, &mut tmp)?;
            tmp.persist(dest)?;
        } else {
            bail!(msg("error.no_file"));
        }
        Ok(())
    }

    fn load_skill_meta(&self, relative: &str) -> Result<SkillMeta> {
        let dir = asset_path(&self.root, relative)?;
        let skill_md = dir.join("SKILL.md");
        let (name, description) = if skill_md.is_file() {
            let mut raw = Vec::new();
            fs::File::open(&skill_md)?
                .take(PREVIEW_LIMIT as u64)
                .read_to_end(&mut raw)?;
            parse_skill_frontmatter(&String::from_utf8_lossy(&raw))
        } else {
            (None, None)
        };
        let mut files = Vec::new();
        collect_skill_files(&dir, &dir, &mut files, 200);
        files.sort();
        Ok(SkillMeta {
            name,
            description,
            files,
        })
    }

    pub fn export_skill(&self, id: i64, target_parent: &Path) -> Result<PathBuf> {
        ensure!(target_parent.is_dir(), msg("error.folder"));
        let target_real = target_parent.canonicalize()?;
        ensure!(
            !target_real.starts_with(&self.root),
            msg("error.external_folder")
        );
        let row: Option<(String, Option<String>)> = self
            .db
            .query_row("SELECT kind, asset FROM entries WHERE id = ?", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let Some((kind_str, Some(rel))) = row else {
            bail!(msg("error.skill"));
        };
        ensure!(
            EntryKind::from_db_str(&kind_str) == EntryKind::Skill,
            msg("error.not_skill")
        );
        let src_dir = asset_path(&self.root, &rel)?;
        let folder_name = src_dir.file_name().context(msg("error.skill_name"))?;
        let dest = target_real.join(folder_name);
        ensure!(
            !dest.exists() && fs::symlink_metadata(&dest).is_err(),
            msg_fmt(
                "error.skill_exists",
                &[("name", &folder_name.to_string_lossy())]
            )
        );
        let mut total_bytes = 0u64;
        let mut total_files = 0usize;
        validate_source_tree(&src_dir, &mut total_bytes, &mut total_files)?;
        copy_item(&src_dir, &dest)?;
        Ok(dest)
    }

    pub fn full_entry_text(&self, id: i64) -> Result<Option<String>> {
        let row = self
            .db
            .query_row(
                "SELECT kind, asset, CASE WHEN kind='bookmark' THEN json_extract(fields,'$.url') ELSE body END FROM entries WHERE id = ? AND trashed_at IS NULL",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((kind_str, asset, body)) = row else {
            return Ok(None);
        };
        let kind = EntryKind::from_db_str(&kind_str);
        if let Some(rel) = asset {
            let disk_path = match kind {
                EntryKind::Document => Some(asset_path(&self.root, &rel)?),
                EntryKind::Skill => Some(asset_path(&self.root, &rel)?.join("SKILL.md")),
                _ => None,
            };
            if let Some(path) = disk_path {
                if path.is_file() {
                    let bytes = fs::read(&path)?;
                    return Ok(Some(String::from_utf8_lossy(&bytes).into_owned()));
                }
            }
        }
        Ok(Some(body))
    }

    pub fn is_preview_truncated(&self, summary: &EntrySummary) -> bool {
        let Some(rel) = summary.asset.as_deref() else {
            return false;
        };
        let Ok(base) = asset_path(&self.root, rel) else {
            return false;
        };
        let target = match summary.kind {
            EntryKind::Document => base,
            EntryKind::Skill => base.join("SKILL.md"),
            _ => return false,
        };
        fs::metadata(target).is_ok_and(|m| m.len() > PREVIEW_LIMIT as u64)
    }

    pub fn search_ids(&self, query: &str) -> Result<HashSet<i64>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(HashSet::new());
        }
        let mut matched = HashSet::new();

        // FTS5 unicode61 prefix search across title, body, and tags.
        if let Some(fts_query) = build_fts_query(query) {
            let mut stmt = self
                .db
                .prepare("SELECT rowid FROM entries_fts WHERE entries_fts MATCH ?")?;
            let rows = stmt.query_map([fts_query], |r| r.get::<_, i64>(0))?;
            for id in rows {
                matched.insert(id?);
            }
        }

        // FTS5 trigram substring search (case-insensitive for Cyrillic & punctuation, >= 3 chars).
        if query.chars().count() >= 3 {
            let trigram_query = format!("\"{}\"", query.replace('"', "\"\""));
            let mut stmt = self.db.prepare(
                "SELECT rowid FROM entries_fts_trigram WHERE entries_fts_trigram MATCH ?",
            )?;
            let rows = stmt.query_map([trigram_query], |r| r.get::<_, i64>(0))?;
            for id in rows {
                matched.insert(id?);
            }
        } else {
            // Short 1-2 char substring match on titles (Unicode case-insensitive without scanning bodies).
            let lower = query.to_lowercase();
            let mut stmt = self.db.prepare("SELECT id, title FROM entries")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, title) = row?;
                if title.to_lowercase().contains(&lower) {
                    matched.insert(id);
                }
            }
        }

        // Localized kind labels (both English and Russian).
        let lower = query.to_lowercase();
        for kind in EntryKind::ALL {
            if kind.as_db_str().contains(&lower)
                || kind.display_name().to_lowercase().contains(&lower)
                || kind.tab_name().to_lowercase().contains(&lower)
                || kind
                    .label(crate::i18n::Lang::En)
                    .to_lowercase()
                    .contains(&lower)
                || kind
                    .tab_label(crate::i18n::Lang::En)
                    .to_lowercase()
                    .contains(&lower)
            {
                let mut stmt = self.db.prepare("SELECT id FROM entries WHERE kind = ?")?;
                let rows = stmt.query_map([kind.as_db_str()], |r| r.get::<_, i64>(0))?;
                for id in rows {
                    matched.insert(id?);
                }
            }
        }

        let mut hidden = self
            .db
            .prepare("SELECT id FROM entries WHERE trashed_at IS NOT NULL")?;
        for id in hidden.query_map([], |r| r.get::<_, i64>(0))? {
            matched.remove(&id?);
        }
        Ok(matched)
    }

    pub fn workflows_for_credential(&self, cred_name: &str) -> Result<Vec<(i64, i64, String)>> {
        let mut stmt = self.db.prepare(
            "SELECT DISTINCT e.id, e.section, e.title
             FROM workflow_credentials wc
             JOIN entries e ON e.id = wc.entry_id
             WHERE wc.cred_name = ? AND e.trashed_at IS NULL
             ORDER BY e.title",
        )?;
        let rows = stmt.query_map([cred_name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn joplin_target_entry(&self, batch: &str, item_id: &str) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row(
                "SELECT entry_id FROM joplin_items WHERE item = ?2 AND kind = 1 AND entry_id IN (SELECT id FROM entries WHERE trashed_at IS NULL) ORDER BY batch=?1 DESC, rowid DESC LIMIT 1",
                params![batch, item_id.to_ascii_lowercase()],
                |r| r.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten())
    }

    pub fn joplin_attachment(
        &self,
        batch: &str,
        item_id: &str,
    ) -> Result<Option<(PathBuf, String)>> {
        let row = self
            .db
            .query_row(
                "SELECT asset, title, props FROM joplin_items WHERE batch = ? AND item = ? AND kind = 4",
                params![batch, item_id.to_ascii_lowercase()],
                |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
            )
            .optional()?;
        let Some((Some(relative), title, raw_props)) = row else {
            return Ok(None);
        };
        let path = asset_path(&self.root, &relative)?;
        let filename = joplin_attachment_filename(&title, &raw_props);
        Ok(Some((path, filename)))
    }

    fn load_joplin_meta(&self, entry_id: i64, body: &str) -> Result<Option<JoplinMeta>> {
        let row = self
            .db
            .query_row(
                "SELECT j.batch,j.props FROM joplin_items j JOIN entries e ON e.id=j.entry_id
                 WHERE j.entry_id=? ORDER BY (e.source='joplin:' || j.batch || ':' || j.item) DESC,j.rowid DESC LIMIT 1",
                [entry_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        let Some((batch, raw_props)) = row else {
            return Ok(None);
        };
        let parsed: serde_json::Map<String, Value> =
            serde_json::from_str(&raw_props).unwrap_or_default();
        let str_prop = |k: &str| -> String {
            match parsed.get(k) {
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.to_string(),
                None => String::new(),
            }
        };
        let is_todo = str_prop("is_todo") == "1";
        let todo_completed = {
            let v = str_prop("todo_completed");
            !v.is_empty() && v != "0"
        };
        let is_html = str_prop("markup_language") == "2";
        let is_encrypted = str_prop("is_locked") == "1" || str_prop("encryption_applied") == "1";

        let mut props: Vec<(String, String)> = parsed
            .iter()
            .filter_map(|(k, v)| {
                let text = match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                (!text.is_empty()).then(|| (k.clone(), text))
            })
            .collect();
        props.sort_by(|a, b| a.0.cmp(&b.0));

        // Find referenced `:/<32hex>` resources in the note body.
        let referenced = crate::joplin::referenced_ids(body);
        let mut attachments = Vec::new();
        if !referenced.is_empty() {
            let mut stmt = self.db.prepare(
                "SELECT item, title, props, asset
                 FROM joplin_items
                 WHERE batch = ? AND item = ? AND kind = 4",
            )?;
            for ref_id in referenced {
                if let Some(att) = stmt
                    .query_row(params![&batch, &ref_id], |r| {
                        let item_id: String = r.get(0)?;
                        let title: String = r.get(1)?;
                        let raw: String = r.get(2)?;
                        let asset: Option<String> = r.get(3)?;
                        let filename = joplin_attachment_filename(&title, &raw);
                        Ok(JoplinAttachment {
                            item_id,
                            filename,
                            asset,
                        })
                    })
                    .optional()?
                {
                    attachments.push(att);
                }
            }
        }

        Ok(Some(JoplinMeta {
            batch,
            is_todo,
            todo_completed,
            is_html,
            is_encrypted,
            props,
            attachments,
        }))
    }

    pub fn set_favorite(&self, id: i64, favorite: bool) -> Result<()> {
        if favorite {
            self.db
                .execute("INSERT OR IGNORE INTO favorites(entry) VALUES(?)", [id])?;
        } else {
            self.db
                .execute("DELETE FROM favorites WHERE entry = ?", [id])?;
        }
        Ok(())
    }

    pub fn move_entries(&mut self, ids: &[i64], section: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        move_entries_tx(&tx, ids, section)?;
        tx.commit()?;
        Ok(())
    }

    pub fn purge_trash(&mut self, ids: &[i64]) -> Result<Vec<String>> {
        let _guard = self.asset_write_guard()?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let _drafts = ids
            .iter()
            .map(|id| self.lock_draft(&format!("edit/{id}")))
            .collect::<Result<Vec<_>>>()?;
        let tx = self.db.transaction()?;
        {
            let mut check =
                tx.prepare("SELECT 1 FROM entries WHERE id=? AND trashed_at IS NOT NULL")?;
            for id in ids {
                ensure!(check.exists([id])?, msg("error.entry"));
            }
        }
        let cleanup = delete_entries_tx(&tx, ids)?;
        tx.commit()?;
        self.apply_delete_cleanup(&cleanup);
        Ok(cleanup.secret_tokens)
    }

    fn apply_delete_cleanup(&self, cleanup: &DeleteCleanup) {
        for &id in &cleanup.deleted_ids {
            crate::joplin::remove_html_preview(&self.root, id);
        }
        for rel in &cleanup.assets_to_remove {
            remove_owned_asset_dir(&self.root, rel);
        }
        for archive in &cleanup.orphan_archives {
            remove_owned_asset_dir(&self.root, archive);
        }
    }

    pub fn lock_draft(&self, slot: &str) -> Result<fs::File> {
        self.source.verify()?;
        let dir = self.root.join(".draft-locks");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        // Keep a stable inode across opens. The OS releases the lock even after a crash.
        let file = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(slot.replace('/', "-")))?;
        file.try_lock().context(msg("error.draft_busy"))?;
        Ok(file)
    }

    pub fn draft(&self, slot: &str) -> Result<Option<DraftRecord>> {
        Ok(self
            .db
            .query_row(
                "SELECT section, kind, title, body, tags, fields, origin FROM drafts WHERE slot = ?",
                [slot],
                |r| {
                    let raw: String = r.get(5)?;
                    Ok(DraftRecord {
                        origin:r.get(6)?,
                        fields: serde_json::from_str(&raw).map_err(|err| {
                            rusqlite::Error::FromSqlConversionFailure(
                                5,
                                rusqlite::types::Type::Text,
                                Box::new(err),
                            )
                        })?,
                        section: r.get(0)?,
                        kind: EntryKind::from_db_str(&r.get::<_, String>(1)?),
                        title: r.get(2)?,
                        body: r.get(3)?,
                        tags: r.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    fn ensure_draft_lock(&self, d: &Draft) -> Result<Option<fs::File>> {
        if d.lock.is_some() {
            return Ok(None);
        }
        self.lock_draft(&draft_slot(d.id, d.kind)).map(Some)
    }

    pub fn keep_draft(&self, d: &Draft) -> Result<()> {
        let _lock = self.ensure_draft_lock(d)?;
        self.db.execute(
            "INSERT OR REPLACE INTO drafts(slot, section, kind, title, body, tags,fields,origin) VALUES(?, ?, ?, ?, ?, ?, ?, ?)",
            params![draft_slot(d.id,d.kind),d.section,d.kind.as_db_str(),d.title,d.body,d.tags,serde_json::to_string(&d.fields)?,d.origin],
        )?;
        Ok(())
    }

    pub fn discard_draft(&self, slot: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute("DELETE FROM note_images WHERE slot=?", [slot])?;
        tx.execute("DELETE FROM drafts WHERE slot = ?", [slot])?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    pub fn save_text(
        &mut self,
        id: Option<i64>,
        section: i64,
        kind: EntryKind,
        title: &str,
        body: &str,
        tags: &[String],
    ) -> Result<i64> {
        let origin = id
            .map(|id| self.entry_detail(id))
            .transpose()?
            .flatten()
            .map(|e| e.origin);
        self.save_entry(&Draft {
            origin,
            lock: None,
            conflict: false,
            id,
            section,
            kind,
            title: title.into(),
            body: body.into(),
            tags: format_tags_input(tags),
            fields: EntryFields::default(),
            restored: false,
            dirty_since: None,
        })
    }

    pub fn duplicate_text(&mut self, id: i64) -> Result<i64> {
        let detail = self.entry_detail(id)?.context(msg("error.entry"))?;
        let e = detail.summary;
        ensure!(
            matches!(
                e.kind,
                EntryKind::Note | EntryKind::Prompt | EntryKind::Snippet | EntryKind::Bookmark
            ),
            msg("error.entry")
        );
        let tx = self.db.transaction()?;
        let title = format!("{} (2)", e.title);
        let mut body = detail.body;
        tx.execute("INSERT INTO entries(section,kind,title,body,fields,created_at,updated_at) VALUES(?1,?2,?3,'',?4,?5,?5)",params![e.section,e.kind.as_db_str(),title,serde_json::to_string(&detail.fields)?,unix_now()])?;
        let new = tx.last_insert_rowid();
        copy_images(&tx, id, new, &mut body)?;
        tx.execute("UPDATE entries SET body=? WHERE id=?", params![body, new])?;
        replace_entry_tags_tx(&tx, new, &e.tags)?;
        upsert_fts_row(&tx, new, &title, &detail.fields.search_text(&body), &e.tags)?;
        tx.commit()?;
        Ok(new)
    }

    pub fn save_entry(&mut self, draft: &Draft) -> Result<i64> {
        self.save_entry_inner(draft, false)
    }

    pub fn save_conflict_copy(&mut self, draft: &Draft) -> Result<i64> {
        ensure!(draft.id.is_some() && draft.conflict, msg("error.entry"));
        self.save_entry_inner(draft, true)
    }

    fn save_entry_inner(&mut self, draft: &Draft, as_copy: bool) -> Result<i64> {
        let _lock = self.ensure_draft_lock(draft)?;
        let (id, section, kind) = (draft.id.filter(|_| !as_copy), draft.section, draft.kind);
        let title = draft.title.trim();
        let body = &draft.body;
        let mut fields = draft.fields.clone();
        let joplin_batch = fields.joplin_batch.take();
        crate::model::expiry(&fields.expires)?;
        if !fields.host.is_empty() || !fields.port.is_empty() {
            crate::equipment::endpoint(&fields)?;
        }
        if kind == EntryKind::Bookmark || !fields.url.trim().is_empty() {
            crate::model::web_url(&fields.url)?;
        }
        ensure!(!title.is_empty(), msg("error.title"));
        ensure!(kind.is_editable(), msg("error.read_only"));
        let mut clean_tags = parse_tags_input(&draft.tags);
        let now = unix_now();
        let tx = self.db.transaction()?;
        let saved = if let Some(id) = id {
            let current: Option<String> = tx
                .query_row(
                    "SELECT kind FROM entries WHERE id = ? AND trashed_at IS NULL
                     AND token || ':' || edit_version = ?",
                    params![id, draft.origin],
                    |r| r.get(0),
                )
                .optional()?;
            let current = current
                .map(|s| EntryKind::from_db_str(&s))
                .context(msg("error.edit_conflict"))?;
            let allowed = matches!(
                (current, kind),
                (
                    EntryKind::Note | EntryKind::Prompt,
                    EntryKind::Note | EntryKind::Prompt
                ) | (EntryKind::Credential, EntryKind::Credential)
                    | (EntryKind::Bookmark, EntryKind::Bookmark)
                    | (EntryKind::Snippet, EntryKind::Snippet)
                    | (EntryKind::Joplin, EntryKind::Joplin)
            );
            ensure!(allowed, msg("error.entry"));
            let previous = load_entry_tags(&tx, id)?;
            if draft.tags == format_tags_input(&previous) {
                clean_tags = previous;
            }
            if crate::workspace::versioned(kind) {
                crate::workspace::snapshot(&tx, id, title, body, false)?;
            }
            tx.execute(
                "UPDATE entries SET title = ?, body = ?, section = ?, kind = ?, updated_at = ?
                 WHERE id = ?",
                params![title, body, section, kind.as_db_str(), now, id],
            )?;
            id
        } else {
            tx.execute(
                "INSERT INTO entries(section, kind, title, body, created_at, updated_at)
                 VALUES(?, ?, ?, ?, ?, ?)",
                params![section, kind.as_db_str(), title, body, now, now],
            )?;
            tx.last_insert_rowid()
        };
        replace_entry_tags_tx(&tx, saved, &clean_tags)?;
        tx.execute(
            "UPDATE entries SET fields=? WHERE id=?",
            params![serde_json::to_string(&fields)?, saved],
        )?;
        if as_copy && kind == EntryKind::Joplin {
            copy_imported_note(&tx, draft, saved, joplin_batch.as_deref())?;
        }
        let mut body = std::borrow::Cow::Borrowed(body.as_str());
        if let Some(original) = draft
            .id
            .filter(|_| as_copy && body.contains("workstash-image:"))
        {
            copy_images(&tx, original, saved, body.to_mut())?;
            tx.execute("UPDATE entries SET body=? WHERE id=?", params![body, saved])?;
        }
        let indexed = fields.search_text(&body);
        upsert_fts_row(&tx, saved, title, &indexed, &clean_tags)?;
        let slot = draft_slot(draft.id, draft.kind);
        tx.execute(
            "UPDATE note_images SET entry=?,slot=NULL WHERE slot=? AND instr(?,key)>0",
            params![saved, slot, body],
        )?;
        tx.execute("DELETE FROM note_images WHERE slot=?", [&slot])?;
        tx.execute("DELETE FROM drafts WHERE slot = ?", [slot])?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn import(&mut self, section: i64, path: &Path) -> Result<()> {
        let _guard = self.asset_write_guard()?;
        let meta = fs::symlink_metadata(path)?;
        ensure!(!meta.is_symlink(), msg("error.symlink"));
        let source = path.canonicalize()?;
        ensure!(
            !self.root.starts_with(&source) && !source.starts_with(&self.root),
            msg("error.recursive")
        );
        // Validate tree before copying any bytes so symlinks or giant folders fail fast.
        let mut total_bytes = 0u64;
        let mut total_files = 0usize;
        validate_source_tree(&source, &mut total_bytes, &mut total_files)?;

        let name = source.file_name().context(msg("error.filename"))?;
        let files = self.root.join("files");
        let stage = tempfile::Builder::new()
            .prefix("item-")
            .tempdir_in(&files)?;
        let copy = stage.path().join(name);
        copy_item(&source, &copy)?;

        let mut title = name.to_string_lossy().into_owned();
        let mut body = String::new();
        let mut creds = Vec::new();
        let kind = if copy.is_dir() {
            if copy.join("SKILL.md").is_file() {
                body = preview(&copy.join("SKILL.md"))?;
                EntryKind::Skill
            } else {
                EntryKind::Folder
            }
        } else {
            match copy
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str()
            {
                "json" if copy.metadata()?.len() <= WORKFLOW_JSON_LIMIT => {
                    let json = fs::read(&copy)?;
                    match serde_json::from_slice::<Value>(&json) {
                        Ok(v) if v["nodes"].is_array() => {
                            title = v["name"]
                                .as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or(&title)
                                .to_owned();
                            creds = extract_workflow_credentials(&v);
                            body = workflow_summary(&v);
                            EntryKind::Workflow
                        }
                        _ => EntryKind::File,
                    }
                }
                "csv" => {
                    body = preview(&copy)?;
                    EntryKind::Table
                }
                "txt" | "md" => {
                    body = preview(&copy)?;
                    EntryKind::Document
                }
                _ => EntryKind::File,
            }
        };
        let relative = copy
            .strip_prefix(&self.root)?
            .to_str()
            .context(msg("error.filename_encoding"))?;
        let indexed = index_body(&self.root, kind, Some(relative), &body)?;
        let now = unix_now();
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO entries(section, kind, title, body, asset, created_at, updated_at)
             VALUES(?, ?, ?, ?, ?, ?, ?)",
            params![section, kind.as_db_str(), title, body, relative, now, now],
        )?;
        let id = tx.last_insert_rowid();
        replace_workflow_credentials(&tx, id, &creds)?;
        upsert_fts_row(&tx, id, &title, &indexed, &[])?;
        tx.commit()?;
        let _ = stage.keep();
        Ok(())
    }

    #[cfg(test)]
    pub fn snapshot(
        &mut self,
        section: i64,
        kind: EntryKind,
        source: &str,
        title: &str,
        value: &Value,
    ) -> Result<(i64, SnapshotChange)> {
        let expected = self
            .db
            .query_row("SELECT token FROM entries WHERE source=?", [source], |r| {
                r.get::<_, String>(0)
            })
            .optional()?;
        self.save_snapshot(section, kind, source, title, value, expected.as_deref())
    }

    pub fn apply_download(
        &mut self,
        section: i64,
        snapshot: &crate::remote::Snapshot,
        expected: Option<&str>,
    ) -> Result<(i64, SnapshotChange)> {
        self.save_snapshot(
            section,
            snapshot.kind.entry_kind(),
            &snapshot.source,
            &snapshot.title,
            &snapshot.value,
            expected,
        )
    }

    fn save_snapshot(
        &mut self,
        section: i64,
        kind: EntryKind,
        source: &str,
        title: &str,
        value: &Value,
        expected: Option<&str>,
    ) -> Result<(i64, SnapshotChange)> {
        validate_snapshot(kind, value)?;
        let _guard = self.asset_write_guard()?;
        let now = unix_now();
        let tx = self.db.transaction()?;
        let previous: Option<(i64, String, String, Option<String>, i64)> = tx
            .query_row(
                "SELECT id, title, body, asset, updated_at FROM entries WHERE source = ?",
                [source],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;

        if let Some((id, ..)) = &previous {
            let (token, stored_kind, trashed): (String, String, bool) = tx.query_row(
                "SELECT token,kind,trashed_at IS NOT NULL FROM entries WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            ensure!(!trashed, msg("error.in_trash"));
            ensure!(
                expected == Some(&token) && stored_kind == kind.as_db_str(),
                msg("error.snapshot_changed")
            );
        } else {
            ensure!(expected.is_none(), msg("error.snapshot_changed"));
        }
        let old_value = previous_snapshot(
            &self.root,
            previous.as_ref().and_then(|row| row.3.as_deref()),
            kind,
        )?
        .map(Snapshot::valid)
        .transpose()
        .context(msg("error.snapshot_read"))?;
        if let Some((id, old_title, ..)) = &previous {
            if old_title == title && old_value.as_ref() == Some(value) {
                return Ok((*id, SnapshotChange::Same));
            }
        }
        let creds = if kind == EntryKind::Workflow {
            extract_workflow_credentials(value)
        } else {
            Vec::new()
        };
        let body = if kind == EntryKind::Workflow {
            workflow_summary(value)
        } else {
            msg_fmt(
                "snapshot.rows",
                &[(
                    "count",
                    &(value["rows"].as_array().map_or(0, Vec::len)).to_string(),
                )],
            )
        };
        let files = self.root.join("files");
        let stage = tempfile::Builder::new()
            .prefix("snapshot-")
            .tempdir_in(&files)?;
        let file = stage.path().join("snapshot.json");
        let mut output = std::io::BufWriter::new(fs::File::create(&file)?);
        serde_json::to_writer_pretty(&mut output, value)?;
        output.flush()?;
        let relative = file
            .strip_prefix(&self.root)?
            .to_str()
            .context(msg("error.path_encoding"))?
            .to_owned();

        let mut diff_summary = None;
        let mut pruned_assets = Vec::new();
        let entry_id = if let Some((existing_id, old_title, old_body, old_asset, old_updated)) =
            &previous
        {
            if let (Some(old_rel), Some(old)) = (old_asset, old_value) {
                let diff = crate::remote::diff_snapshots(kind, &old, value);
                tx.execute(
                    "INSERT INTO entry_revisions(entry_id, title, body, asset, diff_summary, created_at)
                     VALUES(?, ?, ?, ?, ?, ?)",
                    params![existing_id, old_title, old_body, old_rel, &diff, old_updated],
                )?;
                diff_summary = Some(diff);
            } else {
                diff_summary = Some(msg("snapshot.repaired").to_owned());
            }
            tx.execute(
                "UPDATE entries SET title = ?, body = ?, asset = ?, updated_at = ? WHERE id = ?",
                params![title, body, relative, now, existing_id],
            )?;
            pruned_assets =
                prune_revisions_tx(&tx, *existing_id, revision_limit(kind, self.workflow_limit))?;
            *existing_id
        } else {
            tx.execute(
                "INSERT INTO entries(section, kind, title, body, source, asset, created_at, updated_at)
                 VALUES(?, ?, ?, ?, ?, ?, ?, ?)",
                params![section, kind.as_db_str(), title, body, source, relative, now, now],
            )?;
            tx.last_insert_rowid()
        };
        replace_workflow_credentials(&tx, entry_id, &creds)?;
        let tags = load_entry_tags(&tx, entry_id)?;
        upsert_fts_row(&tx, entry_id, title, &body, &tags)?;
        tx.commit()?;
        let _ = stage.keep();

        for old_asset in pruned_assets {
            if old_asset != relative {
                remove_owned_asset_dir(&self.root, &old_asset);
            }
        }
        Ok((
            entry_id,
            diff_summary.map_or(SnapshotChange::New, SnapshotChange::Updated),
        ))
    }

    pub fn n8n_profiles(&self) -> Result<Vec<N8nProfile>> {
        let mut stmt = self
            .db
            .prepare("SELECT id, name, base_url, credential_token FROM n8n_profiles ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok(N8nProfile {
                id: r.get(0)?,
                name: r.get(1)?,
                base_url: r.get(2)?,
                credential_token: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn save_n8n_profile(&self, name: &str, base_url: &str) -> Result<(i64, String)> {
        let base_url = crate::remote::normalize_base_url(base_url)?;
        let name = if name.trim().is_empty() {
            base_url.as_str()
        } else {
            name.trim()
        };
        let existing: Option<(i64, Option<String>)> = self
            .db
            .query_row(
                "SELECT id, credential_token FROM n8n_profiles WHERE base_url = ?",
                [&base_url],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let token = match existing.as_ref().and_then(|(_, t)| t.clone()) {
            Some(tok) => tok,
            None => self
                .db
                .query_row("SELECT 'n8n-' || lower(hex(randomblob(16)))", [], |r| {
                    r.get(0)
                })?,
        };
        self.db.execute(
            "INSERT INTO n8n_profiles(name, base_url, credential_token)
             VALUES(?, ?, ?)
             ON CONFLICT(base_url) DO UPDATE SET name = excluded.name,
             credential_token = COALESCE(n8n_profiles.credential_token, excluded.credential_token)",
            params![name, &base_url, &token],
        )?;
        let id = self.db.query_row(
            "SELECT id FROM n8n_profiles WHERE base_url = ?",
            [&base_url],
            |r| r.get(0),
        )?;
        Ok((id, token))
    }

    pub fn delete_n8n_profile(&mut self, id: i64) -> Result<Option<String>> {
        let tx = self.db.transaction()?;
        let token = tx
            .query_row(
                "DELETE FROM n8n_profiles WHERE id = ? RETURNING credential_token",
                [id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        let token = token
            .as_deref()
            .map(|t| crate::keyring::detach(&tx, t))
            .transpose()?
            .flatten();
        tx.commit()?;
        Ok(token)
    }

    pub fn pending_deletions(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .db
            .prepare("SELECT token FROM pending_secret_deletions")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn confirm_deletions(&mut self, tokens: &[String]) -> Result<()> {
        let tx = self.db.transaction()?;
        for token in tokens {
            tx.execute(
                "DELETE FROM pending_secret_deletions WHERE token = ?",
                [token],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn imported_sources(&self) -> Result<HashSet<String>> {
        let mut stmt = self.db.prepare(
            "SELECT source FROM entries WHERE source IS NOT NULL AND trashed_at IS NULL",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

pub fn draft_slot(id: Option<i64>, kind: EntryKind) -> String {
    match id {
        Some(id) => format!("edit/{id}"),
        None if kind == EntryKind::Credential => "new/access".into(),
        None if kind == EntryKind::Bookmark => "new/bookmark".into(),
        None if kind == EntryKind::Snippet => "new/snippet".into(),
        None => "new/text".into(),
    }
}

fn copy_imported_note(
    tx: &Transaction<'_>,
    draft: &Draft,
    new: i64,
    batch: Option<&str>,
) -> Result<()> {
    let token = draft
        .origin
        .as_deref()
        .and_then(|s| s.split_once(':'))
        .map(|(token, _)| token);
    // A separate item owns a reference to the same batch. Reimport must still target the original.
    let copied = tx.execute(
        "INSERT INTO joplin_items(batch,item,kind,title,props,entry_id,section_id)
         SELECT j.batch,'copy-' || c.token,1,c.title,j.props,c.id,c.section
         FROM joplin_items j JOIN entries e ON e.id=j.entry_id JOIN entries c ON c.id=?1
         WHERE e.id=?2 AND e.token=?3 AND j.kind=1 AND (?4 IS NULL OR j.batch=?4)",
        params![new, draft.id, token, batch],
    )?;
    // Older drafts without a batch are safe only if the original has one possible import.
    ensure!(copied == 1, msg("error.import_copy"));
    tx.execute(
        "UPDATE entries SET source=(SELECT 'joplin:' || batch || ':' || item FROM joplin_items WHERE entry_id=?1)
         WHERE id=?1", [new],
    )?;
    Ok(())
}

fn copy_images(tx: &Transaction<'_>, id: i64, new: i64, body: &mut String) -> Result<()> {
    let keys = tx
        .prepare("SELECT key FROM note_images WHERE entry=?")?
        .query_map([id], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for key in keys {
        let target = format!("workstash-image:{key}");
        if body.contains(&target) {
            let replacement:String=tx.query_row(
                "INSERT INTO note_images(entry,data) SELECT ?,data FROM note_images WHERE key=? RETURNING key",
                params![new,key],|r|r.get(0))?;
            *body = body.replace(&target, &format!("workstash-image:{replacement}"));
        }
    }
    Ok(())
}

fn validate_snapshot(kind: EntryKind, value: &Value) -> Result<()> {
    match kind {
        EntryKind::Workflow => ensure!(value["nodes"].is_array(), msg("error.no_nodes")),
        EntryKind::Table => ensure!(value["rows"].is_array(), msg("error.no_rows")),
        _ => bail!(msg("error.entry")),
    }
    Ok(())
}

enum Snapshot {
    Valid(Value),
    Damaged(anyhow::Error),
}

impl Snapshot {
    fn valid(self) -> Result<Value> {
        match self {
            Self::Valid(value) => Ok(value),
            Self::Damaged(error) => Err(error),
        }
    }
}

fn read_snapshot(root: &Path, rel: &str, kind: EntryKind) -> Result<Snapshot> {
    let path = asset_path(root, rel)?;
    ensure!(
        path == root.join(rel) && path.metadata()?.is_file(),
        msg("error.asset_path")
    );
    let file = fs::File::open(path)?;
    let value = match serde_json::from_reader(io::BufReader::new(file)) {
        Ok(value) => value,
        Err(e) if e.is_io() => return Err(e.into()),
        Err(e) => return Ok(Snapshot::Damaged(e.into())),
    };
    Ok(match validate_snapshot(kind, &value) {
        Ok(()) => Snapshot::Valid(value),
        Err(e) => Snapshot::Damaged(e),
    })
}

// Only a missing file can be replaced without keeping the outgoing revision.
fn previous_snapshot(root: &Path, rel: Option<&str>, kind: EntryKind) -> Result<Option<Snapshot>> {
    let Some(rel) = rel else { return Ok(None) };
    match read_snapshot(root, rel, kind) {
        Ok(value) => Ok(Some(value)),
        Err(e)
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(e) => Err(e.context(msg("error.snapshot_read"))),
    }
}

pub fn validate_assets(db: &Connection, root: &Path) -> Result<()> {
    let mut snapshots = db.prepare(
        "SELECT kind, title, asset FROM entries WHERE asset IS NOT NULL
            AND (kind='workflow' OR (kind='table' AND (source IS NOT NULL OR lower(asset) NOT LIKE '%.csv')))
         UNION ALL SELECT e.kind, r.title, r.asset FROM entry_revisions r JOIN entries e ON e.id=r.entry_id",
    )?;
    let mut rows = snapshots.query([])?;
    while let Some(row) = rows.next()? {
        let kind = EntryKind::from_db_str(&row.get::<_, String>(0)?);
        let asset: String = row.get(2)?;
        let title: String = row.get(1)?;
        read_snapshot(root, &asset, kind)
            .and_then(Snapshot::valid)
            .with_context(|| {
                msg_fmt(
                    "error.backup_snapshot",
                    &[("title", &title), ("file", &asset)],
                )
            })?;
    }
    let mut refs = db.prepare(
        "SELECT asset FROM entries WHERE asset IS NOT NULL
         UNION SELECT asset FROM entry_revisions
         UNION SELECT asset FROM damaged_snapshots
         UNION SELECT asset FROM joplin_items WHERE asset IS NOT NULL
         UNION SELECT archive FROM joplin_imports",
    )?;
    for relative in refs.query_map([], |row| row.get::<_, String>(0))? {
        let relative = relative?;
        ensure!(
            asset_path(root, &relative)? == root.join(relative),
            msg("error.asset_path")
        );
    }
    let mut skills = db.prepare("SELECT title, asset FROM entries WHERE kind='skill'")?;
    for skill in skills.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
    })? {
        let (title, asset) = skill?;
        ensure!(
            asset.is_some_and(|p| root
                .join(p)
                .join("SKILL.md")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())),
            msg_fmt("error.skill_file", &[("title", &title)])
        );
    }
    Ok(())
}

pub fn asset_path(root: &Path, relative: &str) -> Result<PathBuf> {
    let files_root = root.join("files").canonicalize()?;
    let path = root.join(relative).canonicalize()?;
    ensure!(path.starts_with(&files_root), msg("error.outside_library"));
    Ok(path)
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Default)]
struct DeleteCleanup {
    deleted_ids: Vec<i64>,
    assets_to_remove: Vec<String>,
    secret_tokens: Vec<String>,
    orphan_archives: Vec<String>,
}

fn move_entries_tx(tx: &Transaction<'_>, ids: &[i64], section: i64) -> Result<()> {
    for id in ids {
        ensure!(
            tx.execute(
                "UPDATE entries SET section = ? WHERE id = ?",
                params![section, id]
            )? == 1,
            msg("error.entry")
        );
        tx.execute(
            "UPDATE drafts SET section = ?1, origin=(SELECT token || ':' || edit_version FROM entries WHERE id=?2)
             WHERE slot='edit/' || ?2 AND origin=(SELECT token || ':' || (edit_version-1) FROM entries WHERE id=?2)",
            params![section, id],
        )?;
    }
    Ok(())
}

fn trash_tx(tx: &Transaction<'_>, ids: &[i64]) -> Result<()> {
    let now = unix_now();
    for id in ids {
        tx.execute(
            "UPDATE entries SET trashed_at=? WHERE id=? AND trashed_at IS NULL",
            params![now, id],
        )?;
    }
    Ok(())
}

fn delete_entries_tx(tx: &Transaction<'_>, ids: &[i64]) -> Result<DeleteCleanup> {
    let mut cleanup = DeleteCleanup::default();
    let mut affected_batches: BTreeSet<String> = BTreeSet::new();
    for &id in ids {
        let row = tx
            .query_row(
                "SELECT kind, asset, token FROM entries WHERE id = ?",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((kind_str, asset, token)) = row else {
            continue;
        };
        cleanup.deleted_ids.push(id);
        if EntryKind::from_db_str(&kind_str) == EntryKind::Credential {
            cleanup
                .secret_tokens
                .extend(crate::keyring::detach(tx, &token)?);
            let mut stmt = tx.prepare("SELECT token FROM credential_secrets WHERE entry_id=?")?;
            for row in stmt.query_map([id], |r| r.get::<_, String>(0))? {
                cleanup
                    .secret_tokens
                    .extend(crate::keyring::detach(tx, &row?)?);
            }
        }
        if let Some(rel) = asset {
            cleanup.assets_to_remove.push(rel);
        }
        {
            let mut stmt = tx.prepare(
                "SELECT asset FROM entry_revisions WHERE entry_id = ?1
                UNION SELECT asset FROM damaged_snapshots WHERE entry_id = ?1",
            )?;
            let rev_assets = stmt.query_map([id], |r| r.get::<_, String>(0))?;
            for rev_asset in rev_assets {
                cleanup.assets_to_remove.push(rev_asset?);
            }
        }
        let mut batches = tx.prepare("SELECT batch FROM joplin_items WHERE entry_id=?")?;
        for batch in batches.query_map([id], |r| r.get::<_, String>(0))? {
            affected_batches.insert(batch?);
        }
        // Only imported IDs need a tombstone for reimport.
        tx.execute(
            "DELETE FROM joplin_items WHERE entry_id=? AND item GLOB 'copy-*'",
            [id],
        )?;
        delete_fts_row(tx, id)?;
        tx.execute(
            "DELETE FROM note_images WHERE slot=?",
            [format!("edit/{id}")],
        )?;
        tx.execute("DELETE FROM drafts WHERE slot = ?", [format!("edit/{id}")])?;
        tx.execute("DELETE FROM entries WHERE id = ?", [id])?;
    }

    // Remove Joplin batch records and staged archive folders if all notes from a batch were deleted.
    for batch in affected_batches {
        let remaining: i64 = tx.query_row(
            "SELECT COUNT(*) FROM joplin_items WHERE batch = ? AND entry_id IS NOT NULL",
            [&batch],
            |r| r.get(0),
        )?;
        if remaining == 0 {
            if let Some(archive) = tx
                .query_row(
                    "SELECT archive FROM joplin_imports WHERE batch = ?",
                    [&batch],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
            {
                cleanup.orphan_archives.push(archive);
            }
            tx.execute("DELETE FROM joplin_items WHERE batch = ?", [&batch])?;
            tx.execute("DELETE FROM joplin_imports WHERE batch = ?", [&batch])?;
        }
    }
    Ok(cleanup)
}

fn joplin_attachment_filename(title: &str, raw_props: &str) -> String {
    serde_json::from_str::<Value>(raw_props)
        .ok()
        .and_then(|v| v["filename"].as_str().map(str::to_owned))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| title.to_owned())
}

pub fn parse_tags_input(mut raw: &str) -> Vec<String> {
    let separator = |c: char| c == ',' || c == ';' || c.is_whitespace();
    let mut tags = Vec::new();
    let mut seen = HashSet::new();
    loop {
        raw = raw.trim_start_matches(separator);
        if raw.is_empty() {
            break;
        }
        let quoted = raw
            .starts_with('"')
            .then(|| {
                let mut reader = serde_json::Deserializer::from_str(raw).into_iter::<String>();
                let value = reader.next()?.ok()?;
                Some((value, reader.byte_offset()))
            })
            .flatten();
        let tag = if let Some((text, used)) = quoted {
            raw = &raw[used..];
            text
        } else {
            let (item, rest) = raw.split_at(raw.find(separator).unwrap_or(raw.len()));
            raw = rest;
            item.trim_start_matches('#').to_owned()
        };
        if !tag.trim().is_empty() && seen.insert(tag.to_lowercase()) {
            tags.push(tag);
        }
    }
    tags
}

pub fn format_tags_input(tags: &[String]) -> String {
    tags.iter()
        .map(|tag| {
            if tag.starts_with('#')
                || tag.contains(['"', ',', ';', '\\'])
                || tag.contains(char::is_whitespace)
            {
                serde_json::to_string(tag).unwrap_or_else(|_| tag.clone())
            } else {
                tag.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in tags {
        let cleaned = raw.trim().trim_start_matches('#').trim();
        if cleaned.is_empty() {
            continue;
        }
        let key = cleaned.to_lowercase();
        if seen.insert(key) {
            out.push(cleaned.to_owned());
        }
    }
    out
}

pub fn replace_entry_tags_tx(tx: &Transaction<'_>, entry_id: i64, tags: &[String]) -> Result<()> {
    tx.execute("DELETE FROM entry_tags WHERE entry_id = ?", [entry_id])?;
    for tag in tags {
        tx.execute(
            "INSERT OR IGNORE INTO entry_tags(entry_id, tag) VALUES(?, ?)",
            params![entry_id, tag],
        )?;
    }
    Ok(())
}

pub(crate) fn load_entry_tags(db: &Connection, entry_id: i64) -> Result<Vec<String>> {
    let mut stmt = db.prepare("SELECT tag FROM entry_tags WHERE entry_id = ? ORDER BY tag")?;
    let rows = stmt.query_map([entry_id], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn upsert_fts_row(
    tx: &Transaction<'_>,
    id: i64,
    title: &str,
    body: &str,
    tags: &[String],
) -> Result<()> {
    delete_fts_row(tx, id)?;
    let joined_tags = tags.join(" ");
    tx.execute(
        "INSERT INTO entries_fts(rowid, title, body, tags) VALUES(?, ?, ?, ?)",
        params![id, title, body, &joined_tags],
    )?;
    tx.execute(
        "INSERT INTO entries_fts_trigram(rowid, title, body, tags) VALUES(?, ?, ?, ?)",
        params![id, title, body, &joined_tags],
    )?;
    Ok(())
}

pub fn delete_fts_row(tx: &Transaction<'_>, id: i64) -> Result<()> {
    tx.execute("DELETE FROM entries_fts WHERE rowid = ?", [id])?;
    tx.execute("DELETE FROM entries_fts_trigram WHERE rowid = ?", [id])?;
    Ok(())
}

fn migrate(db: &mut Connection, root: &Path, version: i32) -> Result<()> {
    if version == SCHEMA_VERSION {
        return Ok(());
    }
    let tx = db.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS backup_identity(
            id INTEGER PRIMARY KEY CHECK(id=1), owner TEXT NOT NULL
         );
         INSERT OR IGNORE INTO backup_identity VALUES(1, lower(hex(randomblob(16))));
         CREATE TABLE IF NOT EXISTS damaged_snapshots(
            entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
            title TEXT NOT NULL,
            body TEXT NOT NULL,
            asset TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            PRIMARY KEY(entry_id, asset)
         );",
    )?;
    if version == 10 {
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        return Ok(tx.commit()?);
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS sections(
            id INTEGER PRIMARY KEY,
            name TEXT UNIQUE NOT NULL
         );
         INSERT OR IGNORE INTO sections VALUES (1, 'Входящие');
         CREATE TABLE IF NOT EXISTS entries(
            id INTEGER PRIMARY KEY,
            section INTEGER NOT NULL REFERENCES sections(id),
            kind TEXT NOT NULL,
            title TEXT NOT NULL,
            body TEXT NOT NULL DEFAULT '',
            asset TEXT,
            source TEXT UNIQUE,
            token TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16)))),
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE IF NOT EXISTS drafts(
            slot TEXT PRIMARY KEY,
            section INTEGER NOT NULL,
            kind TEXT NOT NULL,
            title TEXT NOT NULL,
            body TEXT NOT NULL,
            tags TEXT NOT NULL DEFAULT ''
         );
         CREATE TABLE IF NOT EXISTS favorites(
            entry INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE
         );
         CREATE TABLE IF NOT EXISTS entry_tags(
            entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
            tag TEXT NOT NULL,
            PRIMARY KEY(entry_id, tag)
         );
         CREATE INDEX IF NOT EXISTS idx_entry_tags_tag ON entry_tags(tag);
         CREATE TABLE IF NOT EXISTS joplin_imports(
            batch TEXT PRIMARY KEY,
            archive TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS joplin_items(
            batch TEXT NOT NULL REFERENCES joplin_imports(batch),
            item TEXT NOT NULL,
            kind INTEGER NOT NULL,
            title TEXT NOT NULL,
            props TEXT NOT NULL,
            asset TEXT,
            entry_id INTEGER REFERENCES entries(id) ON DELETE SET NULL,
            section_id INTEGER REFERENCES sections(id) ON DELETE SET NULL,
            PRIMARY KEY(batch, item)
         );
         CREATE INDEX IF NOT EXISTS joplin_entry ON joplin_items(entry_id);
         CREATE INDEX IF NOT EXISTS joplin_batch_kind ON joplin_items(batch, kind);
         CREATE TABLE IF NOT EXISTS workflow_credentials(
            entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
            cred_name TEXT NOT NULL,
            cred_type TEXT NOT NULL,
            cred_id TEXT NOT NULL,
            PRIMARY KEY(entry_id, cred_name, cred_type, cred_id)
         );
         CREATE INDEX IF NOT EXISTS idx_workflow_cred_name ON workflow_credentials(cred_name);
         CREATE TABLE IF NOT EXISTS pending_secret_deletions(token TEXT PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS n8n_profiles(
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            base_url TEXT NOT NULL UNIQUE,
            credential_token TEXT
         );
         CREATE TABLE IF NOT EXISTS entry_revisions(
            id INTEGER PRIMARY KEY,
            entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
            title TEXT NOT NULL,
            body TEXT NOT NULL,
            asset TEXT NOT NULL,
            diff_summary TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_entry_revisions_entry
            ON entry_revisions(entry_id, id DESC);
         CREATE VIRTUAL TABLE IF NOT EXISTS entries_fts USING fts5(
            title,
            body,
            tags,
            tokenize='unicode61 remove_diacritics 0'
         );
         CREATE VIRTUAL TABLE IF NOT EXISTS entries_fts_trigram USING fts5(
            title,
            body,
            tags,
            tokenize='trigram'
         );",
    )?;

    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS credential_secrets(
        entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
        name TEXT NOT NULL, token TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16)))),
        PRIMARY KEY(entry_id,name)
    );",
    )?;
    for (table, column, sql) in [
        (
            "entries",
            "edit_version",
            "ALTER TABLE entries ADD COLUMN edit_version INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "drafts",
            "origin",
            "ALTER TABLE drafts ADD COLUMN origin TEXT",
        ),
        (
            "entries",
            "trashed_at",
            "ALTER TABLE entries ADD COLUMN trashed_at INTEGER",
        ),
        (
            "entries",
            "last_used",
            "ALTER TABLE entries ADD COLUMN last_used INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "entries",
            "fields",
            "ALTER TABLE entries ADD COLUMN fields TEXT NOT NULL DEFAULT '{}'",
        ),
        (
            "drafts",
            "fields",
            "ALTER TABLE drafts ADD COLUMN fields TEXT NOT NULL DEFAULT '{}'",
        ),
    ] {
        if !tx
            .prepare("SELECT 1 FROM pragma_table_info(?) WHERE name = ?")?
            .exists([table, column])?
        {
            tx.execute_batch(sql)?;
        }
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_entries_last_used ON entries(last_used);
         CREATE INDEX IF NOT EXISTS idx_trash ON entries(trashed_at) WHERE trashed_at IS NOT NULL;",
    )?;
    crate::workspace::migrate(&tx)?;
    crate::vault::migrate(&tx)?;
    crate::projects::migrate(&tx)?;
    crate::keyring::migrate(&tx)?;
    tx.execute_batch(
        "UPDATE drafts SET origin=(SELECT token || ':' || edit_version FROM entries
         WHERE 'edit/' || id = drafts.slot) WHERE origin IS NULL AND slot LIKE 'edit/%';
         CREATE TRIGGER IF NOT EXISTS edit_entry AFTER UPDATE OF section,title,body,kind,fields,source ON entries
         BEGIN
             UPDATE entries SET edit_version=edit_version+1 WHERE id=NEW.id;
         END;
         CREATE TRIGGER IF NOT EXISTS edit_tag_added AFTER INSERT ON entry_tags
         BEGIN
             UPDATE entries SET edit_version=edit_version+1 WHERE id=NEW.entry_id;
         END;
         CREATE TRIGGER IF NOT EXISTS edit_tag_removed AFTER DELETE ON entry_tags
         BEGIN
             UPDATE entries SET edit_version=edit_version+1 WHERE id=OLD.entry_id;
         END;"
    )?;
    if version >= 5 {
        // Earlier vault imports indexed only the login. Rebuild public fields without reading vault_items.
        let mut cards=tx.prepare(
            "SELECT id,title,body,fields FROM entries WHERE kind='credential' AND json_valid(fields)"
        )?;
        let mut rows = cards.query([])?;
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            let raw: String = row.get(3)?;
            if let Ok(fields) = serde_json::from_str::<EntryFields>(&raw) {
                let body = fields.search_text(&row.get::<_, String>(2)?);
                upsert_fts_row(
                    &tx,
                    id,
                    &row.get::<_, String>(1)?,
                    &body,
                    &load_entry_tags(&tx, id)?,
                )?;
            }
        }
        drop(rows);
        drop(cards);
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        return Ok(tx.commit()?);
    }

    // Upgrade older databases created before timestamps existed.
    let existing_cols: HashSet<String> = {
        let mut stmt = tx.prepare("PRAGMA table_info(entries)")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let now = unix_now();
    if !existing_cols.contains("created_at") {
        tx.execute(
            "ALTER TABLE entries ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    if !existing_cols.contains("updated_at") {
        tx.execute(
            "ALTER TABLE entries ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    tx.execute(
        "UPDATE entries SET created_at = ?1 WHERE created_at = 0",
        [now],
    )?;
    tx.execute(
        "UPDATE entries SET updated_at = created_at WHERE updated_at = 0",
        [],
    )?;

    if version < 4 {
        // Normalize legacy Russian/mixed kind labels to stable ASCII keys.
        for (legacy, canonical) in [
            ("Заметка", "note"),
            ("Промпт", "prompt"),
            ("Credential", "credential"),
            ("Joplin", "joplin"),
            ("Workflow", "workflow"),
            ("Таблица", "table"),
            ("Навык", "skill"),
            ("Папка", "folder"),
            ("Документ", "document"),
            ("Файл", "file"),
        ] {
            tx.execute(
                "UPDATE entries SET kind = ? WHERE kind = ?",
                params![canonical, legacy],
            )?;
            tx.execute(
                "UPDATE drafts SET kind = ? WHERE kind = ?",
                params![canonical, legacy],
            )?;
        }

        // Backfill workflow_credentials for existing workflow entries.
        let workflows: Vec<(i64, Option<String>, String)> = {
            let mut stmt =
                tx.prepare("SELECT id, asset, body FROM entries WHERE kind = 'workflow'")?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (id, asset, body) in workflows {
            let mut creds = Vec::new();
            if let Some(rel) = asset {
                if let Ok(path) = asset_path(root, &rel) {
                    if let Ok(bytes) = fs::read(path) {
                        if let Ok(val) = serde_json::from_slice::<Value>(&bytes) {
                            creds = extract_workflow_credentials(&val);
                        }
                    }
                }
            }
            if creds.is_empty() {
                creds = parse_legacy_workflow_creds(&body);
            }
            replace_workflow_credentials(&tx, id, &creds)?;
        }

        let draft_cols: HashSet<String> = {
            let mut stmt = tx.prepare("PRAGMA table_info(drafts)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        if !draft_cols.contains("tags") {
            tx.execute(
                "ALTER TABLE drafts ADD COLUMN tags TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }

        // Backfill unified entry_tags from imported Joplin tags (schema v3).
        tx.execute(
            "INSERT OR IGNORE INTO entry_tags(entry_id, tag)
         SELECT note_item.entry_id, trim(t.title)
         FROM joplin_items rel
         JOIN joplin_items t
           ON t.batch = rel.batch AND t.item = lower(json_extract(rel.props, '$.tag_id'))
         JOIN joplin_items note_item
           ON note_item.batch = rel.batch
          AND note_item.item = lower(json_extract(rel.props, '$.note_id'))
         WHERE rel.kind = 6
           AND note_item.entry_id IS NOT NULL
           AND trim(t.title) != ''",
            [],
        )?;
    }
    // Rebuild FTS indexes cleanly (both unicode61 and trigram).
    tx.execute("DELETE FROM entries_fts", [])?;
    tx.execute("DELETE FROM entries_fts_trigram", [])?;
    {
        let mut stmt = tx.prepare("SELECT id, title, body, kind, asset FROM entries")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            let title: String = row.get(1)?;
            let preview: String = row.get(2)?;
            let kind = EntryKind::from_db_str(&row.get::<_, String>(3)?);
            let asset: Option<String> = row.get(4)?;
            let body = index_body(root, kind, asset.as_deref(), &preview)
                .unwrap_or(std::borrow::Cow::Borrowed(&preview));
            let tags = load_entry_tags(&tx, id)?;
            upsert_fts_row(&tx, id, &title, &body, &tags)?;
        }
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

fn row_to_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<EntrySummary> {
    let kind_str: String = r.get(2)?;
    Ok(EntrySummary {
        id: r.get(0)?,
        section: r.get(1)?,
        kind: EntryKind::from_db_str(&kind_str),
        title: r.get(3)?,
        asset: r.get(4)?,
        source: r.get(5)?,
        token: r.get(6)?,
        favorite: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
        last_used: r.get(10)?,
        tags: Vec::new(),
    })
}

fn build_fts_query(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .split_whitespace()
        .filter_map(|token| {
            let cleaned: String = token
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if cleaned.chars().any(char::is_alphanumeric) {
                Some(format!("\"{}\"*", cleaned.replace('"', "")))
            } else {
                None
            }
        })
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

fn replace_workflow_credentials(
    tx: &Transaction<'_>,
    entry_id: i64,
    creds: &[WorkflowCredential],
) -> Result<()> {
    tx.execute(
        "DELETE FROM workflow_credentials WHERE entry_id = ?",
        [entry_id],
    )?;
    for c in creds {
        tx.execute(
            "INSERT OR IGNORE INTO workflow_credentials(entry_id, cred_name, cred_type, cred_id)
             VALUES(?, ?, ?, ?)",
            params![entry_id, c.name, c.cred_type, c.cred_id],
        )?;
    }
    Ok(())
}

pub fn extract_workflow_credentials(v: &Value) -> Vec<WorkflowCredential> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for node in v["nodes"].as_array().into_iter().flatten() {
        for (cred_type, c) in node["credentials"].as_object().into_iter().flatten() {
            let name = c["name"]
                .as_str()
                .or_else(|| c.as_str())
                .unwrap_or(cred_type)
                .to_owned();
            let cred_id = c["id"].as_str().unwrap_or("—").to_owned();
            let key = (name.clone(), cred_type.clone(), cred_id.clone());
            if seen.insert(key) {
                out.push(WorkflowCredential {
                    name,
                    cred_type: cred_type.clone(),
                    cred_id,
                });
            }
        }
    }
    out
}

fn parse_legacy_workflow_creds(body: &str) -> Vec<WorkflowCredential> {
    let Some((_, refs)) = body.split_once("\n\nCredentials\n") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in refs.lines() {
        if let Some((name, rest)) = line.split_once(" · ") {
            let (cred_type, cred_id) = match rest.rsplit_once(" (") {
                Some((t, id)) => (t.trim(), id.trim_end_matches(')')),
                None => (rest.trim(), "—"),
            };
            out.push(WorkflowCredential {
                name: name.to_owned(),
                cred_type: cred_type.to_owned(),
                cred_id: cred_id.to_owned(),
            });
        }
    }
    out
}

pub fn workflow_summary(v: &Value) -> String {
    let creds = extract_workflow_credentials(v);
    let mut nodes = Vec::new();
    for node in v["nodes"].as_array().into_iter().flatten() {
        if let Some(n) = node["name"].as_str() {
            nodes.push(n);
        }
    }
    let cred_lines: Vec<String> = creds
        .iter()
        .map(|c| format!("{} · {} ({})", c.name, c.cred_type, c.cred_id))
        .collect();
    msg_fmt(
        "snapshot.nodes",
        &[
            ("count", &nodes.len().to_string()),
            ("nodes", &nodes.join("\n")),
            ("credentials", &cred_lines.join("\n")),
        ],
    )
}

fn index_body<'a>(
    root: &Path,
    kind: EntryKind,
    asset: Option<&str>,
    preview: &'a str,
) -> Result<std::borrow::Cow<'a, str>> {
    if let Some(rel) = asset.filter(|_| matches!(kind, EntryKind::Document | EntryKind::Skill)) {
        let path = if kind == EntryKind::Skill {
            asset_path(root, &format!("{rel}/SKILL.md"))?
        } else {
            asset_path(root, rel)?
        };
        if path.metadata()?.len() > PREVIEW_LIMIT as u64 {
            let text = String::from_utf8(fs::read(path)?)
                .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned());
            return Ok(text.into());
        }
    }
    Ok(preview.into())
}

fn preview(path: &Path) -> Result<String> {
    let mut data = Vec::new();
    fs::File::open(path)?
        .take(PREVIEW_LIMIT as u64)
        .read_to_end(&mut data)?;
    // Avoid slicing a multi-byte UTF-8 sequence at the 64 KiB boundary.
    if data.len() == PREVIEW_LIMIT {
        trim_incomplete_utf8(&mut data);
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

fn trim_incomplete_utf8(bytes: &mut Vec<u8>) {
    let len = bytes.len();
    let check_start = len.saturating_sub(4);
    if std::str::from_utf8(&bytes[check_start..]).is_ok() {
        return;
    }
    for back in 1..=3.min(len) {
        let idx = len - back;
        if (bytes[idx] & 0xC0) != 0x80 {
            let expected = bytes[idx].leading_ones() as usize;
            if expected > back {
                bytes.truncate(idx);
            }
            break;
        }
    }
}

fn validate_source_tree(src: &Path, total_bytes: &mut u64, total_files: &mut usize) -> Result<()> {
    let meta = fs::symlink_metadata(src)?;
    let t = meta.file_type();
    if t.is_dir() {
        for child in fs::read_dir(src)? {
            let child = child?;
            validate_source_tree(&child.path(), total_bytes, total_files)?;
        }
    } else if t.is_file() {
        *total_files += 1;
        ensure!(
            *total_files <= MAX_IMPORT_FILES,
            msg_fmt(
                "error.file_count",
                &[("limit", &MAX_IMPORT_FILES.to_string())]
            )
        );
        *total_bytes = total_bytes.saturating_add(meta.len());
        ensure!(*total_bytes <= MAX_IMPORT_BYTES, msg("error.import_size"));
    } else {
        bail!(msg_fmt(
            "error.special_file",
            &[("path", &src.display().to_string())]
        ));
    }
    Ok(())
}

fn copy_item(src: &Path, dst: &Path) -> Result<()> {
    let t = fs::symlink_metadata(src)?.file_type();
    if t.is_dir() {
        fs::create_dir(dst)?;
        for child in fs::read_dir(src)? {
            let child = child?;
            copy_item(&child.path(), &dst.join(child.file_name()))?;
        }
    } else if t.is_file() {
        fs::copy(src, dst)?;
    } else {
        bail!(msg_fmt(
            "error.special_file",
            &[("path", &src.display().to_string())]
        ));
    }
    Ok(())
}

fn parse_skill_frontmatter(text: &str) -> (Option<String>, Option<String>) {
    let normalized = text.replace("\r\n", "\n");
    let stripped = normalized.strip_prefix('\u{feff}').unwrap_or(&normalized);
    let mut lines = stripped.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (None, None);
    }
    let mut fm_lines = Vec::new();
    let mut closed = false;
    for line in lines {
        if line.trim() == "---" || line.trim() == "..." {
            closed = true;
            break;
        }
        fm_lines.push(line);
    }
    if !closed {
        return (None, None);
    }
    let mut name = None;
    let mut description = None;
    let mut idx = 0;
    while idx < fm_lines.len() {
        let line = fm_lines[idx];
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || line.starts_with(' ')
            || line.starts_with('\t')
        {
            idx += 1;
            continue;
        }
        if let Some((key, rest)) = trimmed.split_once(':') {
            let key = key.trim();
            let raw_val = rest.trim();
            let value = if matches!(raw_val, ">" | "|" | ">-" | "|-") {
                let mut block = Vec::new();
                idx += 1;
                while idx < fm_lines.len() {
                    let next = fm_lines[idx];
                    if next.starts_with(' ') || next.starts_with('\t') {
                        block.push(next.trim());
                        idx += 1;
                    } else if next.trim().is_empty() {
                        block.push("");
                        idx += 1;
                    } else {
                        break;
                    }
                }
                let joined = if raw_val.starts_with('|') {
                    block.join("\n")
                } else {
                    block
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                joined.trim().to_owned()
            } else {
                idx += 1;
                unquote_yaml_scalar(raw_val)
            };
            if !value.is_empty() {
                match key {
                    "name" => name = Some(value),
                    "description" => description = Some(value),
                    _ => {}
                }
            }
        } else {
            idx += 1;
        }
    }
    (name, description)
}

fn unquote_yaml_scalar(raw: &str) -> String {
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        raw[1..raw.len() - 1].trim().to_owned()
    } else {
        raw.trim().to_owned()
    }
}

fn collect_skill_files(root: &Path, dir: &Path, out: &mut Vec<String>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for child in entries.flatten() {
        if out.len() >= limit {
            break;
        }
        let path = child.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_skill_files(root, &path, out, limit);
        } else if meta.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                if let Some(s) = rel.to_str() {
                    out.push(s.to_owned());
                }
            }
        }
    }
}

fn revision_limit(kind: EntryKind, keep: usize) -> usize {
    match kind {
        EntryKind::Table => MAX_TABLE_REVISIONS,
        _ => keep.clamp(1, 100),
    }
}

fn prune_revisions_tx(tx: &Transaction<'_>, entry_id: i64, keep: usize) -> Result<Vec<String>> {
    let mut stmt =
        tx.prepare("SELECT id, asset FROM entry_revisions WHERE entry_id = ? ORDER BY id DESC")?;
    let rows: Vec<(i64, String)> = stmt
        .query_map([entry_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut pruned = Vec::new();
    for (rev_id, asset) in rows.into_iter().skip(keep) {
        tx.execute("DELETE FROM entry_revisions WHERE id = ?", [rev_id])?;
        pruned.push(asset);
    }
    Ok(pruned)
}

fn append_dir_to_tar<W: Write>(
    tar: &mut tar::Builder<W>,
    dir: &Path,
    lib_root: &Path,
) -> Result<()> {
    for child in fs::read_dir(dir)? {
        let child = child?;
        let path = child.path();
        let meta = fs::symlink_metadata(&path)?;
        ensure!(meta.is_dir() || meta.is_file(), msg("error.asset_path"));
        if meta.is_dir() {
            tar.append_dir(
                Path::new("WorkStash.library").join(path.strip_prefix(lib_root)?),
                &path,
            )?;
            append_dir_to_tar(tar, &path, lib_root)?;
        } else if meta.is_file() {
            let rel = path.strip_prefix(lib_root)?;
            let archive_path = Path::new("WorkStash.library").join(rel);
            tar.append_path_with_name(&path, archive_path)?;
        }
    }
    Ok(())
}

fn remove_owned_asset_dir(root: &Path, relative: &str) {
    let Ok(files_root) = root.join("files").canonicalize() else {
        return;
    };
    let Ok(path) = root.join(relative).canonicalize() else {
        return;
    };
    if !path.starts_with(&files_root) {
        return;
    }
    // Each imported asset lives inside a top-level staged directory under `files/<stage>/...`.
    let Ok(rel_in_files) = path.strip_prefix(&files_root) else {
        return;
    };
    if let Some(first) = rel_in_files.components().next() {
        let stage_dir = files_root.join(first);
        if stage_dir != files_root && stage_dir.starts_with(&files_root) {
            let _ = fs::remove_dir_all(stage_dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopen_and_find_imported_skill_and_workflow() -> Result<()> {
        let d = tempfile::tempdir()?;
        let folder = d.path().join("sample");
        fs::create_dir(&folder)?;
        fs::write(folder.join("SKILL.md"), "layout")?;
        let w = d.path().join("example.json");
        fs::write(
            &w,
            r#"{"name":"Sort","nodes":[{"name":"Send","credentials":{"http":{"name":"Demo","id":"12"}}}]}"#,
        )?;
        let mut db = Library::open(d.path())?;
        let s = db.add_section("Проекты")?;
        db.import(s, &folder)?;
        db.import(s, &w)?;
        assert!(db.import(s, d.path()).is_err());
        drop(db);
        fs::remove_dir_all(folder)?;

        let db = Library::open(d.path())?;
        let items = db.entry_summaries()?;
        assert_eq!(items.len(), 2);
        let linked = db.workflows_for_credential("Demo")?;
        assert_eq!(linked.len(), 1);
        assert_eq!(linked[0].2, "Sort");
        let hits = db.search_ids("layout")?;
        assert_eq!(hits.len(), 1);
        let skill = items.iter().find(|e| e.kind == EntryKind::Skill).unwrap();
        assert_eq!(skill.section, s);
        assert!(db
            .root
            .join(skill.asset.as_ref().unwrap())
            .join("SKILL.md")
            .exists());
        Ok(())
    }

    #[test]
    fn refresh_updates_entry_preserves_section_revisions_and_prunes_old_snapshots() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut db = Library::open(d.path())?;
        let s = db.add_section("A")?;
        let (entry_id, diff0) = db.snapshot(
            s,
            EntryKind::Workflow,
            "remote:1",
            "Old",
            &serde_json::json!({"nodes":[{"name":"Trigger"}]}),
        )?;
        assert!(matches!(diff0, SnapshotChange::New));
        let first_asset = db.entry_summaries()?[0].asset.clone().unwrap();

        let (_, diff1) = db.snapshot(
            1,
            EntryKind::Workflow,
            "remote:1",
            "New",
            &serde_json::json!({"nodes":[{"name":"Trigger"},{"name":"HTTP"}]}),
        )?;
        assert!(matches!(diff1,SnapshotChange::Updated(t) if t.contains("+узлы (1): HTTP")));
        let entries = db.entry_summaries()?;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "New");
        assert_eq!(entries[0].section, s);
        // Previous snapshot is retained in entry_revisions for rollback.
        assert!(db.root.join(&first_asset).exists());
        let revs = db.entry_revisions(entry_id)?;
        assert_eq!(revs.len(), 1);
        assert_eq!(revs[0].title, "Old");

        // Rollback restores "Old".
        db.rollback_revision(entry_id, revs[0].id)?;
        assert_eq!(db.entry_summaries()?[0].title, "Old");

        // Exceeding MAX_WORKFLOW_REVISIONS prunes oldest revision files cleanly.
        for i in 0..MAX_WORKFLOW_REVISIONS + 2 {
            db.snapshot(
                s,
                EntryKind::Workflow,
                "remote:1",
                &format!("V{i}"),
                &serde_json::json!({"nodes":[{"name":format!("N{i}")}]}),
            )?;
        }
        assert_eq!(db.entry_revisions(entry_id)?.len(), MAX_WORKFLOW_REVISIONS);
        Ok(())
    }

    #[test]
    fn delete_entries_and_sections_clean_files_fts_and_return_secret_tokens() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut db = Library::open(d.path())?;
        let section = db.add_section("Временный")?;
        let cred = db.save_text(None, section, EntryKind::Credential, "API", "Описание", &[])?;
        let note = db.save_text(
            None,
            section,
            EntryKind::Note,
            "Заметка",
            "Слово для поиска",
            &[],
        )?;
        let file = d.path().join("doc.txt");
        fs::write(&file, "содержимое")?;
        db.import(section, &file)?;

        let cred_token = db
            .entry_summaries()?
            .into_iter()
            .find(|e| e.id == cred)
            .unwrap()
            .token;

        // Moving section entries to Inbox on section deletion.
        db.delete_section(section, false)?;
        assert!(db.entry_summaries()?.iter().all(|e| e.section == 1));

        // Deleting all entries removes files, FTS entries, and returns credential token.
        let all_ids: Vec<i64> = db.entry_summaries()?.iter().map(|e| e.id).collect();
        db.trash_entries(&all_ids)?;
        let tokens = db.purge_trash(&all_ids)?;
        assert_eq!(tokens, vec![cred_token]);
        assert!(db.entry_summaries()?.is_empty());
        assert!(db.search_ids("Слово")?.is_empty());
        assert_eq!(fs::read_dir(db.root.join("files"))?.count(), 0);
        let _ = note;
        Ok(())
    }

    #[test]
    fn preview_does_not_corrupt_cyrillic_utf8_at_64k_boundary() -> Result<()> {
        let d = tempfile::tempdir()?;
        let path = d.path().join("cyrillic.txt");
        // 1 byte ASCII + 40000 2-byte Cyrillic chars ensures boundary splits a 2-byte char.
        let mut content = String::from("a");
        content.push_str(&"Я".repeat(40_000));
        fs::write(&path, &content)?;
        let text = preview(&path)?;
        assert!(!text.contains('\u{FFFD}'));
        assert!(text.ends_with('Я'));
        Ok(())
    }

    #[test]
    fn migrates_legacy_russian_kinds_and_builds_fts_and_workflow_creds() -> Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path().join("WorkStash.library");
        fs::create_dir_all(root.join("files"))?;
        {
            let raw = Connection::open(root.join("catalog.sqlite3"))?;
            raw.execute_batch(
                "CREATE TABLE sections(id INTEGER PRIMARY KEY, name TEXT UNIQUE NOT NULL);
                 INSERT INTO sections VALUES (1,'Входящие');
                 CREATE TABLE entries(
                   id INTEGER PRIMARY KEY, section INTEGER NOT NULL REFERENCES sections(id),
                   kind TEXT NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL DEFAULT '',
                   asset TEXT, source TEXT UNIQUE, token TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16))))
                 );
                 CREATE TABLE drafts(slot TEXT PRIMARY KEY,section INTEGER NOT NULL,kind TEXT NOT NULL,title TEXT NOT NULL,body TEXT NOT NULL);
                 INSERT INTO entries(section,kind,title,body) VALUES (1,'Заметка','Старая','текст кириллица');
                 INSERT INTO entries(section,kind,title,body) VALUES (1,'Workflow','Sync','Узлы (1)\nHTTP\n\nCredentials\nMyKey · httpHeaderAuth (7)');",
            )?;
        }
        let lib = Library::open(d.path())?;
        let items = lib.entry_summaries()?;
        assert!(items.iter().any(|e| e.kind == EntryKind::Note));
        assert!(items.iter().any(|e| e.kind == EntryKind::Workflow));
        assert_eq!(lib.search_ids("кириллица")?.len(), 1);
        assert_eq!(lib.workflows_for_credential("MyKey")?.len(), 1);
        Ok(())
    }

    #[test]
    fn failed_folder_import_leaves_no_partial_copy() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut db = Library::open(d.path())?;
        let bad = d.path().join("invalid");
        fs::create_dir(&bad)?;
        std::os::unix::fs::symlink(d.path(), bad.join("loop"))?;
        assert!(db.import(1, &bad).is_err());
        assert_eq!(fs::read_dir(db.root.join("files"))?.count(), 0);
        Ok(())
    }

    #[test]
    fn drafts_survive_reopen_and_can_be_discarded() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let section = lib.add_section("Проект")?;
        let text = lib.save_text(None, 1, EntryKind::Prompt, "Первый", "Текст", &[])?;
        let slot = draft_slot(Some(text), EntryKind::Prompt);
        lib.keep_draft(&Draft {
            origin: Some(lib.entry_detail(text)?.unwrap().origin),
            lock: None,
            conflict: false,
            id: Some(text),
            section: 1,
            kind: EntryKind::Note,
            title: "Черновик".into(),
            body: "Продолжение".into(),
            tags: "тег1".into(),
            fields: EntryFields::default(),
            restored: false,
            dirty_since: None,
        })?;
        drop(lib);

        let mut lib = Library::open(dir.path())?;
        assert_eq!(lib.draft(&slot)?.unwrap().body, "Продолжение");
        lib.move_entries(&[text], section)?;
        assert_eq!(lib.draft(&slot)?.unwrap().section, section);
        lib.discard_draft(&slot)?;
        assert!(lib.draft(&slot)?.is_none());
        Ok(())
    }

    #[test]
    fn cyrillic_substring_and_special_char_search_work() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let n1 = lib.save_text(
            None,
            1,
            EntryKind::Note,
            "ПриветМир",
            "Скидка 100%_off",
            &[],
        )?;
        let n2 = lib.save_text(None, 1, EntryKind::Prompt, "AI ассистент", "промокод", &[])?;
        assert!(lib.search_ids("мир")?.contains(&n1));
        assert!(lib.search_ids("КОД")?.contains(&n2));
        assert!(lib.search_ids("100%_")?.contains(&n1));
        assert!(lib.search_ids("ai")?.contains(&n2));
        Ok(())
    }

    #[test]
    fn full_entry_text_reads_complete_large_document_and_skill() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let big = format!("{}-TAIL-MARKER", "Ж".repeat(40_000));
        let doc = dir.path().join("spec.md");
        fs::write(&doc, &big)?;
        let skill_dir = dir.path().join("my-skill");
        fs::create_dir(&skill_dir)?;
        fs::write(skill_dir.join("SKILL.md"), &big)?;
        let wf = dir.path().join("blank-name.json");
        fs::write(&wf, r#"{"name":"   ","nodes":[]}"#)?;

        lib.import(1, &doc)?;
        lib.import(1, &skill_dir)?;
        lib.import(1, &wf)?;

        let entries = lib.entry_summaries()?;
        let doc_entry = entries
            .iter()
            .find(|e| e.kind == EntryKind::Document)
            .unwrap();
        let skill_entry = entries.iter().find(|e| e.kind == EntryKind::Skill).unwrap();
        let wf_entry = entries
            .iter()
            .find(|e| e.kind == EntryKind::Workflow)
            .unwrap();

        assert!(lib.is_preview_truncated(doc_entry));
        assert!(lib.is_preview_truncated(skill_entry));
        assert_eq!(lib.full_entry_text(doc_entry.id)?.unwrap(), big);
        assert_eq!(lib.full_entry_text(skill_entry.id)?.unwrap(), big);
        assert_eq!(wf_entry.title, "blank-name.json");
        assert_eq!(lib.search_ids("TAIL-MARKER")?.len(), 2);
        lib.set_entry_tags(doc_entry.id, &["new".into()])?;
        assert_eq!(lib.search_ids("TAIL-MARKER")?.len(), 2);
        lib.db.pragma_update(None, "user_version", 4)?;
        drop(lib);
        assert_eq!(
            Library::open(dir.path())?.search_ids("TAIL-MARKER")?.len(),
            2
        );
        Ok(())
    }

    #[test]
    fn n8n_profiles_normalize_urls_and_isolate_tokens_across_libraries() -> Result<()> {
        let d1 = tempfile::tempdir()?;
        let d2 = tempfile::tempdir()?;
        let lib1 = Library::open(d1.path())?;
        let lib2 = Library::open(d2.path())?;

        let (id1, tok1) = lib1.save_n8n_profile("Prod", "https://N8N.Example/api/v1/")?;
        let (id2, tok2) = lib1.save_n8n_profile("Prod2", "https://n8n.example")?;
        assert_eq!(id1, id2);
        assert_eq!(tok1, tok2);
        assert_eq!(lib1.n8n_profiles()?.len(), 1);
        assert_eq!(lib1.n8n_profiles()?[0].base_url, "https://n8n.example");

        let (_, other_lib_tok) = lib2.save_n8n_profile("Prod", "https://n8n.example")?;
        assert_ne!(tok1, other_lib_tok);
        Ok(())
    }

    #[test]
    fn skill_frontmatter_file_list_and_export_collision_check() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let skill_src = dir.path().join("rust-auditor");
        fs::create_dir_all(skill_src.join("references"))?;
        fs::write(
            skill_src.join("SKILL.md"),
            "---\nname: rust-auditor\ndescription: >\n  Audits Rust crates\n  for bugs and leaks.\n---\n# Guide\n",
        )?;
        fs::write(skill_src.join("references/checklist.md"), "item 1")?;

        let mut lib = Library::open(dir.path())?;
        lib.import(1, &skill_src)?;
        let entry = lib
            .entry_summaries()?
            .into_iter()
            .find(|e| e.kind == EntryKind::Skill)
            .unwrap();
        let detail = lib.entry_detail(entry.id)?.unwrap();
        let meta = detail.skill.unwrap();
        assert_eq!(meta.name.as_deref(), Some("rust-auditor"));
        assert_eq!(
            meta.description.as_deref(),
            Some("Audits Rust crates for bugs and leaks.")
        );
        assert_eq!(meta.files, vec!["SKILL.md", "references/checklist.md"]);

        let export_target = tempfile::tempdir()?;
        let exported = lib.export_skill(entry.id, export_target.path())?;
        assert!(exported.join("SKILL.md").is_file());
        assert!(exported.join("references/checklist.md").is_file());
        // Exporting again to the same folder must fail on name collision.
        assert!(lib.export_skill(entry.id, export_target.path()).is_err());
        Ok(())
    }

    #[test]
    fn unified_tags_work_across_kinds_and_migrate_from_v2() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let wf = dir.path().join("flow.json");
        fs::write(&wf, r#"{"name":"Deploy","nodes":[]}"#)?;
        lib.import(1, &wf)?;
        let wf_id = lib.entry_summaries()?[0].id;
        lib.set_entry_tags(wf_id, &["#DevOps".into(), "n8n".into(), "devops".into()])?;

        let note_id = lib.save_text(
            None,
            1,
            EntryKind::Prompt,
            "Релиз",
            "Текст",
            &parse_tags_input("#DevOps, #AI"),
        )?;
        assert!(lib.search_ids("DevOps")?.contains(&wf_id));
        assert!(lib.search_ids("DevOps")?.contains(&note_id));
        assert_eq!(lib.all_tags()?[0], ("DevOps".into(), 2));

        // Simulate a v2 database with a Joplin tag relation and verify v2 -> v3 backfill.
        lib.db.execute("DELETE FROM entry_tags", [])?;
        lib.db.execute(
            "INSERT INTO joplin_imports(batch, archive) VALUES('b1', 'files/a.jex')",
            [],
        )?;
        lib.db.execute(
            "INSERT INTO joplin_items(batch, item, kind, title, props, entry_id)
             VALUES('b1', 'n1', 1, 'Note', '{}', ?)",
            [note_id],
        )?;
        lib.db.execute(
            "INSERT INTO joplin_items(batch, item, kind, title, props)
             VALUES('b1', 't1', 5, 'MigratedTag', '{}')",
            [],
        )?;
        lib.db.execute(
            "INSERT INTO joplin_items(batch, item, kind, title, props)
             VALUES('b1', 'r1', 6, '', '{\"note_id\":\"N1\",\"tag_id\":\"T1\"}')",
            [],
        )?;
        lib.db.pragma_update(None, "user_version", 2)?;
        drop(lib);

        let reopened = Library::open(dir.path())?;
        assert!(reopened.search_ids("MigratedTag")?.contains(&note_id));
        let detail = reopened.entry_detail(note_id)?.unwrap();
        assert_eq!(detail.summary.tags, vec!["MigratedTag"]);
        Ok(())
    }

    #[test]
    fn hot_backup_creates_restorable_archive_and_entry_export_writes_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let note_id = lib.save_text(
            None,
            1,
            EntryKind::Prompt,
            "My Prompt",
            "Hello {{name}}",
            &["work".into()],
        )?;
        let (tbl_id, _) = lib.snapshot(
            1,
            EntryKind::Table,
            "https://n8n.example/api/v1/data-tables/t1",
            "Users",
            &serde_json::json!({"table":{"columns":[{"name":"id"}]},"rows":[{"id":1}]}),
        )?;
        let (_, tbl_diff) = lib.snapshot(
            1,
            EntryKind::Table,
            "https://n8n.example/api/v1/data-tables/t1",
            "Users",
            &serde_json::json!({"table":{"columns":[{"name":"id"},{"name":"email"}]},"rows":[{"id":1},{"id":2},{"id":3}]}),
        )?;
        let SnapshotChange::Updated(tbl_diff) = tbl_diff else {
            panic!()
        };
        assert!(tbl_diff.contains("+2"));
        assert!(tbl_diff.contains("+колонки: email"));

        let out_dir = tempfile::tempdir()?;
        let backup_path = out_dir.path().join("backup.tar.gz");
        lib.backup_to_archive(&backup_path)?;

        // Unpack the hot backup into a fresh directory and open it as a valid Library.
        let restore_dir = tempfile::tempdir()?;
        let gz = flate2::read::GzDecoder::new(fs::File::open(&backup_path)?);
        let mut archive = tar::Archive::new(gz);
        archive.unpack(restore_dir.path())?;
        let restored = Library::open(restore_dir.path())?;
        assert_eq!(restored.entry_summaries()?.len(), 2);
        assert!(restored.search_ids("work")?.contains(&note_id));

        // Single-entry export for markdown & json.
        let md_out = out_dir.path().join("prompt.md");
        lib.export_entry_file(note_id, &md_out)?;
        assert_eq!(fs::read_to_string(&md_out)?, "Hello {{name}}");
        let json_out = out_dir.path().join("table.json");
        lib.export_entry_file(tbl_id, &json_out)?;
        let exported_json: Value = serde_json::from_str(&fs::read_to_string(&json_out)?)?;
        assert_eq!(exported_json["rows"].as_array().unwrap().len(), 3);
        Ok(())
    }

    #[test]
    fn unchanged_refresh_preserves_revision_history() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut lib = Library::open(d.path())?;
        let (id, _) = lib.snapshot(
            1,
            EntryKind::Workflow,
            "example",
            "original",
            &serde_json::json!({"nodes":[]}),
        )?;
        for i in 0..6 {
            let (_, change) = lib.snapshot(
                1,
                EntryKind::Workflow,
                "example",
                "changed",
                &serde_json::json!({"nodes":[{"name":"new"}]}),
            )?;
            assert_eq!(matches!(change, SnapshotChange::Same), i > 0);
        }
        assert!(lib
            .entry_revisions(id)?
            .iter()
            .any(|r| r.title == "original"));
        Ok(())
    }

    #[test]
    fn document_export_preserves_original_encoding() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut lib = Library::open(d.path())?;
        let f = d.path().join("input.txt");
        let out = d.path().join("output.txt");
        fs::write(&f, [0xcf, 0xf0])?;
        lib.import(1, &f)?;
        lib.export_entry_file(lib.entry_summaries()?[0].id, &out)?;
        assert_eq!(fs::read(out)?, fs::read(f)?);
        Ok(())
    }

    #[test]
    fn backup_restores_empty_directories() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut lib = Library::open(d.path())?;
        let f = d.path().join("project");
        fs::create_dir(&f)?;
        lib.import(1, &f)?;
        let rel = lib.entry_summaries()?[0].asset.clone().unwrap();
        let out = d.path().join("backup.tar.gz");
        lib.backup_to_archive(&out)?;
        let dest = tempfile::tempdir()?;
        tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(out)?))
            .unpack(dest.path())?;
        let restored = Library::open(dest.path())?;
        assert!(restored.root.join(rel).is_dir());
        Ok(())
    }

    #[test]
    fn backup_excludes_concurrent_writers_and_rejects_missing_assets() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let other = Library::open(dir.path())?;
        let dest = dir.path().join("backup.tar.gz");
        fs::write(&dest, b"previous")?;
        let writer = lib.asset_write_guard()?;
        assert!(other.backup_to_archive(&dest).is_err());
        drop(writer);
        let source = dir.path().join("file.md");
        fs::write(&source, "example")?;
        lib.import(1, &source)?;
        let entry = &lib.entry_summaries()?[0];
        let backup = fs::File::open(other.root.join("files"))?;
        backup.try_lock()?;
        lib.trash_entries(&[entry.id])?;
        assert!(lib.purge_trash(&[entry.id]).is_err());
        drop(backup);
        fs::remove_file(lib.root.join(entry.asset.as_ref().unwrap()))?;
        assert!(other.backup_to_archive(&dest).is_err());
        assert_eq!(fs::read(dest)?, b"previous");
        Ok(())
    }

    #[test]
    fn deletion_queue_survives_restart_until_keyring_confirms() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let section = lib.add_section("Test")?;
        lib.save_text(None, section, EntryKind::Credential, "example", "", &[])?;
        let (pid, token) = lib.save_n8n_profile("example", "https://n8n.example")?;
        lib.delete_n8n_profile(pid)?;
        lib.delete_section(section, true)?;
        assert_eq!(lib.pending_deletions()?.len(), 1);
        let tokens = lib.purge_trash(&[lib.trash()?[0].0])?;
        drop(lib);
        let mut reopened = Library::open(dir.path())?;
        assert_eq!(reopened.pending_deletions()?.len(), 2);
        reopened.confirm_deletions(&tokens)?;
        assert_eq!(reopened.pending_deletions()?, vec![token]);
        Ok(())
    }

    #[test]
    fn refuses_future_schema() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let lib = Library::open(dir.path())?;
        lib.db
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)?;
        drop(lib);
        assert!(Library::open(dir.path()).is_err());
        Ok(())
    }

    #[test]
    fn migrate_v5_preserves_search_and_existing_cards() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut old = Library::open(dir.path())?;
        let id = old.save_text(None, 1, EntryKind::Credential, "Legacy", "Notes", &[])?;
        let token = old.entry_detail(id)?.unwrap().summary.token;
        old.db.execute_batch(
            "DROP TABLE credential_secrets;
            DROP INDEX idx_entries_last_used;
            DROP INDEX idx_trash;
            ALTER TABLE entries DROP COLUMN last_used;
            ALTER TABLE entries DROP COLUMN trashed_at;
            ALTER TABLE entries DROP COLUMN fields;
            ALTER TABLE drafts DROP COLUMN fields;
            PRAGMA user_version=5;",
        )?;
        drop(old);
        let lib = Library::open(dir.path())?;
        assert!(lib.search_ids("Notes")?.contains(&id));
        let card = lib.entry_detail(id)?.unwrap();
        assert_eq!(card.summary.token, token);
        assert!(card.fields.login.is_empty());
        assert_eq!(card.summary.last_used, 0);
        assert!(lib.trash()?.is_empty());
        assert_ne!(lib.add_secret(id, "secondary")?, token);
        Ok(())
    }

    #[test]
    fn trash_preserves_named_secrets_until_confirmed_purge() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let section = lib.add_section("work")?;
        let id = lib.save_text(None, section, EntryKind::Credential, "Service", "", &[])?;
        let primary = lib.entry_detail(id)?.unwrap().summary.token;
        let first = lib.add_secret(id, "API")?;
        let other = lib.add_secret(id, "Deploy")?;
        assert!(lib.add_secret(id, " API ").is_err());
        assert!(lib.add_secret(id, "Основной").is_err());
        assert_ne!(first, other);
        assert!(lib.purge_trash(&[id]).is_err());
        lib.trash_entries(&[id])?;
        drop(lib);
        let mut lib = Library::open(dir.path())?;
        assert!(lib.entry_detail(id)?.is_none());
        assert!(lib.entry_summaries()?.is_empty());
        assert!(lib.search_ids("Service")?.is_empty());
        assert!(lib.pending_deletions()?.is_empty());
        lib.restore(id)?;
        assert_eq!(lib.entry_detail(id)?.unwrap().summary.section, section);
        assert!(lib.search_ids("Service")?.contains(&id));
        lib.delete_section(section, true)?;
        lib.restore(id)?;
        let detail = lib.entry_detail(id)?.unwrap();
        assert_eq!(detail.summary.section, 1);
        assert_eq!(
            detail.secrets,
            [
                ("API".into(), first.clone()),
                ("Deploy".into(), other.clone())
            ]
        );
        lib.remove_secret(id, &first)?;
        assert_eq!(lib.pending_deletions()?, [first]);
        lib.trash_entries(&[id])?;
        let tokens = lib.purge_trash(&[id])?;
        assert!(tokens.contains(&primary) && tokens.contains(&other));
        assert_eq!(lib.pending_deletions()?.len(), 3);
        assert!(lib.restore(id).is_err());
        Ok(())
    }

    #[test]
    fn bookmark_and_snippet_fields_survive_draft_save_and_copy() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let mut d = Draft {
            origin: None,
            lock: None,
            conflict: false,
            id: None,
            section: 1,
            kind: EntryKind::Bookmark,
            title: "Website".into(),
            body: "Documentation".into(),
            tags: String::new(),
            fields: EntryFields::default(),
            restored: false,
            dirty_since: None,
        };
        for url in ["", "file:///tmp", "https://name@example.org"] {
            d.fields.url = url.into();
            assert!(lib.save_entry(&d).is_err());
        }
        d.fields.url = "https://www.example.org/guide".into();
        lib.keep_draft(&d)?;
        let slot = draft_slot(None, d.kind);
        assert_eq!(lib.draft(&slot)?.unwrap().fields.url, d.fields.url);
        let link = lib.save_entry(&d)?;
        assert!(lib.draft(&slot)?.is_none());
        assert!(lib.search_ids("example.org")?.contains(&link));
        assert_eq!(lib.full_entry_text(link)?.unwrap(), d.fields.url);
        d.kind = EntryKind::Snippet;
        d.fields = EntryFields {
            language: "rs".into(),
            ..Default::default()
        };
        d.body = "fn main() {\n    work();\n}\n".into();
        let code = lib.save_entry(&d)?;
        assert_eq!(lib.entry_detail(code)?.unwrap().fields.language, "rs");
        assert_eq!(lib.full_entry_text(code)?.unwrap(), d.body);
        d.kind = EntryKind::Credential;
        d.fields = EntryFields {
            login: "operator".into(),
            expires: "2027-02-29".into(),
            ..Default::default()
        };
        assert!(lib.save_entry(&d).is_err());
        d.fields.expires = "2028-02-29".into();
        let card = lib.save_entry(&d)?;
        assert!(lib.search_ids("operator")?.contains(&card));
        Ok(())
    }

    #[test]
    fn schema_nine_upgrade_keeps_drafts_entries_and_keyring_links() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let id = lib.save_text(None, 1, EntryKind::Credential, "name", "saved", &[])?;
        let token = lib.entry_detail(id)?.unwrap().summary.token;
        lib.db.execute(
            "UPDATE entries SET fields=? WHERE id=?",
            params![r#"{"url":"https://example.test/legacycard"}"#, id],
        )?;
        assert!(lib.search_ids("legacycard")?.is_empty());
        lib.db.execute_batch(
            "DROP TRIGGER edit_entry;
            DROP TRIGGER edit_tag_added;
            DROP TRIGGER edit_tag_removed;
            DROP TABLE keyring_slots;
            ALTER TABLE entries DROP COLUMN edit_version;
            ALTER TABLE drafts DROP COLUMN origin;
            PRAGMA user_version=9;",
        )?;
        lib.db.execute("INSERT INTO drafts(slot,section,kind,title,body) VALUES(?,1,'credential','name','draft')",[format!("edit/{id}")])?;
        drop(lib);
        let lib = Library::open(dir.path())?;
        let saved = lib.entry_detail(id)?.unwrap();
        let draft = lib.draft(&format!("edit/{id}"))?.unwrap();
        assert_eq!(draft.body, "draft");
        assert_eq!(draft.origin, Some(saved.origin));
        assert_eq!(saved.body, "saved");
        assert!(lib.search_ids("legacycard")?.contains(&id));
        assert_eq!(lib.keyring_slot(&token)?, (token, false));
        assert!(lib.source.reopen().is_ok());
        Ok(())
    }

    #[test]
    fn stale_draft_cannot_overwrite_an_edit_or_reused_id() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut a = Library::open(dir.path())?;
        let id = a.save_text(None, 1, EntryKind::Snippet, "one", "first", &[])?;
        let mut b = Library::open(dir.path())?;
        let mut d = Draft {
            id: Some(id),
            origin: Some(b.entry_detail(id)?.unwrap().origin),
            section: 1,
            kind: EntryKind::Snippet,
            title: "stale".into(),
            body: "mine".into(),
            tags: String::new(),
            fields: Default::default(),
            dirty_since: None,
            restored: false,
            lock: None,
            conflict: false,
        };
        a.save_text(Some(id), 1, EntryKind::Snippet, "one", "changed", &[])?;
        assert!(b.save_entry(&d).is_err());
        assert_eq!(a.full_entry_text(id)?.unwrap(), "changed");
        a.trash_entries(&[id])?;
        a.purge_trash(&[id])?;
        let new = a.save_text(None, 1, EntryKind::Snippet, "two", "second", &[])?;
        assert_eq!(id, new);
        assert!(b.save_entry(&d).is_err());
        d.conflict = true;
        let copy = b.save_conflict_copy(&d)?;
        assert_eq!(a.full_entry_text(copy)?.unwrap(), "mine");
        assert_eq!(a.full_entry_text(new)?.unwrap(), "second");
        Ok(())
    }

    #[test]
    fn rollback_repairs_missing_current_snapshot_and_keeps_backups_usable() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let csv = dir.path().join("items.CSV");
        fs::write(&csv, "name,count\nitem,5")?;
        lib.import(1, &csv)?;
        for (kind, key) in [(EntryKind::Workflow, "nodes"), (EntryKind::Table, "rows")] {
            let (id, _) = lib.snapshot(1, kind, key, "v1", &serde_json::json!({(key):[]}))?;
            lib.snapshot(1, kind, key, "v2", &serde_json::json!({(key):[{}]}))?;
            let current = lib.entry_detail(id)?.unwrap().summary.asset.unwrap();
            fs::remove_file(lib.root.join(current))?;
            let rev = lib.entry_revisions(id)?[0].id;
            assert_eq!(lib.restore_version(id, rev)?, msg("snapshot.repaired"));
            assert!(lib.entry_revisions(id)?.is_empty());
            for overwrite in [true, false] {
                let path = dir.path().join(format!("{key}-{overwrite}.tar.gz"));
                lib.write_archive(&path, overwrite)?;
                let stage = crate::collections::restore_temp(&path, dir.path())?;
                let copy = Library::open(stage.path())?;
                assert_eq!(copy.entry_detail(id)?.unwrap().summary.title, "v1");
                assert!(copy.entry_revisions(id)?.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn rollback_preserves_damaged_files_and_stops_on_io_errors() -> Result<()> {
        for (kind, key) in [(EntryKind::Workflow, "nodes"), (EntryKind::Table, "rows")] {
            let dir = tempfile::tempdir()?;
            let mut lib = Library::open(dir.path())?;
            let (id, _) = lib.snapshot(1, kind, key, "v1", &serde_json::json!({(key):[]}))?;
            lib.snapshot(1, kind, key, "v2", &serde_json::json!({(key):[{}]}))?;
            let rev = lib.entry_revisions(id)?[0].id;
            let current = lib.entry_detail(id)?.unwrap().summary.asset.unwrap();
            let archive = dir.path().join("last-good.tar.gz");
            lib.backup_to_archive(&archive)?;
            let previous = fs::read(&archive)?;
            let path = lib.root.join(&current);
            fs::remove_file(&path)?;
            fs::create_dir(&path)?;
            assert!(lib.restore_version(id, rev).is_err());
            assert_eq!(lib.entry_detail(id)?.unwrap().summary.title, "v2");
            assert_eq!(lib.entry_revisions(id)?[0].id, rev);
            fs::remove_dir(&path)?;
            let broken = if kind == EntryKind::Workflow {
                "{"
            } else {
                r#"{"rows":false}"#
            };
            fs::write(&path, broken)?;
            let error = lib.backup_to_archive(&archive).unwrap_err();
            assert!(error.to_string().contains(&current));
            assert_eq!(fs::read(&archive)?, previous);
            assert_eq!(lib.restore_version(id, rev)?, msg("snapshot.salvaged"));
            assert_eq!(fs::read_to_string(&path)?, broken);
            lib.backup_to_archive(&archive)?;
            let stage = crate::collections::restore_temp(&archive, dir.path())?;
            let mut copy = Library::open(stage.path())?;
            let detail = copy.entry_detail(id)?.unwrap();
            assert_eq!(detail.summary.title, "v1");
            assert!(detail.revisions.is_empty());
            assert_eq!(detail.damaged_snapshots, [("v2".into(), current.clone())]);
            assert_eq!(fs::read_to_string(copy.root.join(&current))?, broken);
            copy.trash_entries(&[id])?;
            copy.purge_trash(&[id])?;
            assert!(!copy.root.join(&current).exists());
            assert!(path.exists());
        }
        Ok(())
    }

    #[test]
    fn refresh_repairs_missing_snapshot_and_refuses_unreadable_history() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        for (kind, key, source) in [
            (EntryKind::Workflow, "nodes", "wf"),
            (EntryKind::Table, "rows", "table"),
        ] {
            let value = serde_json::json!({(key):[]});
            let (id, _) = lib.snapshot(1, kind, source, "one", &value)?;
            let file = || -> Result<PathBuf> {
                Ok(lib
                    .root
                    .join(lib.entry_detail(id)?.unwrap().summary.asset.unwrap()))
            };
            let old = file()?;
            fs::write(&old, "{")?;
            assert!(lib.snapshot(1, kind, source, "bad", &value).is_err());
            assert_eq!(lib.entry_detail(id)?.unwrap().summary.title, "one");
            fs::remove_file(old)?;
            lib.snapshot(1, kind, source, "two", &value)?;
            assert!(lib.entry_revisions(id)?.is_empty());
            lib.backup_to_archive(&dir.path().join("ok.tar.gz"))?;
            let old = lib
                .root
                .join(lib.entry_detail(id)?.unwrap().summary.asset.unwrap());
            lib.snapshot(1, kind, source, "three", &value)?;
            let rev = lib.entry_revisions(id)?[0].id;
            for broken in ["{", "{}", r#"{"nodes":false,"rows":null}"#] {
                fs::write(&old, broken)?;
                assert!(lib.restore_version(id, rev).is_err());
                assert_eq!(lib.entry_detail(id)?.unwrap().summary.title, "three");
                assert_eq!(lib.entry_revisions(id)?[0].id, rev);
            }
            fs::write(old, serde_json::to_string(&value)?)?;
            lib.restore_version(id, rev)?;
            assert_eq!(lib.entry_detail(id)?.unwrap().summary.title, "two");
        }
        Ok(())
    }

    #[test]
    fn tags_roundtrip_preserves_literal_separators_and_quotes() {
        let tags = vec![
            "Home Lab".into(),
            "one,two".into(),
            "#tag".into(),
            "semi;colon".into(),
            r#"x"y\z"#.into(),
        ];
        assert_eq!(parse_tags_input(&format_tags_input(&tags)), tags);
        assert_eq!(
            parse_tags_input(" #dev  #OPS,Dev;tools"),
            ["dev", "OPS", "tools"]
        );
    }
}
