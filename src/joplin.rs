mod directory;
use crate::i18n::{msg, msg_fmt};
use crate::{
    library::{
        asset_path, replace_entry_tags_tx, unix_now, upsert_fts_row, Library, MAX_IMPORT_BYTES,
        MAX_IMPORT_FILES,
    },
    model::{EntryKind, JoplinAttachment},
};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read, Write},
    os::unix::fs::DirBuilderExt,
    path::{Component, Path, PathBuf},
};

const MAX_TEXT_ITEM_BYTES: u64 = 64 * 1024 * 1024;

struct StagedItem {
    item_id: String,
    kind: i64,
    title: String,
    props_json: String,
    asset: Option<String>,
}

struct StagedNote {
    item_id: String,
    title: String,
    body: String,
    parent_id: String,
    created_at: Option<i64>,
    updated_at: Option<i64>,
}

pub fn is_archive(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jex"))
}

#[derive(Default)]
pub struct Preview {
    pub books: Vec<Book>,
    pub update: bool,
    pub resources: usize,
    pub missing: usize,
}
pub struct Book {
    pub key: String,
    pub label: String,
    pub notes: Vec<NotePreview>,
    pub duplicates: usize,
    pub selected: bool,
}

pub struct NotePreview {
    pub title: String,
    pub excerpt: String,
    pub duplicate: bool,
}
fn existing(db: &rusqlite::Connection, key: &str) -> Result<Option<(i64, bool)>> {
    let mut stmt = db.prepare_cached(
        "SELECT DISTINCT e.id,e.trashed_at IS NOT NULL FROM joplin_items j
         JOIN entries e ON e.id=j.entry_id WHERE j.kind=1 AND j.item=? LIMIT 2",
    )?;
    let ids = stmt
        .query_map([key], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(if ids.len() > 1 {
        Some((0, true))
    } else {
        ids.first().copied()
    })
}

fn complete_batch(db: &rusqlite::Connection, batch: &str) -> Result<bool> {
    // A purged note may already have been recovered in a later partial import.
    Ok(db
        .prepare(
            "SELECT 1 FROM joplin_imports WHERE batch=?1 AND NOT EXISTS (
            SELECT 1 FROM joplin_items old WHERE old.batch=?1 AND old.kind=1
            AND old.entry_id IS NULL AND NOT EXISTS (
                SELECT 1 FROM joplin_items other WHERE other.kind=1
                AND other.item=old.item AND other.entry_id IS NOT NULL
            )
        )",
        )?
        .exists([batch])?)
}

#[cfg(test)]
fn import(library: &mut Library, source: &Path) -> Result<String> {
    import_with(library, source, Some)
}

