//! Convert local exports into the same validated item stream used by the JEX importer.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use yaml_rust::{Yaml, YamlLoader};

type Archive = tar::Builder<fs::File>;

fn id(key: &str) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(key.as_bytes())[..16])
}

fn add(out: &mut Archive, path: &str, data: &[u8]) -> Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o600);
    header.set_size(data.len() as u64);
    header.set_cksum();
    out.append_data(&mut header, path, data)?;
    Ok(())
}

fn add_file(out: &mut Archive, path: &str, file: &Path, remaining: &mut u64) -> Result<()> {
    ensure!(
        fs::symlink_metadata(file)?.is_file(),
        msg("error.jex_symlink")
    );
    let file = fs::File::open(file)?;
    let len = file.metadata()?.len();
    ensure!(len <= *remaining, msg("error.jex_size"));
    *remaining -= len;
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o600);
    header.set_size(len);
    header.set_cksum();
    let mut reader = file.take(len);
    out.append_data(&mut header, path, &mut reader)?;
    ensure!(reader.limit() == 0, msg("error.jex_file_size"));
    Ok(())
}

fn item(
    out: &mut Archive,
    key: &str,
    kind: i32,
    title: &str,
    body: &str,
    props: &[(&str, &str)],
) -> Result<()> {
    let mut text = format!(
        "{}\n\n{body}\n\nid: {key}\ntype_: {kind}",
        title.replace(['\n', '\r'], " ")
    );
    for (name, value) in props {
        text.push_str(&format!("\n{name}: {}", value.replace(['\n', '\r'], " ")));
    }
    add(out, &format!("{key}.md"), text.as_bytes())
}

fn files(root: &Path, library: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut found = BTreeMap::new();
    let mut dirs = vec![root.to_owned()];
    let mut count = 0;
    let mut total = 0;
    while let Some(dir) = dirs.pop() {
        for file in fs::read_dir(dir)? {
            let file = file?;
            count += 1;
            ensure!(
                count <= MAX_IMPORT_FILES,
                msg_fmt(
                    "error.jex_count",
                    &[("limit", &MAX_IMPORT_FILES.to_string())]
                )
            );
            let path = file.path();
            let meta = fs::symlink_metadata(&path)?;
            ensure!(!meta.is_symlink(), msg("error.jex_symlink"));
            ensure!(!path.starts_with(library), msg("error.recursive"));
            if meta.is_dir() {
                dirs.push(path);
                continue;
            }
            ensure!(meta.is_file(), msg("error.special_file"));
            total += meta.len();
            ensure!(total <= MAX_IMPORT_BYTES, msg("error.jex_size"));
            let rel = normalize_tar_path(path.strip_prefix(root)?)?;
            found.insert(rel, path);
        }
    }
    Ok(found)
}

fn read(file: &Path, limit: u64) -> Result<Vec<u8>> {
    ensure!(
        fs::symlink_metadata(file)?.is_file(),
        msg("error.jex_symlink")
    );
    let mut bytes = Vec::new();
    fs::File::open(file)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, msg("error.jex_note_size"));
    Ok(bytes)
}

fn split_frontmatter(s: &str) -> Result<(Yaml, &str)> {
    if let Some(after) = s.strip_prefix("---\n") {
        if let Some((head, body)) = after.split_once("\n---\n") {
            ensure!(head.len() <= 256 * 1024, msg("error.jex_note_size"));
            let docs = YamlLoader::load_from_str(head).context(msg("import.yaml"))?;
            if let Some(doc) = docs.into_iter().next().filter(|v| v.as_hash().is_some()) {
                return Ok((doc, body.strip_prefix('\n').unwrap_or(body)));
            }
        }
    }
    Ok((Yaml::Null, s))
}

fn html_title(s: &str) -> Option<&str> {
    let (_, tail) = s.split_once("<title>")?;
    let (title, _) = tail.split_once("</title>")?;
    Some(title.trim()).filter(|v| !v.is_empty())
}

