use crate::{
    library::{asset_path, unix_now, upsert_fts_row, Library},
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
    path::{Component, Path, PathBuf},
};

const MAX_TEXT_ITEM_BYTES: u64 = 64 * 1024 * 1024;

pub fn is_archive(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jex"))
}

pub fn import(root: &Path, source: &Path) -> Result<String> {
    let root = root.canonicalize()?;
    let meta = fs::symlink_metadata(source)?;
    ensure!(
        !meta.is_symlink() && meta.is_file(),
        "Выберите файл JEX вне библиотеки"
    );
    let source_real = source.canonicalize()?;
    ensure!(
        !source_real.starts_with(&root),
        "Выберите файл JEX вне библиотеки"
    );

    let parent = root.parent().context("Папка библиотеки недоступна")?;
    let mut library = Library::open(parent)?;

    let stem = source_real
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Архив");
    let prefix = format!("Joplin — {} — ", readable_name(stem, "Архив"));
    let stage = tempfile::Builder::new()
        .prefix(&prefix)
        .tempdir_in(root.join("files"))?;
    let original = stage.path().join("original.jex");

    // Copy archive while hashing so deduplication and integrity checks run on our own copy.
    let (batch, archive_size) = copy_and_hash(&source_real, &original)?;

    let tx = library
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let already_exists: bool = tx
        .query_row(
            "SELECT 1 FROM joplin_imports WHERE batch = ?",
            [&batch],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if already_exists {
        tx.rollback()?;
        return Ok("Этот архив Joplin уже импортирован.".into());
    }

    let archive_rel = original
        .strip_prefix(&root)?
        .to_str()
        .context("Путь архива не в UTF-8")?
        .to_owned();
    tx.execute(
        "INSERT INTO joplin_imports(batch, archive) VALUES(?, ?)",
        params![&batch, &archive_rel],
    )?;

    let mut folders: HashMap<String, (String, String)> = HashMap::new();
    let mut folder_order: Vec<String> = Vec::new();
    let mut notes: Vec<(String, String, String, String)> = Vec::new();
    let mut binaries: HashMap<String, PathBuf> = HashMap::new();
    let mut members: HashSet<String> = HashSet::new();
    let mut item_count = 0usize;

    {
        let file = fs::File::open(&original)?;
        let mut archive = tar::Archive::new(file);
        for entry_res in archive.entries()? {
            let mut entry = entry_res.context("Некорректный tar-архив JEX")?;
            let entry_type = entry.header().entry_type();
            if entry_type.is_dir() {
                let raw_path = entry.path()?.into_owned();
                normalize_tar_path(&raw_path)?;
                continue;
            }
            ensure!(
                entry_type.is_file(),
                "Недопустимый путь или тип файла внутри JEX"
            );
            let raw_path = entry.path()?.into_owned();
            let name = normalize_tar_path(&raw_path)?;
            let size = entry.header().size()?;
            ensure!(size <= archive_size, "Недопустимый размер файла внутри JEX");
            ensure!(
                members.insert(name.clone()),
                "Повторяющийся файл в архиве: {name}"
            );

            if let Some(item_id) = match_object_name(&name) {
                ensure!(
                    size <= MAX_TEXT_ITEM_BYTES,
                    "Отдельная текстовая запись превышает 64 МиБ"
                );
                let mut content = String::new();
                entry
                    .read_to_string(&mut content)
                    .context("Текстовая запись Joplin не в UTF-8")?;
                let parsed = parse_item(&content, &item_id)?;
                let props_json = serde_json::to_string(&parsed.props)?;
                tx.execute(
                    "INSERT INTO joplin_items(batch, item, kind, title, props)
                     VALUES(?, ?, ?, ?, ?)",
                    params![&batch, &item_id, parsed.kind, &parsed.title, &props_json],
                )?;
                item_count += 1;
                if parsed.kind == 1 {
                    let parent_id = parsed
                        .props
                        .get("parent_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    notes.push((item_id, parsed.title, parsed.body, parent_id));
                } else if parsed.kind == 2 {
                    let title = if parsed.title.is_empty() {
                        "Без названия".to_owned()
                    } else {
                        parsed.title
                    };
                    let parent_id = parsed
                        .props
                        .get("parent_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    folder_order.push(item_id.clone());
                    folders.insert(item_id, (title, parent_id));
                }
            } else if let Some(item_id) = match_resource_name(&name) {
                ensure!(
                    !binaries.contains_key(&item_id),
                    "Два вложения с одним ID: {item_id}"
                );
                let att_dir = stage.path().join("Вложения");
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

    ensure!(item_count > 0, "В архиве не найдены данные Joplin");

    // Rename extracted resource binaries to readable filenames and record their paths.
    let resources: Vec<(String, String, String)> = {
        let mut stmt =
            tx.prepare("SELECT item, title, props FROM joplin_items WHERE batch = ? AND kind = 4")?;
        let rows = stmt.query_map([&batch], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut missing = 0usize;
    for (item_id, title, raw_props) in &resources {
        let Some(src_path) = binaries.get(item_id) else {
            missing += 1;
            continue;
        };
        let props: Value = serde_json::from_str(raw_props).unwrap_or(Value::Null);
        let candidate = props["filename"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(title.as_str());
        let clean = readable_name(candidate, "Вложение");
        let p = Path::new(&clean);
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Вложение");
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
        let dest = src_path.with_file_name(format!("{stem} — {item_id}{suffix}"));
        fs::rename(src_path, &dest)?;
        let rel = dest
            .strip_prefix(&root)?
            .to_str()
            .context("Путь вложения не в UTF-8")?;
        tx.execute(
            "UPDATE joplin_items SET asset = ? WHERE batch = ? AND item = ?",
            params![rel, &batch, item_id],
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
    for (item_id, title, body, parent_id) in &notes {
        let dest_section = if parent_id.is_empty() {
            1
        } else {
            resolve_section(&tx, &batch, parent_id, &folders, &mut sections)?
        };
        let display_title = if title.is_empty() {
            "Без названия"
        } else {
            title.as_str()
        };
        tx.execute(
            "INSERT INTO entries(section, kind, title, body, source, created_at, updated_at)
             VALUES(?, ?, ?, ?, ?, ?, ?)",
            params![
                dest_section,
                EntryKind::Joplin.as_db_str(),
                display_title,
                body,
                format!("joplin:{batch}:{item_id}"),
                now,
                now
            ],
        )?;
        let entry_id = tx.last_insert_rowid();
        tx.execute(
            "UPDATE joplin_items SET entry_id = ? WHERE batch = ? AND item = ?",
            params![entry_id, &batch, item_id],
        )?;
        let tags = note_tags.get(item_id).map(Vec::as_slice).unwrap_or(&[]);
        upsert_fts_row(&tx, entry_id, display_title, body, tags)?;
    }

    tx.commit()?;
    let _ = stage.keep();

    let mut summary = format!(
        "Блокноты: {}, заметки: {}, вложения: {}.",
        folders.len(),
        notes.len(),
        resources.len().saturating_sub(missing)
    );
    if missing > 0 {
        summary.push_str(&format!(" В архиве отсутствуют файлы вложений: {missing}."));
    }
    Ok(summary)
}

/// Extract unique lowercase 32-hex IDs referenced via `:/<32hex>` in a note body.
pub fn referenced_ids(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let bytes = body.as_bytes();
    let mut i = 0;
    while i + 34 <= bytes.len() {
        if bytes[i] == b':' && bytes[i + 1] == b'/' {
            let slice = &bytes[i + 2..i + 34];
            if slice.iter().all(|b| b.is_ascii_hexdigit()) {
                let after_ok = i + 34 == bytes.len() || !bytes[i + 34].is_ascii_alphanumeric();
                if after_ok {
                    let id = std::str::from_utf8(slice).unwrap().to_ascii_lowercase();
                    if seen.insert(id.clone()) {
                        out.push(id);
                    }
                    i += 34;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// Rewrite Joplin `:/<32hex>` markdown links to `joplin://<32hex>` for in-app navigation.
pub fn rewrite_links_for_markdown(body: &str) -> String {
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut last = 0;
    let mut i = 0;
    while i + 34 <= bytes.len() {
        if bytes[i] == b':' && bytes[i + 1] == b'/' {
            let slice = &bytes[i + 2..i + 34];
            if slice.iter().all(|b| b.is_ascii_hexdigit())
                && (i + 34 == bytes.len() || !bytes[i + 34].is_ascii_alphanumeric())
            {
                out.push_str(&body[last..i]);
                out.push_str("joplin://");
                out.push_str(&std::str::from_utf8(slice).unwrap().to_ascii_lowercase());
                i += 34;
                last = i;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&body[last..]);
    out
}

/// Write an offline HTML preview file with CSP blocking remote network loads.
pub fn write_offline_html_preview(
    root: &Path,
    entry_id: i64,
    title: &str,
    body: &str,
    attachments: &[JoplinAttachment],
) -> Result<PathBuf> {
    let dir = std::env::temp_dir().join("workstash-html-preview");
    fs::create_dir_all(&dir)?;
    let mut html_body = body.to_owned();
    for att in attachments {
        if let Some(rel) = &att.asset {
            if let Ok(path) = asset_path(root, rel) {
                if let Ok(url) = url::Url::from_file_path(&path) {
                    let target = format!(":/{}", att.item_id);
                    html_body = html_body.replace(&target, url.as_str());
                }
            }
        }
    }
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
    fs::write(&path, doc)?;
    Ok(path)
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
        output.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
        total += n as u64;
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
                let s = seg.to_str().context("Имя файла в JEX не в UTF-8")?;
                parts.push(s);
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("Недопустимый путь или тип файла внутри JEX");
            }
        }
    }
    ensure!(!parts.is_empty(), "Пустой путь в архиве JEX");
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
            bail!("Некорректное поле записи {expected}");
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
        .context(format!(
            "Некорректный идентификатор или тип записи {expected}"
        ))?;
    ensure!(
        id_ok,
        "Некорректный идентификатор или тип записи {expected}"
    );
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
        ensure!(
            seen.insert(cur.to_owned()),
            "Циклическая вложенность блокнотов Joplin"
        );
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
        let created = add_unique_section(tx, &label)?;
        tx.execute(
            "UPDATE joplin_items SET section_id = ? WHERE batch = ? AND item = ?",
            params![created.0, batch, &child],
        )?;
        sections.insert(child, created.clone());
        parent = Some(created);
    }
    Ok(parent.map_or(1, |(id, _)| id))
}

fn load_batch_tags(
    tx: &rusqlite::Transaction<'_>,
    batch: &str,
) -> Result<HashMap<String, Vec<String>>> {
    let mut stmt = tx.prepare(
        "SELECT json_extract(rel.props, '$.note_id'), t.title
         FROM joplin_items rel
         JOIN joplin_items t
           ON t.batch = rel.batch AND t.item = json_extract(rel.props, '$.tag_id')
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
        let lib = Library::open(dir.path())?;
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

        let msg = import(&lib.root, &archive)?;
        assert!(msg.contains("Блокноты: 2, заметки: 2, вложения: 1."));
        let dup = import(&lib.root, &archive)?;
        assert!(dup.contains("уже импортирован"));

        // Verify hierarchy, tags in FTS5, metadata, and attachments.
        let sections = lib.sections()?;
        assert!(sections.iter().any(|(_, n)| n == "Дом › Сервер"));
        let tag_hits = lib.search_ids("LinuxTag")?;
        assert_eq!(tag_hits.len(), 1);
        let note_id = *tag_hits.iter().next().unwrap();
        let detail = lib.entry_detail(note_id)?.unwrap();
        let meta = detail.joplin.unwrap();
        assert_eq!(meta.tags, vec!["LinuxTag"]);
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
        let lib = Library::open(dir.path())?;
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
        let msg = import(&lib.root, &archive)?;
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
        let lib = Library::open(dir.path())?;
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
        assert!(import(&lib.root, &archive).is_err());
        assert_eq!(fs::read_dir(lib.root.join("files"))?.count(), 0);
        assert!(lib.entry_summaries()?.is_empty());
        Ok(())
    }
}