pub fn import_with(
    library: &mut Library,
    source: &Path,
    choose: impl FnOnce(Preview) -> Option<Preview>,
) -> Result<String> {
    let converted = if is_archive(source) {
        None
    } else {
        Some(directory::convert(source, &library.root)?)
    };
    let input = converted.as_ref().map_or(source, |f| f.path());
    let _guard = library.asset_write_guard()?;
    let root = library.root.canonicalize()?;
    let meta = fs::symlink_metadata(input)?;
    ensure!(!meta.is_symlink(), msg("error.jex_symlink"));
    ensure!(meta.is_file(), msg("error.jex_location"));
    ensure!(meta.len() <= MAX_IMPORT_BYTES, msg("error.jex_size"));
    let source_real = input.canonicalize()?;
    ensure!(!source_real.starts_with(&root), msg("error.jex_location"));

    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(msg("jex.archive"));
    let prefix = format!("Joplin — {} — ", readable_name(stem, msg("jex.archive")));
    let stage = tempfile::Builder::new()
        .prefix(&prefix)
        .tempdir_in(root.join("files"))?;
    let original = stage.path().join("original.jex");

    // Copy archive while hashing so deduplication and integrity checks run on our own copy.
    let (mut batch, archive_size) = copy_and_hash(&source_real, &original)?;

    // Fast read-only duplicate check before unpacking the archive.
    if complete_batch(&library.db, &batch)? {
        return Ok(msg("jex.duplicate").into());
    }

    let mut archive_rel = original
        .strip_prefix(&root)?
        .to_str()
        .context(msg("error.archive_path"))?
        .to_owned();

    // Unpack and parse the entire archive before acquiring SQLite's write lock so UI writes stay responsive.
    let mut staged_items: Vec<StagedItem> = Vec::new();
    let mut folders: HashMap<String, (String, String)> = HashMap::new();
    let mut folder_order: Vec<String> = Vec::new();
    let mut notes: Vec<StagedNote> = Vec::new();
    let mut binaries: HashMap<String, PathBuf> = HashMap::new();
    let mut members: HashSet<String> = HashSet::new();
    let mut tar_entries = 0usize;

    {
        let file = fs::File::open(&original)?;
        let mut archive = tar::Archive::new(file);
        for entry_res in archive.entries()? {
            tar_entries += 1;
            ensure!(
                tar_entries <= MAX_IMPORT_FILES,
                msg_fmt(
                    "error.jex_count",
                    &[("limit", &MAX_IMPORT_FILES.to_string())]
                )
            );
            let mut entry = entry_res.context(msg("error.jex_tar"))?;
            let entry_type = entry.header().entry_type();
            if entry_type.is_dir() {
                let raw_path = entry.path()?.into_owned();
                normalize_tar_path(&raw_path)?;
                continue;
            }
            ensure!(entry_type.is_file(), msg("error.jex_path"));
            let raw_path = entry.path()?.into_owned();
            let name = normalize_tar_path(&raw_path)?;
            let size = entry.header().size()?;
            ensure!(size <= archive_size, msg("error.jex_file_size"));
            ensure!(
                members.insert(name.clone()),
                msg_fmt("error.jex_duplicate", &[("name", &name)])
            );

            if let Some(item_id) = match_object_name(&name) {
                ensure!(size <= MAX_TEXT_ITEM_BYTES, msg("error.jex_note_size"));
                let mut content = String::new();
                entry
                    .read_to_string(&mut content)
                    .context(msg("error.jex_encoding"))?;
                let parsed = parse_item(&content, &item_id)?;
                let props_json = serde_json::to_string(&parsed.props)?;
                if parsed.kind == 1 {
                    let parent_id = parsed
                        .props
                        .get("parent_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let created_at = parse_joplin_timestamp(&parsed.props, "user_created_time")
                        .or_else(|| parse_joplin_timestamp(&parsed.props, "created_time"));
                    let updated_at = parse_joplin_timestamp(&parsed.props, "user_updated_time")
                        .or_else(|| parse_joplin_timestamp(&parsed.props, "updated_time"))
                        .or(created_at);
                    notes.push(StagedNote {
                        item_id: item_id.clone(),
                        title: parsed.title.clone(),
                        body: parsed.body,
                        parent_id,
                        created_at,
                        updated_at,
                    });
                } else if parsed.kind == 2 {
                    let title = if parsed.title.is_empty() {
                        msg("jex.untitled").to_owned()
                    } else {
                        parsed.title.clone()
                    };
                    let parent_id = parsed
                        .props
                        .get("parent_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    folder_order.push(item_id.clone());
                    folders.insert(item_id.clone(), (title, parent_id));
                }
                staged_items.push(StagedItem {
                    item_id,
                    kind: parsed.kind,
                    title: parsed.title,
                    props_json,
                    asset: None,
                });
            } else if let Some(item_id) = match_resource_name(&name) {
                ensure!(
                    !binaries.contains_key(&item_id),
                    msg_fmt("error.jex_duplicate_id", &[("id", &item_id)])
                );
                let att_dir = stage.path().join(msg("jex.attachments"));
                fs::create_dir_all(&att_dir)?;
                let dest = att_dir.join(&item_id);
                let mut out = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&dest)?;
                io::copy(&mut entry, &mut out)?;
                binaries.insert(item_id, dest);
            }
        }
    }

    ensure!(!staged_items.is_empty(), msg("error.jex_empty"));

    // Rename extracted resource binaries to readable filenames before starting the DB transaction.
    let mut resource_count = 0usize;
    let mut missing = 0usize;
    let mut used_binaries: HashSet<String> = HashSet::new();
    for item in &mut staged_items {
        if item.kind != 4 {
            continue;
        }
        resource_count += 1;
        let Some(src_path) = binaries.get(&item.item_id) else {
            missing += 1;
            continue;
        };
        used_binaries.insert(item.item_id.clone());
        let props: Value = serde_json::from_str(&item.props_json).unwrap_or(Value::Null);
        let candidate = props["filename"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(item.title.as_str());
        let clean = readable_name(candidate, msg("jex.attachment"));
        let p = Path::new(&clean);
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(msg("jex.attachment"));
        let raw_ext = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| format!(".{e}"))
            .or_else(|| {
                props["file_extension"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|e| format!(".{e}"))
            })
            .unwrap_or_default();
        let suffix = if is_safe_extension(&raw_ext) {
            raw_ext
        } else {
            String::new()
        };
        let dest = src_path.with_file_name(format!("{stem} — {}{suffix}", item.item_id));
        fs::rename(src_path, &dest)?;
        let rel = dest
            .strip_prefix(&root)?
            .to_str()
            .context(msg("error.attachment_path"))?
            .to_owned();
        item.asset = Some(rel);
    }
    // Remove unreferenced binaries extracted from `resources/` that had no metadata object.
    for (item_id, path) in &binaries {
        if !used_binaries.contains(item_id) {
            let _ = fs::remove_file(path);
        }
    }

    let mut books = std::collections::BTreeMap::new();
    let mut matches = HashMap::new();
    let db_version = library
        .db
        .query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))?;
    for note in &notes {
        let book = books.entry(note.parent_id.clone()).or_insert_with(|| Book {
            key: note.parent_id.clone(),
            label: String::new(),
            notes: Vec::new(),
            duplicates: 0,
            selected: true,
        });
        if let Some((id, blocked)) = existing(&library.db, &note.item_id)? {
            book.duplicates += 1;
            matches.insert(note.item_id.clone(), (id, blocked));
        }
        book.notes.push(NotePreview {
            title: note.title.chars().take(120).collect(),
            excerpt: note
                .body
                .chars()
                .take(140)
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            duplicate: matches.contains_key(&note.item_id),
        });
    }
    for book in books.values_mut() {
        let mut cur = book.key.as_str();
        let mut labels = Vec::new();
        while let Some((title, parent)) = folders.get(cur) {
            ensure!(labels.len() < 128, msg("error.jex_cycle"));
            labels.push(title.as_str());
            cur = parent;
        }
        labels.reverse();
        book.label = if labels.is_empty() {
            msg("nav.inbox").to_string()
        } else {
            labels.join(crate::workspace::SEP)
        };
    }
    ensure!(!books.is_empty(), msg("error.jex_empty"));
    let mut books: Vec<_> = books.into_values().collect();
    books.sort_by(|a, b| a.label.cmp(&b.label));
    let Some(choice) = choose(Preview {
        books,
        update: false,
        resources: resource_count,
        missing,
    }) else {
        return Ok(msg("import.cancelled").into());
    };
    let selected: HashSet<_> = choice
        .books
        .iter()
        .filter(|b| b.selected)
        .map(|b| b.key.as_str())
        .collect();
    let total = notes.len();
    notes.retain(|n| {
        selected.contains(n.parent_id.as_str())
            && matches
                .get(&n.item_id)
                .is_none_or(|(_, blocked)| choice.update && !blocked)
    });
    if notes.is_empty() {
        return Ok(msg("jex.duplicate").into());
    }
    let mut needed = HashSet::new();
    let mut used_folders = HashSet::new();
    for note in &notes {
        needed.insert(note.item_id.clone());
        needed.extend(referenced_ids(&note.body));
        let mut cur = note.parent_id.as_str();
        while let Some((_, parent)) = folders.get(cur) {
            if !used_folders.insert(cur.to_owned()) {
                break;
            }
            cur = parent;
        }
    }
    folder_order.retain(|id| used_folders.contains(id));
    folders.retain(|id, _| used_folders.contains(id));
    if total != notes.len() {
        let accepted: HashSet<_> = notes.iter().map(|n| n.item_id.as_str()).collect();
        let mut digest = Sha256::new();
        digest.update(batch.as_bytes());
        for note in &notes {
            digest.update(note.item_id.as_bytes());
        }
        batch = format!("{:x}", digest.finalize());
        let mut tags = HashSet::new();
        for item in staged_items.iter().filter(|i| i.kind == 6) {
            let props: Value = serde_json::from_str(&item.props_json)?;
            if props["note_id"]
                .as_str()
                .is_some_and(|id| accepted.contains(id))
            {
                tags.insert(item.item_id.clone());
                if let Some(id) = props["tag_id"].as_str() {
                    tags.insert(id.to_ascii_lowercase());
                }
            }
        }
        for item in &staged_items {
            if item.kind == 4 && !needed.contains(&item.item_id) {
                if let Some(asset) = &item.asset {
                    fs::remove_file(root.join(asset))?;
                }
            }
        }
        staged_items.retain(|item| match item.kind {
            1 => accepted.contains(item.item_id.as_str()),
            2 => used_folders.contains(&item.item_id),
            4 => needed.contains(&item.item_id),
            5 | 6 => tags.contains(&item.item_id),
            _ => false,
        });
        resource_count = staged_items.iter().filter(|i| i.kind == 4).count();
        missing = staged_items
            .iter()
            .filter(|i| i.kind == 4 && i.asset.is_none())
            .count();
    }
    if complete_batch(&library.db, &batch)? {
        return Ok(msg("jex.duplicate").into());
    }
    if library
        .db
        .prepare("SELECT 1 FROM joplin_imports WHERE batch=?")?
        .exists([&batch])?
    {
        // Keep the remaining notes and their original attachment paths intact.
        batch = format!("{batch}-{:032x}", rand::random::<u128>());
    }
    if total != notes.len() || converted.is_some() {
        fs::remove_file(&original)?;
        let manifest = stage.path().join("import.json");
        fs::write(
            &manifest,
            serde_json::to_vec(&serde_json::json!({"batch":batch,"notes":notes.len()}))?,
        )?;
        archive_rel = manifest
            .strip_prefix(&root)?
            .to_str()
            .context(msg("error.attachment_path"))?
            .to_owned();
    }
    let tx = library
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure!(
        tx.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))? == db_version,
        msg("import.changed")
    );
    tx.execute(
        "INSERT INTO joplin_imports(batch, archive) VALUES(?, ?)",
        params![&batch, &archive_rel],
    )?;
    for item in &staged_items {
        tx.execute(
            "INSERT INTO joplin_items(batch, item, kind, title, props, asset)
             VALUES(?, ?, ?, ?, ?, ?)",
            params![
                &batch,
                &item.item_id,
                item.kind,
                &item.title,
                &item.props_json,
                item.asset.as_deref()
            ],
        )?;
    }

    // Build section hierarchy with cycle detection and collision suffixes.
    let mut sections: HashMap<String, (i64, String)> = HashMap::new();
    for folder_id in &folder_order {
        resolve_section(&tx, &batch, folder_id, &folders, &mut sections)?;
    }

    // Preload tags by note_id so FTS5 indexes Joplin tags right away.
    let note_tags = load_batch_tags(&tx, &batch)?;
    let now = unix_now();
    for note in &notes {
        let dest_section = if note.parent_id.is_empty() {
            1
        } else {
            resolve_section(&tx, &batch, &note.parent_id, &folders, &mut sections)?
        };
        let display_title = if note.title.is_empty() {
            msg("jex.untitled")
        } else {
            note.title.as_str()
        };
        let created_at = note.created_at.unwrap_or(now);
        let updated_at = note.updated_at.unwrap_or(created_at);
        let source = format!("joplin:{batch}:{}", note.item_id);
        let entry_id = if let Some(&(id, _)) = matches.get(&note.item_id) {
            ensure!(
                !tx.prepare("SELECT 1 FROM drafts WHERE slot=?")?
                    .exists([format!("edit/{id}")])?,
                msg("import.draft")
            );
            crate::workspace::snapshot(&tx, id, display_title, &note.body, true)?;
            tx.execute(
                "UPDATE entries SET title=?,body=?,source=?,updated_at=? WHERE id=?",
                params![display_title, note.body, source, updated_at, id],
            )?;
            id
        } else {
            tx.execute(
                "INSERT INTO entries(section, kind, title, body, source, created_at, updated_at)
               VALUES(?, ?, ?, ?, ?, ?, ?)",
                params![
                    dest_section,
                    EntryKind::Joplin.as_db_str(),
                    display_title,
                    note.body,
                    source,
                    created_at,
                    updated_at
                ],
            )?;
            tx.last_insert_rowid()
        };
        tx.execute(
            "UPDATE joplin_items SET entry_id = ? WHERE batch = ? AND item = ?",
            params![entry_id, &batch, &note.item_id],
        )?;
        let tags = note_tags
            .get(&note.item_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        replace_entry_tags_tx(&tx, entry_id, tags)?;
        upsert_fts_row(&tx, entry_id, display_title, &note.body, tags)?;
    }

    tx.commit()?;
    let _ = stage.keep();

    let mut summary = msg_fmt(
        "jex.result",
        &[
            ("folders", &folders.len().to_string()),
            ("notes", &notes.len().to_string()),
            (
                "attachments",
                &(resource_count.saturating_sub(missing)).to_string(),
            ),
        ],
    );
    if missing > 0 {
        summary.push_str(&msg_fmt(
            "jex.missing",
            &[("missing", &missing.to_string())],
        ));
    }
    Ok(summary)
}