fn resolve(base: &Path, raw: &str) -> Option<String> {
    let raw = raw
        .split(['#', '?'])
        .next()?
        .trim()
        .trim_matches(['<', '>']);
    let value = percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .ok()?;
    if value.contains(':') || value.is_empty() {
        return None;
    }
    let mut path = base.to_owned();
    for part in Path::new(&*value).components() {
        match part {
            Component::Normal(seg) => path.push(seg),
            Component::CurDir => (),
            Component::ParentDir if path.pop() => (),
            _ => return None,
        }
    }
    path.to_str().map(str::to_owned)
}

fn references(text: &str, html: bool, mut target: impl FnMut(&str) -> Option<String>) -> String {
    use pulldown_cmark::{Event, LinkType, Parser, Tag};
    if html {
        return html_references(text, &mut target);
    }
    let mut changes = Vec::new();
    for (event, span) in Parser::new(text).into_offset_iter() {
        let raw = &text[span.clone()];
        match event {
            Event::Start(
                Tag::Link {
                    link_type: LinkType::Inline,
                    dest_url,
                    ..
                }
                | Tag::Image {
                    link_type: LinkType::Inline,
                    dest_url,
                    ..
                },
            ) => {
                let url = dest_url.as_ref();
                if url.is_empty() {
                    continue;
                }
                let Some(tail) = raw.rmatch_indices("](").find_map(|(i, _)| {
                    let tail = raw[i + 2..].trim_start();
                    let tail = tail.strip_prefix('<').unwrap_or(tail);
                    tail.starts_with(url).then_some(tail)
                }) else {
                    continue;
                };
                if let Some(item) = target(url) {
                    let start = span.end - tail.len();
                    let end = start + url.split('#').next().unwrap_or_default().len();
                    changes.push((start..end, format!(":/{item}")));
                }
            }
            Event::Html(_) | Event::InlineHtml(_) => {
                changes.push((span, html_references(raw, &mut target)));
            }
            _ => {}
        }
    }
    // A linked image has nested source ranges. Replace only the destinations, in source order.
    changes.sort_by_key(|(span, _)| span.start);
    let mut body = String::with_capacity(text.len());
    let mut cursor = 0;
    for (range, replacement) in changes {
        if range.start < cursor {
            continue;
        }
        body.push_str(&text[cursor..range.start]);
        body.push_str(&replacement);
        cursor = range.end;
    }
    body.push_str(&text[cursor..]);
    body
}

fn html_references(text: &str, target: &mut impl FnMut(&str) -> Option<String>) -> String {
    let mut body = text.to_owned();
    let attrs = &[
        ("src=\"", "\""),
        ("href=\"", "\""),
        ("src='", "'"),
        ("href='", "'"),
    ];
    for &(prefix, end) in attrs {
        let mut rest = body.as_str();
        let mut result = String::new();
        while let Some((head, tail)) = rest.split_once(prefix) {
            result.push_str(head);
            result.push_str(prefix);
            let Some((url, next)) = tail.split_once(end) else {
                rest = tail;
                break;
            };
            if let Some(item) = target(url) {
                result.push_str(":/");
                result.push_str(&item);
                if let Some((_, fragment)) = url.split_once('#') {
                    result.push('#');
                    result.push_str(fragment);
                }
            } else {
                result.push_str(url);
            }
            result.push_str(end);
            rest = next;
        }
        result.push_str(rest);
        body = result;
    }
    body
}

fn document(name: &str) -> bool {
    !name
        .split('/')
        .any(|v| matches!(v, "_resources" | "resources" | "assets"))
        && matches!(
            name.rsplit('.')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str(),
            "md" | "markdown" | "html" | "htm"
        )
}

