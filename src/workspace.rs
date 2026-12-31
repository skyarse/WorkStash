use crate::{
    i18n::msg,
    library::Library,
    model::{EntryKind, EntryRevision},
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, Transaction};
use std::collections::{HashMap, HashSet};

pub const SEP: &str = " › ";
#[derive(Default, Clone)]
pub struct Section {
    pub parent: Option<i64>,
    pub icon: String,
    pub color: usize,
}

#[derive(Default)]
pub struct Workspace {
    pub sections: HashMap<i64, Section>,
    pub pinned: HashSet<i64>,
    pub collapsed: HashSet<i64>,
    pub tabs: Vec<i64>,
    pub focus: bool,
    pub fullscreen: bool,
    pub edit: Section,
    pub link_search: String,
    pub linking: bool,
}

pub fn migrate(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch("CREATE TABLE IF NOT EXISTS section_style(
        section INTEGER PRIMARY KEY REFERENCES sections(id) ON DELETE CASCADE,
        parent INTEGER REFERENCES sections(id) ON DELETE SET NULL,
        icon TEXT NOT NULL DEFAULT '', color INTEGER NOT NULL DEFAULT 0);
        CREATE INDEX IF NOT EXISTS section_parent ON section_style(parent);
        CREATE TABLE IF NOT EXISTS pinned(entry INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS related(
            a INTEGER REFERENCES entries(id) ON DELETE CASCADE,
            b INTEGER REFERENCES entries(id) ON DELETE CASCADE,
            PRIMARY KEY(a,b), CHECK(a<b));
        CREATE INDEX IF NOT EXISTS related_b ON related(b);
        CREATE TABLE IF NOT EXISTS note_images(
          key TEXT PRIMARY KEY NOT NULL DEFAULT (lower(hex(randomblob(16)))),
          slot TEXT, entry INTEGER REFERENCES entries(id) ON DELETE CASCADE,data BLOB NOT NULL);
        CREATE INDEX IF NOT EXISTS image_owner ON note_images(entry);
        CREATE INDEX IF NOT EXISTS image_draft ON note_images(slot);
        CREATE TABLE IF NOT EXISTS note_history(
            id INTEGER PRIMARY KEY, entry INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
            title TEXT NOT NULL,body TEXT NOT NULL,created INTEGER NOT NULL, source TEXT, tags TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS note_versions ON note_history(entry,id);
        CREATE INDEX IF NOT EXISTS joplin_origin ON joplin_items(item,kind);")?;
    // Only infer parents for existing imports with a matching Joplin notebook ID.
    tx.execute_batch("INSERT OR IGNORE INTO section_style(section,parent)
        SELECT c.section_id,p.section_id FROM joplin_items c JOIN joplin_items p
        ON p.batch=c.batch AND p.item=lower(json_extract(CASE WHEN json_valid(c.props) THEN c.props END,'$.parent_id'))
        WHERE c.kind=2 AND p.kind=2 AND c.section_id IS NOT NULL AND p.section_id IS NOT NULL AND p.section_id!=c.section_id;")?;
    Ok(())
}

pub fn set_section(db: &Connection, id: i64, style: &Section) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO section_style(section,parent,icon,color) VALUES(?,?,?,?)",
        params![id, style.parent, style.icon, style.color],
    )?;
    Ok(())
}

pub fn path(db: &Connection, parent: Option<i64>, name: &str) -> Result<String> {
    ensure!(!name.trim().is_empty(), msg("error.section_name"));
    if let Some(id) = parent {
        let prefix: String =
            db.query_row("SELECT name FROM sections WHERE id=?", [id], |r| r.get(0))?;
        Ok(format!("{prefix}{SEP}{}", name.trim()))
    } else {
        Ok(name.trim().to_owned())
    }
}

pub fn leaf(name: &str) -> &str {
    name.rsplit(SEP).next().unwrap_or(name)
}

fn children(tx: &Transaction<'_>, id: i64) -> Result<Vec<(i64, String)>> {
    let mut stmt =
        tx.prepare("SELECT id,name FROM sections JOIN section_style ON section=id WHERE parent=?")?;
    let rows = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn rename_children(tx: &Transaction<'_>, id: i64, parent: Option<i64>) -> Result<()> {
    let mut work = vec![(id, parent)];
    let mut visited = HashSet::new();
    while let Some((old, new)) = work.pop() {
        ensure!(visited.insert(old), msg("org.cycle"));
        for (child, name) in children(tx, old)? {
            let base = path(tx, new, leaf(&name))?;
            let mut label = base.clone();
            let mut i = 1;
            while tx
                .prepare("SELECT 1 FROM sections WHERE name=? AND id!=?")?
                .exists(params![label, child])?
            {
                i += 1;
                label = format!("{base} ({i})");
            }
            tx.execute(
                "UPDATE sections SET name=? WHERE id=?",
                params![label, child],
            )?;
            tx.execute(
                "UPDATE section_style SET parent=? WHERE section=?",
                params![new, child],
            )?;
            work.push((child, Some(child)));
        }
    }
    Ok(())
}

pub fn promote_children(tx: &Transaction<'_>, id: i64) -> Result<()> {
    let parent = tx.query_row(
        "SELECT (SELECT parent FROM section_style WHERE section=?)",
        [id],
        |r| r.get(0),
    )?;
    rename_children(tx, id, parent)
}

impl Workspace {
    pub fn refresh(&mut self, db: &Connection) -> Result<()> {
        let mut stmt = db.prepare("SELECT section,parent,icon,color FROM section_style")?;
        self.sections = stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    Section {
                        parent: r.get(1)?,
                        icon: r.get(2)?,
                        color: r.get(3)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        self.pinned = db
            .prepare("SELECT entry FROM pinned")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(())
    }
    pub fn expand(&mut self, mut id: i64) {
        for _ in 0..self.sections.len() {
            let Some(parent) = self.sections.get(&id).and_then(|s| s.parent) else {
                break;
            };
            self.collapsed.remove(&parent);
            id = parent;
        }
    }
}

impl Library {
    pub fn configure_section(
        &mut self,
        id: Option<i64>,
        name: &str,
        style: &Section,
    ) -> Result<i64> {
        ensure!(id != Some(1), msg("error.rename_inbox"));
        ensure!(!name.contains(SEP), msg("error.section_name"));
        let tx = self.db.transaction()?;
        let mut parent = style.parent;
        let mut seen = HashSet::new();
        while let Some(p) = parent {
            ensure!(Some(p) != id && seen.insert(p), msg("org.cycle"));
            parent = tx.query_row(
                "SELECT (SELECT parent FROM section_style WHERE section=?)",
                [p],
                |r| r.get(0),
            )?;
        }
        let label = path(&tx, style.parent, name)?;
        let saved = if let Some(id) = id {
            ensure!(
                tx.execute("UPDATE sections SET name=? WHERE id=?", params![label, id])
                    .context(msg("error.section_rename"))?
                    == 1,
                msg("error.section_missing")
            );
            rename_children(&tx, id, Some(id))?;
            id
        } else {
            tx.execute("INSERT INTO sections(name) VALUES(?)", [label])
                .context(msg("error.section_create"))?;
            tx.last_insert_rowid()
        };
        set_section(&tx, saved, style)?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn template(&mut self) -> Result<()> {
        let tx = self.db.transaction()?;
        let mut ids = Vec::new();
        for (key, parent, icon, color) in [
            ("infra", None, "◆", 1),
            ("servers", Some(0), "▣", 1),
            ("access", Some(1), "●", 3),
            ("docs", Some(1), "≡", 1),
            ("commands", Some(1), ">_", 1),
            ("docker", Some(0), "□", 2),
            ("docs", Some(5), "≡", 2),
            ("compose", Some(5), "#", 2),
            ("network", Some(0), "@network", 2),
            ("joplin", Some(8), "J", 2),
            ("baikal", Some(8), "B", 2),
            ("configs", Some(8), "#", 2),
            ("ai", None, "★", 4),
            ("prompts", Some(12), "✦", 4),
            ("skills", Some(12), "◆", 4),
            ("api", Some(12), "●", 3),
            ("automation", None, "▶", 3),
            ("workflows", Some(16), "▶", 3),
            ("tables", Some(16), "▣", 3),
            ("credentials", Some(16), "●", 3),
        ] {
            let parent = parent.map(|i: usize| ids[i]);
            let label = path(
                &tx,
                parent,
                &crate::i18n::msg_fmt(&format!("template.{key}"), &[]),
            )?;
            let inserted =
                tx.execute("INSERT OR IGNORE INTO sections(name) VALUES(?)", [&label])?;
            let id: i64 = tx.query_row("SELECT id FROM sections WHERE name=?", [label], |r| {
                r.get(0)
            })?;
            if inserted > 0 {
                set_section(
                    &tx,
                    id,
                    &Section {
                        parent,
                        icon: icon.into(),
                        color,
                    },
                )?;
            }
            ids.push(id);
        }
        tx.commit()?;
        Ok(())
    }

    pub fn pin(&self, id: i64, on: bool) -> Result<()> {
        self.db.execute(
            if on {
                "INSERT OR IGNORE INTO pinned VALUES(?)"
            } else {
                "DELETE FROM pinned WHERE entry=?"
            },
            [id],
        )?;
        Ok(())
    }

    pub fn link(&self, a: i64, b: i64, add: bool) -> Result<()> {
        self.db.execute(
            if add {
                "INSERT OR IGNORE INTO related VALUES(?,?)"
            } else {
                "DELETE FROM related WHERE a=? AND b=?"
            },
            [a.min(b), a.max(b)],
        )?;
        Ok(())
    }

    pub fn related(&self, id: i64) -> Result<Vec<i64>> {
        let mut stmt = self
            .db
            .prepare("SELECT a FROM related WHERE b=?1 UNION SELECT b FROM related WHERE a=?1")?;
        let rows = stmt.query_map([id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn history(&self, id: i64) -> Result<Vec<EntryRevision>> {
        let mut stmt = self
            .db
            .prepare("SELECT id,title,created,substr(body,1,100) FROM note_history WHERE entry=? ORDER BY id DESC")?;
        let rows = stmt.query_map([id], |r| {
            Ok(EntryRevision {
                id: r.get(0)?,
                title: r.get(1)?,
                created_at: r.get(2)?,
                diff_summary: r
                    .get::<_, String>(3)?
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn restore_version(&mut self, id: i64, rev: i64) -> Result<&'static str> {
        let kind: String = self.db.query_row(
            "SELECT kind FROM entries WHERE id=? AND trashed_at IS NULL",
            [id],
            |r| r.get(0),
        )?;
        if versioned(EntryKind::from_db_str(&kind)) {
            self.restore_text(id, rev)?;
            Ok(msg("status.rolled_back"))
        } else {
            self.rollback_revision(id, rev)
        }
    }
    fn restore_text(&mut self, id: i64, rev: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        ensure!(
            !tx.prepare("SELECT 1 FROM drafts WHERE slot=?")?
                .exists([format!("edit/{id}")])?,
            msg("import.draft")
        );
        let (title, body, source, tag_json): (String, String, Option<String>, String) = tx
            .query_row(
                "SELECT title,body,source,tags FROM note_history WHERE entry=? AND id=?",
                params![id, rev],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
        let tags: Vec<String> = serde_json::from_str(&tag_json)?;
        snapshot(&tx, id, &title, &body, true)?;
        ensure!(
            tx.execute(
                "UPDATE entries SET title=?,body=?,updated_at=?,source=? WHERE id=? AND trashed_at IS NULL",
                params![title, body, crate::library::unix_now(),source,id]
            )? == 1,
            msg("error.entry")
        );
        crate::library::replace_entry_tags_tx(&tx, id, &tags)?;
        crate::library::upsert_fts_row(&tx, id, &title, &body, &tags)?;
        tx.commit()?;
        Ok(())
    }
}

pub fn versioned(kind: EntryKind) -> bool {
    matches!(
        kind,
        EntryKind::Note | EntryKind::Prompt | EntryKind::Joplin
    )
}
pub fn snapshot(tx: &Transaction<'_>, id: i64, title: &str, body: &str, force: bool) -> Result<()> {
    let changed = tx.execute(
        "INSERT INTO note_history(entry,title,body,created,source,tags)
         SELECT id,title,body,updated_at,source,(SELECT json_group_array(tag) FROM entry_tags WHERE entry_id=entries.id)
         FROM entries WHERE id=? AND kind IN ('note','prompt','joplin') AND (? OR title!=? OR body!=?)",
        params![id,force,title,body],
    )?;
    if changed > 0 {
        let removed = tx.execute(
            "DELETE FROM note_history WHERE entry=?1 AND id NOT IN
             (SELECT id FROM note_history WHERE entry=?1 ORDER BY id DESC LIMIT 20)",
            [id],
        )?;
        if removed > 0 {
            tx.execute(
                "DELETE FROM note_images WHERE entry=?1 AND instr(?2,key)=0
                 AND NOT EXISTS (SELECT 1 FROM note_history h WHERE h.entry=?1 AND instr(h.body,note_images.key)>0)
                 AND NOT EXISTS (SELECT 1 FROM drafts WHERE slot='edit/'||?1 AND instr(body,note_images.key)>0)",
                 params![id,body],
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn section_colors_round_trip_and_reject_invalid_values() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let style = Section {
            color: 3,
            ..Default::default()
        };
        let id = lib.configure_section(None, "Colors", &style)?;
        drop(lib);
        let lib = Library::open(dir.path())?;
        let mut workspace = Workspace::default();
        workspace.refresh(&lib.db)?;
        assert_eq!(workspace.sections[&id].color, 3);
        if usize::BITS == 64 {
            let invalid = Section {
                color: usize::MAX,
                ..style
            };
            assert!(set_section(&lib.db, id, &invalid).is_err());
        }
        lib.db
            .execute("UPDATE section_style SET color=-1 WHERE section=?", [id])?;
        assert!(workspace.refresh(&lib.db).is_err());
        Ok(())
    }

    #[test]
    fn tree_rejects_cycles_and_promotes_children() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let root = lib.configure_section(None, "A", &Section::default())?;
        let mid = lib.configure_section(
            None,
            "B",
            &Section {
                parent: Some(root),
                icon: "B".into(),
                color: 2,
            },
        )?;
        let inner = lib.configure_section(
            None,
            "C",
            &Section {
                parent: Some(mid),
                ..Default::default()
            },
        )?;
        let note = lib.save_text(None, inner, EntryKind::Note, "Title", "Text", &[])?;
        assert!(lib
            .configure_section(
                Some(root),
                "D",
                &Section {
                    parent: Some(inner),
                    ..Default::default()
                }
            )
            .is_err());
        lib.configure_section(Some(root), "D", &Section::default())?;
        assert!(lib.sections()?.contains(&(inner, "D › B › C".into())));
        lib.delete_section(mid, true)?;
        assert!(lib.sections()?.contains(&(inner, "D › C".into())));
        assert!(lib.entry_detail(note)?.is_some());
        Ok(())
    }
    #[test]
    fn template_repeat_and_pins_and_links_survive_reopen() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        lib.template()?;
        let sections = lib.sections()?;
        assert_eq!(sections.len(), 21);
        lib.template()?;
        assert_eq!(lib.sections()?, sections);
        let x = lib.save_text(None, 1, EntryKind::Prompt, "one", "body", &[])?;
        let y = lib.save_text(None, 1, EntryKind::Credential, "two", "", &[])?;
        lib.pin(x, true)?;
        lib.link(x, y, true)?;
        drop(lib);
        let mut lib = Library::open(dir.path())?;
        let mut w = Workspace::default();
        w.refresh(&lib.db)?;
        assert!(w.pinned.contains(&x));
        assert_eq!(lib.related(y)?, vec![x]);
        lib.trash_entries(&[x])?;
        lib.purge_trash(&[x])?;
        w.refresh(&lib.db)?;
        assert!(lib.related(y)?.is_empty() && w.pinned.is_empty());
        Ok(())
    }
    #[test]
    fn note_versions_keep_latest_twenty_and_refresh_fts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let id = lib.save_text(None, 1, EntryKind::Note, "Title", "initial", &[])?;
        for n in 0..24 {
            lib.save_text(
                Some(id),
                1,
                EntryKind::Note,
                "Title",
                &format!("message{n}"),
                &[],
            )?;
        }
        let rev = lib.entry_detail(id)?.unwrap().revisions;
        assert_eq!(rev.len(), 20);
        lib.restore_version(id, rev[0].id)?;
        assert_eq!(lib.full_entry_text(id)?.unwrap(), "message22");
        assert!(lib.search_ids("message23")?.is_empty());
        assert!(lib.search_ids("message22")?.contains(&id));
        lib.restore_version(id, lib.history(id)?[0].id)?;
        assert_eq!(lib.full_entry_text(id)?.unwrap(), "message23");
        Ok(())
    }
}