fn scan_joplin_refs(body: &str, mut on_ref: impl FnMut(usize, usize, &str)) {
    let bytes = body.as_bytes();
    let mut i = 0;
    while i + 34 <= bytes.len() {
        if bytes[i] == b':' && bytes[i + 1] == b'/' {
            let slice = &bytes[i + 2..i + 34];
            if slice.iter().all(|b| b.is_ascii_hexdigit())
                && (i + 34 == bytes.len() || !bytes[i + 34].is_ascii_alphanumeric())
            {
                let hex = std::str::from_utf8(slice).unwrap();
                on_ref(i, i + 34, hex);
                i += 34;
                continue;
            }
        }
        i += 1;
    }
}

/// Extract unique lowercase 32-hex IDs referenced via `:/<32hex>` in a note body.
pub fn referenced_ids(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    scan_joplin_refs(body, |_, _, hex| {
        let id = hex.to_ascii_lowercase();
        if seen.insert(id.clone()) {
            out.push(id);
        }
    });
    out
}

/// Rewrite Joplin `:/<32hex>` markdown links to `joplin://<32hex>` for in-app navigation.
pub fn rewrite_links_for_markdown(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut last = 0;
    scan_joplin_refs(body, |start, end, hex| {
        out.push_str(&body[last..start]);
        out.push_str("joplin://");
        out.push_str(&hex.to_ascii_lowercase());
        last = end;
    });
    out.push_str(&body[last..]);
    out
}

