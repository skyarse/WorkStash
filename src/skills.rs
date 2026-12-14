use crate::{
    app::{write_atomic, App},
    i18n::{msg, tr},
    library::{asset_path, load_entry_tags, unix_now, upsert_fts_row, Library},
    model::EntryFields,
};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use std::{fs, io::Read, sync::mpsc, time::Duration};

const MAX: usize = 1024 * 1024;
fn raw(source: &str) -> Result<String> {
    let s = source
        .strip_prefix("https://github.com/")
        .context(msg("skill.address"))?;
    let parts: Vec<_> = s.split('/').collect();
    ensure!(
        parts.len() >= 5
            && parts[2] == "blob"
            && parts.last() == Some(&"SKILL.md")
            && parts.iter().all(|v| !matches!(*v, "" | "." | "..")
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))),
        msg("skill.address")
    );
    Ok(format!(
        "https://raw.githubusercontent.com/{}/{}/{}",
        parts[0],
        parts[1],
        parts[3..].join("/")
    ))
}
fn fetch(url: &str) -> Result<String> {
    let r = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(20))
        .build()
        .get(&raw(url)?)
        .call()?;
    ensure!(r.status() == 200, msg("error.redirect"));
    let mut text = String::new();
    r.into_reader()
        .take(MAX as u64 + 1)
        .read_to_string(&mut text)?;
    ensure!(!text.is_empty() && text.len() <= MAX, msg("skill.size"));
    Ok(text)
}
#[derive(Default)]
pub struct Skill {
    id: Option<i64>,
    title: String,
    url: String,
    original: String,
    text: String,
    job: Option<mpsc::Receiver<Result<String>>>,
    error: String,
}
impl Skill {
    pub fn edit(lib: &Library, id: i64) -> Result<Self> {
        let d = lib.entry_detail(id)?.context(msg("error.entry"))?;
        let path = asset_path(
            &lib.root,
            d.summary.asset.as_deref().context(msg("error.entry"))?,
        )?
        .join("SKILL.md");
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= MAX as u64,
            msg("skill.size")
        );
        let text = fs::read_to_string(path)?;
        Ok(Self {
            id: Some(id),
            title: d.summary.title,
            url: d.fields.url,
            original: text.clone(),
            text,
            ..Default::default()
        })
    }
    fn save(&self, lib: &mut Library, section: i64) -> Result<i64> {
        ensure!(
            !self.title.trim().is_empty() && !self.text.trim().is_empty() && self.text.len() <= MAX,
            msg("skill.size")
        );
        if !self.url.is_empty() {
            raw(&self.url)?;
        }
        let _guard = lib.asset_write_guard()?;
        let fields = serde_json::to_string(&EntryFields {
            url: self.url.clone(),
            ..Default::default()
        })?;
        let now = unix_now();
        let tx = lib.db.transaction()?;
        let body = self.text[..self
            .text
            .floor_char_boundary(crate::library::PREVIEW_LIMIT.min(self.text.len()))]
            .to_string();
        let mut stage = None;
        let (id, file) = if let Some(id) = self.id {
            let rel: String = tx.query_row(
                "SELECT asset FROM entries WHERE id=? AND kind='skill' AND trashed_at IS NULL",
                [id],
                |r| r.get(0),
            )?;
            let file = asset_path(&lib.root, &rel)?.join("SKILL.md");
            ensure!(
                file.symlink_metadata()?.is_file() && fs::read_to_string(&file)? == self.original,
                msg("skill.conflict")
            );
            tx.execute(
                "UPDATE entries SET body=?,fields=?,updated_at=? WHERE id=?",
                rusqlite::params![body, fields, now, id],
            )?;
            (id, file)
        } else {
            let dir = tempfile::Builder::new()
                .prefix("item-")
                .tempdir_in(lib.root.join("files"))?;
            let folder = dir.path().join("skill");
            fs::create_dir(&folder)?;
            let rel = folder
                .strip_prefix(&lib.root)?
                .to_str()
                .context(msg("error.filename_encoding"))?;
            tx.execute("INSERT INTO entries(section,kind,title,body,asset,fields,created_at,updated_at) VALUES(?1,'skill',?2,?3,?4,?5,?6,?6)",rusqlite::params![section,self.title.trim(),body,rel,fields,now])?;
            stage = Some(dir);
            (tx.last_insert_rowid(), folder.join("SKILL.md"))
        };
        upsert_fts_row(
            &tx,
            id,
            self.title.trim(),
            &self.text,
            &load_entry_tags(&tx, id)?,
        )?;
        write_atomic(&file, self.text.as_bytes())?;
        if let Err(e) = tx.commit() {
            if self.id.is_some() {
                write_atomic(&file, self.original.as_bytes())?;
            }
            return Err(e.into());
        }
        if let Some(dir) = stage {
            let _ = dir.keep();
        }
        Ok(id)
    }
}
pub fn window(app: &mut App, ctx: &egui::Context) {
    let lang = app.lang();
    let Some(s) = &mut app.skill else { return };
    if let Some(rx) = &s.job {
        if let Ok(result) = rx.try_recv() {
            s.job = None;
            match result {
                Err(e) => s.error = e.to_string(),
                Ok(text) => {
                    if s.id.is_some() {
                        match crate::notebook::diff(&s.original, &text) {
                            Ok(diff) => {
                                app.changes = Some(diff.lines().map(String::from).collect())
                            }
                            Err(e) => s.error = e.to_string(),
                        }
                    }
                    s.text = text;
                }
            }
        }
    }
    let (mut save, mut cancel) = (false, false);
    egui::Window::new("SKILL.md")
        .collapsible(false)
        .default_size([580., 440.])
        .show(ctx, |ui| {
            ui.weak(tr(lang, "skill.only"));
            if s.id.is_none() {
                ui.add(
                    egui::TextEdit::singleline(&mut s.title).hint_text(tr(lang, "skill.title_new")),
                );
            } else {
                ui.strong(&s.title);
            }
            ui.horizontal(|ui| {
                ui.add_enabled(
                    s.job.is_none(),
                    egui::TextEdit::singleline(&mut s.url)
                        .hint_text("https://github.com/…/blob/main/…/SKILL.md")
                        .desired_width(340.),
                );
                if ui
                    .add_enabled(
                        s.job.is_none() && s.original == s.text,
                        egui::Button::new(tr(lang, "skill.fetch")),
                    )
                    .clicked()
                {
                    let url = s.url.trim().to_owned();
                    s.url = url.clone();
                    let (tx, rx) = mpsc::channel();
                    s.job = Some(rx);
                    s.error.clear();
                    let ctx = ctx.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(fetch(&url));
                        ctx.request_repaint();
                    });
                }
            });
            if s.job.is_some() {
                ui.spinner();
            }
            ui.colored_label(ui.visuals().error_fg_color, &s.error);
            egui::ScrollArea::vertical()
                .max_height((ui.available_height() - 50.).max(90.))
                .show(ui, |ui| {
                    ui.add_enabled(
                        s.job.is_none(),
                        egui::TextEdit::multiline(&mut s.text)
                            .code_editor()
                            .desired_rows(12)
                            .desired_width(f32::INFINITY),
                    );
                });
            ui.horizontal(|ui| {
                save = ui
                    .add_enabled(s.job.is_none(), egui::Button::new(tr(lang, "skill.apply")))
                    .clicked();
                cancel = ui.button(tr(lang, "skill.cancel")).clicked();
            });
        });
    if save {
        match s.save(
            app.library.as_mut().unwrap(),
            app.scope.section().unwrap_or(1),
        ) {
            Err(e) => s.error = e.to_string(),
            Ok(id) => {
                app.skill = None;
                let r = app.reload();
                app.report(r);
                app.navigate_to(id, crate::catalog::Scope::All, None);
            }
        }
    } else if cancel {
        app.skill = None;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn allow_only_public_github_file_paths() {
        assert_eq!(
            raw("https://github.com/example/demo/blob/main/tools/SKILL.md").unwrap(),
            "https://raw.githubusercontent.com/example/demo/main/tools/SKILL.md"
        );
        for bad in [
            "https://example.org/a/b/blob/main/SKILL.md",
            "https://github.com/a/b/blob/main/../SKILL.md",
            "https://github.com/a/b/blob/main/SKILL.md?token=x",
        ] {
            assert!(raw(bad).is_err());
        }
    }
    #[test]
    fn local_skill_update_keeps_other_files_and_detects_conflicts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let s = Skill {
            title: "demo".into(),
            text: "sample".into(),
            ..Default::default()
        };
        let id = s.save(&mut lib, 1)?;
        let mut edit = Skill::edit(&lib, id)?;
        edit.text = "revision".into();
        edit.save(&mut lib, 1)?;
        assert_eq!(lib.full_entry_text(id)?.as_deref(), Some("revision"));
        assert!(edit.save(&mut lib, 1).is_err());
        Ok(())
    }
}