pub(super) fn convert(source: &Path, library: &Path) -> Result<tempfile::NamedTempFile> {
    let meta = fs::symlink_metadata(source)?;
    ensure!(meta.is_file() || meta.is_dir(), msg("error.jex_symlink"));
    let source = source.canonicalize()?;
    ensure!(
        !source.starts_with(library) && !library.starts_with(&source),
        msg("error.recursive")
    );
    let dir = meta.is_dir();
    let root = if dir {
        source.as_path()
    } else {
        source.parent().context(msg("error.parent"))?
    };
    let all = if dir {
        files(root, library)?
    } else {
        BTreeMap::from([(
            normalize_tar_path(source.strip_prefix(root)?)?,
            source.clone(),
        )])
    };
    let temp = tempfile::NamedTempFile::new()?;
    let mut out = Archive::new(temp.reopen()?);
    let raw = dir
        && all
            .iter()
            .filter(|(k, _)| match_object_name(k).is_some())
            .any(|(_, p)| {
                let Ok(mut f) = fs::File::open(p) else {
                    return false;
                };
                use std::io::{Seek, SeekFrom};
                let _ = f.seek(SeekFrom::Start(
                    f.metadata().map_or(0, |m| m.len().saturating_sub(8192)),
                ));
                let mut tail = Vec::new();
                f.take(8192).read_to_end(&mut tail).is_ok()
                    && String::from_utf8_lossy(&tail)
                        .lines()
                        .any(|line| line.starts_with("type_: "))
            });
    let mut remaining = MAX_IMPORT_BYTES;
    if raw {
        for (rel, p) in &all {
            if match_object_name(rel).is_some() || match_resource_name(rel).is_some() {
                add_file(&mut out, rel, p, &mut remaining)?;
            }
        }
    } else {
        let group = root.file_name().unwrap_or_default().to_string_lossy();
        let identifier = |rel: &str| id(&format!("export/{group}/{rel}"));
        let mut resources = BTreeSet::new();
        let mut sections = BTreeSet::new();
        let mut tags = BTreeSet::new();
        for (rel, path) in &all {
            if !document(rel) {
                continue;
            }
            let key = identifier(rel);
            let file = Path::new(rel);
            let parent = file.parent().unwrap_or(Path::new(""));
            let mut parent_id = String::new();
            if dir {
                let mut folder = PathBuf::new();
                for seg in parent.iter() {
                    folder.push(seg);
                    let folder_key = identifier(&format!("{}/", folder.display()));
                    if sections.insert(folder_key.clone()) {
                        item(
                            &mut out,
                            &folder_key,
                            2,
                            &seg.to_string_lossy(),
                            "",
                            &[("parent_id", &parent_id)],
                        )?;
                    }
                    parent_id = folder_key;
                }
            }
            let bytes = read(path, MAX_TEXT_ITEM_BYTES)?;
            let raw = std::str::from_utf8(&bytes)
                .context(msg("error.jex_encoding"))?
                .trim_start_matches('\u{feff}')
                .replace("\r\n", "\n");
            let html = file
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("html") || s.eq_ignore_ascii_case("htm"));
            let (md, content) = if html {
                (Yaml::Null, raw.as_str())
            } else {
                split_frontmatter(&raw)?
            };
            let title = md["title"]
                .as_str()
                .or_else(|| if html { html_title(content) } else { None })
                .unwrap_or_else(|| file.file_stem().unwrap_or_default().to_str().unwrap_or(""));
            let body = references(content, html, |s| {
                let dest = resolve(parent, s)?;
                if !all.contains_key(&dest) {
                    if dir || !dest.starts_with("_resources/") {
                        return None;
                    }
                    let relative = root.join(&dest);
                    if !fs::symlink_metadata(root.join("_resources")).ok()?.is_dir()
                        || !fs::symlink_metadata(&relative).ok()?.is_file()
                        || relative.canonicalize().ok()? != relative
                    {
                        return None;
                    }
                }
                if !document(&dest) {
                    resources.insert(dest.clone());
                }
                Some(identifier(&dest))
            });
            let mut props = vec![
                ("parent_id", parent_id.as_str()),
                ("markup_language", if html { "2" } else { "1" }),
            ];
            for (from, to) in [
                ("created", "user_created_time"),
                ("updated", "user_updated_time"),
                ("source", "source_url"),
                ("author", "author"),
                ("due", "todo_due"),
            ] {
                if let Some(v) = md[from].as_str() {
                    props.push((to, v));
                }
            }
            if let Some(done) = md["completed?"].as_bool() {
                props.push(("is_todo", "1"));
                props.push(("todo_completed", if done { "1" } else { "0" }));
            }
            item(&mut out, &key, 1, title, &body, &props)?;
            if let Some(labels) = md["tags"].as_vec() {
                for name in labels
                    .iter()
                    .filter_map(Yaml::as_str)
                    .collect::<BTreeSet<_>>()
                {
                    let tag = id(&format!("tag/{name}"));
                    if tags.insert(tag.clone()) {
                        item(&mut out, &tag, 5, name, "", &[])?;
                    }
                    item(
                        &mut out,
                        &id(&format!("{key}/{tag}")),
                        6,
                        "",
                        "",
                        &[("note_id", &key), ("tag_id", &tag)],
                    )?;
                }
            }
        }
        for rel in resources {
            let key = identifier(&rel);
            let path = root.join(&rel);
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            item(&mut out, &key, 4, &name, "", &[("filename", &name)])?;
            add_file(&mut out, &format!("resources/{key}"), &path, &mut remaining)?;
        }
    }
    out.finish()?;
    Ok(temp)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn existing_joplin_ids_keep_their_lowercase_prefix() {
        assert_eq!(id("abc"), "ba7816bf8f01cfea414140de5dae2223");
    }

    #[test]
    fn conflict_copy_keeps_original_attachment_after_reimport_and_purge() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let notes = tempfile::tempdir()?;
        fs::write(notes.path().join("note.md"), "[file](file.txt)")?;
        let file = notes.path().join("file.txt");
        fs::write(&file, "first")?;
        let mut lib = Library::open(dir.path())?;
        import(&mut lib, notes.path())?;
        let id = lib.entry_summaries()?[0].id;
        let original = lib.entry_detail(id)?.unwrap();
        let batch = original.joplin.unwrap().batch;
        let mut draft = crate::model::Draft {
            origin: Some(original.origin),
            lock: Some(lib.lock_draft(&format!("edit/{id}"))?),
            conflict: false,
            id: Some(id),
            section: original.summary.section,
            kind: EntryKind::Joplin,
            title: "Copy".into(),
            body: format!("{} edited", original.body),
            tags: String::new(),
            fields: original.fields,
            dirty_since: None,
            restored: false,
        };
        // A reimport can finish before the editor first autosaves the draft.
        fs::write(&file, "second")?;
        let mut other = Library::open(dir.path())?;
        import_with(&mut other, notes.path(), |mut p| {
            p.update = true;
            Some(p)
        })?;
        assert_ne!(
            other.entry_detail(id)?.unwrap().joplin.unwrap().batch,
            batch
        );
        lib.keep_draft(&draft)?;
        assert!(lib.save_entry(&draft).is_err());
        draft.conflict = true;
        // A legacy draft with two possible imports must stay editable instead of guessing.
        draft.fields.joplin_batch = None;
        assert!(lib.save_conflict_copy(&draft).is_err());
        assert_eq!(lib.entry_summaries()?.len(), 1);
        draft.fields = lib.draft(&format!("edit/{id}"))?.unwrap().fields;
        assert_eq!(draft.fields.joplin_batch.as_ref(), Some(&batch));
        let copy = lib.save_conflict_copy(&draft)?;
        drop(draft);
        lib.trash_entries(&[id])?;
        lib.purge_trash(&[id])?;
        let archive = dir.path().join("copy.tar.gz");
        lib.backup_to_archive(&archive)?;
        let stage = crate::collections::restore_temp(&archive, dir.path())?;
        let restored = Library::open(stage.path())?;
        let detail = restored.entry_detail(copy)?.unwrap();
        assert!(detail.body.ends_with("edited"));
        let meta = detail.joplin.unwrap();
        assert_eq!(meta.batch, batch);
        assert_eq!(meta.attachments.len(), 1);
        let (path, _) = restored
            .joplin_attachment(&batch, &meta.attachments[0].item_id)?
            .unwrap();
        assert_eq!(fs::read_to_string(path)?, "first");
        Ok(())
    }

    #[test]
    fn preview_cancel_partial_import_metadata_links_and_update() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut lib = Library::open(temp.path())?;
        let dir = temp.path().join("export");
        for name in ["Team/Docs", "Other", "_resources"] {
            fs::create_dir_all(dir.join(name))?;
        }
        let path = dir.join("Team/Docs/spec.md");
        fs::write(&path,"---\ntitle: Задачи\ntags: [проект, linux]\ncreated: 2020-01-02 12:34Z\n---\n\n[ссылка](next.md)\n![test](../../_resources/a%20b.png)")?;
        fs::write(dir.join("Team/Docs/next.md"), "second")?;
        fs::write(dir.join("Other/info.md"), "unknown")?;
        fs::write(dir.join("_resources/a b.png"), "test image")?;
        import_with(&mut lib, &dir, |_| None)?;
        assert!(lib.entry_summaries()?.is_empty());
        assert_eq!(fs::read_dir(lib.root.join("files"))?.count(), 0);
        import_with(&mut lib, &dir, |mut p| {
            assert_eq!(p.books.len(), 2);
            for b in &mut p.books {
                b.selected = b.label == "Team › Docs";
            }
            Some(p)
        })?;
        let entries = lib.entry_summaries()?;
        assert_eq!(entries.len(), 2);
        let id = entries.iter().find(|e| e.title == "Задачи").unwrap().id;
        let note = lib.entry_detail(id)?.unwrap();
        assert_eq!(note.summary.created_at, 1577968440);
        assert!(note.summary.tags.contains(&"проект".to_owned()));
        assert!(!note.body.contains("title:"));
        let meta = note.joplin.unwrap();
        assert_eq!(meta.attachments.len(), 1);
        assert_eq!(meta.attachments[0].filename, "a b.png");
        let target = super::id("export/export/Team/Docs/next.md");
        assert!(lib.joplin_target_entry(&meta.batch, &target)?.is_some());
        fs::write(&path, "new body")?;
        let slot = format!("edit/{id}");
        lib.keep_draft(&crate::model::Draft {
            origin: Some(note.origin),
            lock: None,
            conflict: false,
            id: Some(id),
            section: note.summary.section,
            kind: EntryKind::Joplin,
            title: "Draft".into(),
            body: "Local changes".into(),
            tags: String::new(),
            fields: Default::default(),
            dirty_since: None,
            restored: false,
        })?;
        assert!(import_with(&mut lib, &dir, |mut p| {
            p.update = true;
            Some(p)
        })
        .is_err());
        assert_eq!(lib.draft(&slot)?.unwrap().body, "Local changes");
        assert_eq!(lib.entry_summaries()?.len(), 2);
        lib.discard_draft(&slot)?;
        import_with(&mut lib, &dir, |p| {
            assert_eq!(p.books.iter().map(|b| b.duplicates).sum::<usize>(), 2);
            Some(p)
        })?;
        assert_eq!(lib.entry_summaries()?.len(), 3);
        assert_eq!(lib.entry_detail(id)?.unwrap().body, note.body);
        import_with(&mut lib, &dir, |mut p| {
            p.update = true;
            Some(p)
        })?;
        assert_eq!(lib.entry_detail(id)?.unwrap().body, "new body");
        lib.restore_version(id, lib.history(id)?[0].id)?;
        let restored = lib.entry_detail(id)?.unwrap();
        assert_eq!(restored.body, note.body);
        assert!(restored.summary.tags.contains(&"проект".to_string()));
        assert_eq!(restored.joplin.unwrap().attachments.len(), 1);
        Ok(())
    }

    #[test]
    fn raw_and_html_import_reject_symlinks_and_leave_external_files_alone() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut lib = Library::open(temp.path())?;
        let dir = temp.path().join("raw");
        fs::create_dir(&dir)?;
        let key = "00000000000000000000000000000001";
        fs::write(
            dir.join(format!("{key}.md")),
            format!("Title\n\nBody\n\nid: {key}\ntype_: 1"),
        )?;
        import(&mut lib, &dir)?;
        assert_eq!(lib.entry_summaries()?.len(), 1);
        let html = temp.path().join("web.html");
        fs::write(&html, "<title>Page</title><b>hello</b>")?;
        import(&mut lib, &html)?;
        let page = lib
            .entry_summaries()?
            .into_iter()
            .find(|e| e.title == "Page")
            .unwrap();
        assert!(lib.entry_detail(page.id)?.unwrap().joplin.unwrap().is_html);
        std::os::unix::fs::symlink(&html, dir.join("bad.html"))?;
        assert!(import(&mut lib, &dir).is_err());
        assert!(resolve(Path::new("one"), "../../external").is_none());
        assert!(resolve(Path::new(""), "file:///tmp/other").is_none());
        Ok(())
    }

    #[test]
    fn reimport_returns_only_missing_notes_and_preserves_multiword_tags() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut lib = Library::open(tmp.path())?;
        let dir = tmp.path().join("docs");
        fs::create_dir(&dir)?;
        fs::write(dir.join("a.md"), "---\ntags: [Home Lab]\n---\nalpha")?;
        fs::write(dir.join("b.md"), "beta")?;
        import_with(&mut lib, &dir, Some)?;
        let saved = lib
            .entry_summaries()?
            .into_iter()
            .find(|e| e.title == "a")
            .unwrap();
        assert_eq!(saved.tags, ["Home Lab"]);
        lib.save_text(
            Some(saved.id),
            saved.section,
            EntryKind::Joplin,
            "edited",
            "local",
            &saved.tags,
        )?;
        for _ in 0..2 {
            let id = lib
                .entry_summaries()?
                .into_iter()
                .find(|e| e.title == "b")
                .unwrap()
                .id;
            lib.trash_entries(&[id])?;
            lib.purge_trash(&[id])?;
            let mut shown = false;
            import_with(&mut lib, &dir, |p| {
                shown = true;
                assert_eq!(p.books.iter().map(|b| b.duplicates).sum::<usize>(), 1);
                Some(p)
            })?;
            assert!(shown);
            assert_eq!(lib.entry_summaries()?.len(), 2);
            let current = lib.entry_detail(saved.id)?.unwrap();
            assert_eq!(current.body, "local");
            assert_eq!(current.summary.tags, ["Home Lab"]);
        }
        import_with(&mut lib, &dir, |_| panic!("complete batch must be skipped"))?;
        Ok(())
    }
    #[test]
    fn markdown_rewrites_real_destinations_and_leaves_code_alone() {
        let code = "\x60[doc](b.md)\x60\n\n~~~md\n![demo](a.png)\n<img src=\"a.png\">\n~~~\n\n";
        let raw = format!("{code}[![фото](a.png)](b.md#top \"Title\")");
        let result = references(&raw, false, |s| {
            Some(if s == "a.png" { "img" } else { "note" }.into())
        });
        assert_eq!(
            result,
            format!("{code}[![фото](:/img)](:/note#top \"Title\")")
        );
    }
}