fn preview_dir(root: &Path) -> PathBuf {
    root.join(".preview")
}

/// Write an offline HTML preview file inside the library's private `0700` `.preview` directory
/// with `0600` file permissions and a strict CSP blocking remote loads.
pub fn write_offline_html_preview(
    root: &Path,
    entry_id: i64,
    title: &str,
    body: &str,
    attachments: &[JoplinAttachment],
) -> Result<PathBuf> {
    let dir = preview_dir(root);
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&dir)?;

    let mut urls: HashMap<String, String> = HashMap::new();
    for att in attachments {
        if let Some(rel) = &att.asset {
            if let Ok(path) = asset_path(root, rel) {
                if let Ok(url) = url::Url::from_file_path(&path) {
                    urls.insert(att.item_id.to_ascii_lowercase(), url.into());
                }
            }
        }
    }

    let mut rewritten = String::with_capacity(body.len());
    let mut last = 0;
    scan_joplin_refs(body, |start, end, hex| {
        let key = hex.to_ascii_lowercase();
        if let Some(url) = urls.get(&key) {
            rewritten.push_str(&body[last..start]);
            rewritten.push_str(url);
            last = end;
        }
    });
    rewritten.push_str(&body[last..]);
    let html_body = strip_meta_refresh(&rewritten);

    let escaped_title = html_escape(title);
    let doc = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src file: data:; style-src 'unsafe-inline';\">\
         <title>{escaped_title} — WorkStash</title>\
         <style>body{{max-width:860px;margin:28px auto;padding:0 20px;font-family:system-ui,sans-serif;line-height:1.55;}}\
         img{{max-width:100%;height:auto;}}pre{{overflow-x:auto;padding:12px;border-radius:6px;background:#f4f4f4;}}</style>\
         </head><body><h1>{escaped_title}</h1>{html_body}</body></html>"
    );
    let path = dir.join(format!("joplin-{entry_id}.html"));
    // NamedTempFile creates with mode 0600 on Unix and atomically replaces the target path.
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
    tmp.write_all(doc.as_bytes())?;
    tmp.persist(&path)?;
    Ok(path)
}

pub fn remove_html_preview(root: &Path, entry_id: i64) {
    let _ = fs::remove_file(preview_dir(root).join(format!("joplin-{entry_id}.html")));
}

pub fn cleanup_html_previews(root: &Path) {
    let _ = fs::remove_dir_all(preview_dir(root));
}

fn strip_meta_refresh(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0;
    while let Some(rel_start) = lower[cursor..].find("<meta") {
        let start = cursor + rel_start;
        let Some(rel_end) = lower[start..].find('>') else {
            break;
        };
        let end = start + rel_end + 1;
        let tag_lower = &lower[start..end];
        if tag_lower.contains("http-equiv") && tag_lower.contains("refresh") {
            out.push_str(&html[cursor..start]);
        } else {
            out.push_str(&html[cursor..end]);
        }
        cursor = end;
    }
    out.push_str(&html[cursor..]);
    out
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn copy_and_hash(src: &Path, dst: &Path) -> Result<(String, u64)> {
    let mut input = fs::File::open(src)?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        ensure!(total <= MAX_IMPORT_BYTES, msg("error.jex_size"));
        output.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
    }
    output.flush()?;
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok((hex, total))
}

fn normalize_tar_path(path: &Path) -> Result<String> {
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => {
                let s = seg.to_str().context(msg("error.jex_name"))?;
                parts.push(s);
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!(msg("error.jex_path"));
            }
        }
    }
    ensure!(!parts.is_empty(), msg("error.jex_empty_path"));
    Ok(parts.join("/"))
}

fn is_hex32(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn match_object_name(name: &str) -> Option<String> {
    if name.contains('/') {
        return None;
    }
    let stem = name.strip_suffix(".md")?;
    is_hex32(stem).then(|| stem.to_ascii_lowercase())
}

fn match_resource_name(name: &str) -> Option<String> {
    let rest = name.strip_prefix("resources/")?;
    if rest.contains('/') {
        return None;
    }
    let id_part = rest.split('.').next()?;
    is_hex32(id_part).then(|| id_part.to_ascii_lowercase())
}

fn readable_name(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\') || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c == ' ' || c == '.');
    let truncated: String = trimmed.chars().take(45).collect();
    if truncated.is_empty() {
        fallback.to_owned()
    } else {
        truncated
    }
}

fn is_safe_extension(ext: &str) -> bool {
    let Some(rest) = ext.strip_prefix('.') else {
        return false;
    };
    (1..=12).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_alphanumeric())
}

struct ParsedItem {
    kind: i64,
    title: String,
    body: String,
    props: Map<String, Value>,
}

fn parse_item(content: &str, expected: &str) -> Result<ParsedItem> {
    let normalized = content.replace("\r\n", "\n");
    let mut lines: Vec<&str> = normalized.trim_end_matches('\n').split('\n').collect();
    let mut props = Map::new();
    while let Some(&last) = lines.last() {
        if last.trim().is_empty() {
            break;
        }
        lines.pop();
        let Some((key, value)) = last.split_once(':') else {
            bail!(msg_fmt("error.jex_field", &[("id", expected)]));
        };
        props.insert(
            key.trim().to_owned(),
            Value::String(unescape_joplin_prop(value.trim())),
        );
    }
    let id_ok = props
        .get("id")
        .and_then(Value::as_str)
        .is_some_and(|id| id.eq_ignore_ascii_case(expected));
    let kind: i64 = props
        .get("type_")
        .and_then(Value::as_str)
        .and_then(|s| s.parse().ok())
        .context(msg_fmt("error.jex_id", &[("id", expected)]))?;
    ensure!(id_ok, msg_fmt("error.jex_id", &[("id", expected)]));
    if !lines.is_empty() {
        lines.pop();
    }
    let title = lines.first().copied().unwrap_or("").to_owned();
    let body = if lines.len() > 2 {
        lines[2..].join("\n")
    } else {
        String::new()
    };
    Ok(ParsedItem {
        kind,
        title,
        body,
        props,
    })
}

fn unescape_joplin_prop(input: &str) -> String {
    // Joplin escapes newlines only in metadata (`\n`, `\r`), while `\\n` represents literal `\n`.
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'\\' {
                i += 1;
            }
            let slashes = i - start;
            if i < bytes.len() && (bytes[i] == b'n' || bytes[i] == b'r') {
                if slashes == 1 {
                    out.push(if bytes[i] == b'n' { '\n' } else { '\r' });
                } else {
                    for _ in 0..(slashes - 1) {
                        out.push('\\');
                    }
                    out.push(bytes[i] as char);
                }
                i += 1;
            } else {
                for _ in 0..slashes {
                    out.push('\\');
                }
            }
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn add_unique_section(tx: &rusqlite::Transaction<'_>, label: &str) -> Result<(i64, String)> {
    let mut name = label.to_owned();
    let mut idx = 1usize;
    while tx
        .query_row("SELECT 1 FROM sections WHERE name = ?", [&name], |_| Ok(()))
        .optional()?
        .is_some()
    {
        idx += 1;
        name = format!("{label} ({idx})");
    }
    tx.execute("INSERT INTO sections(name) VALUES(?)", [&name])?;
    Ok((tx.last_insert_rowid(), name))
}

fn resolve_section(
    tx: &rusqlite::Transaction<'_>,
    batch: &str,
    start_id: &str,
    folders: &HashMap<String, (String, String)>,
    sections: &mut HashMap<String, (i64, String)>,
) -> Result<i64> {
    let mut chain = Vec::new();
    let mut seen = HashSet::new();
    let mut cur = start_id;
    while folders.contains_key(cur) && !sections.contains_key(cur) {
        ensure!(seen.insert(cur.to_owned()), msg("error.jex_cycle"));
        chain.push(cur.to_owned());
        cur = folders[cur].1.as_str();
    }
    let mut parent = sections.get(cur).cloned();
    for child in chain.into_iter().rev() {
        let title = &folders[&child].0;
        let label = match &parent {
            Some((_, pname)) => format!("{pname} › {title}"),
            None => title.clone(),
        };
        let existing: Option<(i64, String)> = tx
            .query_row(
                "SELECT s.id,s.name FROM sections s JOIN joplin_items j ON j.section_id=s.id
             WHERE j.kind=2 AND j.item=? ORDER BY j.rowid DESC LIMIT 1",
                [&child],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let created = if let Some(section) = existing {
            section
        } else {
            let created = add_unique_section(tx, &label)?;
            crate::workspace::set_section(
                tx,
                created.0,
                &crate::workspace::Section {
                    parent: parent.map(|p| p.0),
                    ..Default::default()
                },
            )?;
            created
        };
        tx.execute(
            "UPDATE joplin_items SET section_id = ? WHERE batch = ? AND item = ?",
            params![created.0, batch, &child],
        )?;
        sections.insert(child, created.clone());
        parent = Some(created);
    }
    Ok(parent.map_or(1, |(id, _)| id))
}

fn parse_joplin_timestamp(props: &Map<String, Value>, key: &str) -> Option<i64> {
    let raw = props.get(key)?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(num) = raw.parse::<i64>() {
        if num <= 0 {
            return None;
        }
        return Some(if num > 10_000_000_000 {
            num / 1000
        } else {
            num
        });
    }
    if !raw.is_ascii() {
        return None;
    }
    let normalized = if raw.len() == 17 && raw.ends_with('Z') {
        format!("{}:00Z", &raw[..16])
    } else {
        raw.to_owned()
    };
    let raw = normalized.as_str();
    let bytes = raw.as_bytes();
    if bytes.len() < 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i64 = raw[0..4].parse().ok()?;
    let month: u32 = raw[5..7].parse().ok()?;
    let day: u32 = raw[8..10].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (hour, min, sec) = if bytes.len() >= 19 && (bytes[10] == b'T' || bytes[10] == b' ') {
        if bytes[13] != b':' || bytes[16] != b':' {
            return None;
        }
        let h: i64 = raw[11..13].parse().ok()?;
        let m: i64 = raw[14..16].parse().ok()?;
        let s: i64 = raw[17..19].parse().ok()?;
        if !(0..24).contains(&h) || !(0..60).contains(&m) || !(0..=60).contains(&s) {
            return None;
        }
        (h, m, s)
    } else {
        (0, 0, 0)
    };
    let days = days_from_civil(year, month as i64, day as i64);
    Some(days * 86_400 + hour * 3600 + min * 60 + sec)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn load_batch_tags(
    tx: &rusqlite::Transaction<'_>,
    batch: &str,
) -> Result<HashMap<String, Vec<String>>> {
    let mut stmt = tx.prepare(
        "SELECT json_extract(rel.props, '$.note_id'), t.title
         FROM joplin_items rel
         JOIN joplin_items t
           ON t.batch = rel.batch AND t.item = lower(json_extract(rel.props, '$.tag_id'))
         WHERE rel.batch = ? AND rel.kind = 6
         ORDER BY t.title",
    )?;
    let rows = stmt.query_map([batch], |r| {
        Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for row in rows {
        let (note_id, tag) = row?;
        if let Some(id) = note_id {
            map.entry(id.to_ascii_lowercase()).or_default().push(tag);
        }
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &str = "00000000000000000000000000000001";
    const CHILD: &str = "00000000000000000000000000000002";
    const NOTE: &str = "00000000000000000000000000000003";
    const NEXT: &str = "00000000000000000000000000000004";
    const TAG: &str = "00000000000000000000000000000005";
    const REL: &str = "00000000000000000000000000000006";
    const RES: &str = "00000000000000000000000000000007";

    fn serialized(id: &str, kind: i64, title: &str, body: &str, props: &[(&str, &str)]) -> Vec<u8> {
        let mut parts = Vec::new();
        if !title.is_empty() {
            parts.push(title.to_owned());
        }
        if !body.is_empty() {
            parts.push(body.to_owned());
        }
        let mut meta = vec![format!("id: {id}"), format!("type_: {kind}")];
        for (k, v) in props {
            meta.push(format!("{k}: {v}"));
        }
        parts.push(meta.join("\n"));
        parts.join("\n\n").into_bytes()
    }

    fn make_archive(path: &Path, items: &[(&str, Vec<u8>)]) -> Result<()> {
        let file = fs::File::create(path)?;
        let mut builder = tar::Builder::new(file);
        for (name, data) in items {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_cksum();
            builder.append_data(&mut header, *name, data.as_slice())?;
        }
        builder.finish()?;
        Ok(())
    }

    #[test]
    fn round_trip_hierarchy_tags_fts_and_attachments() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let archive = dir.path().join("export.jex");
        let body = format!("## Заголовок\n\n[Следующая](:/{NEXT})\n\n![Пиксель](:/{RES})");
        let items = vec![
            (
                "00000000000000000000000000000002.md",
                serialized(CHILD, 2, "Сервер", "", &[("parent_id", FOLDER)]),
            ),
            (
                "00000000000000000000000000000001.md",
                serialized(FOLDER, 2, "Дом", "", &[]),
            ),
            (
                "00000000000000000000000000000003.md",
                serialized(
                    NOTE,
                    1,
                    "Команды",
                    &body,
                    &[("parent_id", CHILD), ("updated_time", "2020-01-01")],
                ),
            ),
            (
                "00000000000000000000000000000004.md",
                serialized(
                    NEXT,
                    1,
                    "HTML",
                    "<p><b>Стиль</b></p>",
                    &[
                        ("parent_id", CHILD),
                        ("markup_language", "2"),
                        ("is_todo", "1"),
                    ],
                ),
            ),
            (
                "00000000000000000000000000000005.md",
                serialized(TAG, 5, "LinuxTag", "", &[]),
            ),
            (
                "00000000000000000000000000000006.md",
                serialized(REL, 6, "", "", &[("note_id", NOTE), ("tag_id", TAG)]),
            ),
            (
                "00000000000000000000000000000007.md",
                serialized(RES, 4, "dot.png", "", &[("file_extension", "png")]),
            ),
            (
                "resources/00000000000000000000000000000007.png",
                b"PNGDATA".to_vec(),
            ),
        ];
        make_archive(&archive, &items)?;

        let msg = import(&mut lib, &archive)?;
        assert!(msg.contains("Блокноты: 2, заметки: 2, вложения: 1."));
        let dup = import(&mut lib, &archive)?;
        assert!(dup.contains("уже импортирован"));

        // Verify hierarchy, tags in FTS5, metadata, and attachments.
        let sections = lib.sections()?;
        assert!(sections.iter().any(|(_, n)| n == "Дом › Сервер"));
        let tag_hits = lib.search_ids("LinuxTag")?;
        assert_eq!(tag_hits.len(), 1);
        let note_id = *tag_hits.iter().next().unwrap();
        let detail = lib.entry_detail(note_id)?.unwrap();
        assert_eq!(detail.summary.tags, vec!["LinuxTag"]);
        let meta = detail.joplin.unwrap();
        assert_eq!(meta.attachments.len(), 1);
        let (att_path, _) = lib.joplin_attachment(&meta.batch, RES)?.unwrap();
        assert_eq!(fs::read(att_path)?, b"PNGDATA");
        let target = lib.joplin_target_entry(&meta.batch, NEXT)?.unwrap();
        let next_detail = lib.entry_detail(target)?.unwrap();
        let next_meta = next_detail.joplin.unwrap();
        assert!(next_meta.is_html);
        assert!(next_meta.is_todo);
        assert!(!next_meta.todo_completed);
        Ok(())
    }

    #[test]
    fn missing_attachment_reported_and_link_rewriting_works() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let archive = dir.path().join("missing.jex");
        let items = vec![
            (
                "00000000000000000000000000000003.md",
                serialized(NOTE, 1, "Note", &format!("See [x](:/{RES})"), &[]),
            ),
            (
                "00000000000000000000000000000007.md",
                serialized(RES, 4, "dot.png", "", &[("file_extension", "png")]),
            ),
        ];
        make_archive(&archive, &items)?;
        let msg = import(&mut lib, &archive)?;
        assert!(msg.contains("отсутствуют файлы вложений: 1"));
        assert_eq!(
            rewrite_links_for_markdown(&format!("See [x](:/{RES})")),
            format!("See [x](joplin://{RES})")
        );
        Ok(())
    }

    #[test]
    fn cyclic_notebooks_roll_back_cleanly() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let archive = dir.path().join("cycle.jex");
        let items = vec![
            (
                "00000000000000000000000000000001.md",
                serialized(FOLDER, 2, "A", "", &[("parent_id", CHILD)]),
            ),
            (
                "00000000000000000000000000000002.md",
                serialized(CHILD, 2, "B", "", &[("parent_id", FOLDER)]),
            ),
        ];
        make_archive(&archive, &items)?;
        assert!(import(&mut lib, &archive).is_err());
        assert_eq!(fs::read_dir(lib.root.join("files"))?.count(), 0);
        assert!(lib.entry_summaries()?.is_empty());
        Ok(())
    }

    #[test]
    fn html_preview_is_private_handles_uppercase_refs_and_cleans_up() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let archive = dir.path().join("html.jex");
        let upper_res = RES.to_ascii_uppercase();
        let upper_note = NOTE.to_ascii_uppercase();
        let upper_tag = TAG.to_ascii_uppercase();
        let body = format!(
            "<meta http-equiv=\"refresh\" content=\"0;url=https://evil.example\">\
             <p><img src=\":/{upper_res}\"></p>"
        );
        let items = vec![
            (
                "00000000000000000000000000000003.md",
                serialized(
                    NOTE,
                    1,
                    "Веб-клип",
                    &body,
                    &[
                        ("markup_language", "2"),
                        ("user_created_time", "2023-05-10T12:30:00.000Z"),
                        ("user_updated_time", "2024-01-02T03:04:05.000Z"),
                    ],
                ),
            ),
            (
                "00000000000000000000000000000005.md",
                serialized(TAG, 5, "КлипТег", "", &[]),
            ),
            (
                "00000000000000000000000000000006.md",
                serialized(
                    REL,
                    6,
                    "",
                    "",
                    &[("note_id", &upper_note), ("tag_id", &upper_tag)],
                ),
            ),
            (
                "00000000000000000000000000000007.md",
                serialized(RES, 4, "pic.png", "", &[("file_extension", "png")]),
            ),
            (
                "resources/00000000000000000000000000000007.png",
                b"PNGDATA".to_vec(),
            ),
        ];
        make_archive(&archive, &items)?;
        import(&mut lib, &archive)?;

        let summaries = lib.entry_summaries()?;
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].created_at, 1_683_721_800);
        assert_eq!(summaries[0].updated_at, 1_704_164_645);

        let entry_id = summaries[0].id;
        let detail = lib.entry_detail(entry_id)?.unwrap();
        assert_eq!(detail.summary.tags, vec!["КлипТег"]);
        let meta = detail.joplin.unwrap();

        let preview_path = write_offline_html_preview(
            &lib.root,
            entry_id,
            &detail.summary.title,
            &detail.body,
            &meta.attachments,
        )?;
        assert!(preview_path.starts_with(lib.root.join(".preview")));
        let dir_mode = fs::metadata(preview_path.parent().unwrap())?
            .permissions()
            .mode()
            & 0o777;
        let file_mode = fs::metadata(&preview_path)?.permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
        let html = fs::read_to_string(&preview_path)?;
        assert!(!html.contains("http-equiv=\"refresh\""));
        assert!(html.contains("file://"));
        assert!(!html.contains(&format!(":/{upper_res}")));

        // Deleting the last Joplin note cleans both the preview file and the staged archive folder.
        lib.trash_entries(&[entry_id])?;
        lib.purge_trash(&[entry_id])?;
        assert!(!preview_path.exists());
        assert_eq!(fs::read_dir(lib.root.join("files"))?.count(), 0);
        cleanup_html_previews(&lib.root);
        assert!(!lib.root.join(".preview").exists());
        Ok(())
    }
}
