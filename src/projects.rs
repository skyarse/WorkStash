use crate::{
    app::App,
    catalog::Scope,
    i18n::{msg, tr, Lang},
    library::{unix_now, Library},
    model::{expiry, web_url},
};
use anyhow::{ensure, Result};
use eframe::egui;
use rusqlite::{params, Connection};
use std::collections::HashSet;

pub fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch("
    CREATE TABLE IF NOT EXISTS sync_times(base TEXT PRIMARY KEY,checked INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS projects(
        id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE,
        description TEXT NOT NULL, tech TEXT NOT NULL, link TEXT NOT NULL, repo TEXT NOT NULL,
        archived INTEGER NOT NULL DEFAULT 0);
    CREATE TABLE IF NOT EXISTS project_entries(
        project INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        entry INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
        PRIMARY KEY(project,entry));
    CREATE INDEX IF NOT EXISTS by_entry ON project_entries(entry);
    CREATE TABLE IF NOT EXISTS project_tasks(
        id INTEGER PRIMARY KEY, project INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        title TEXT NOT NULL,priority INTEGER NOT NULL,due TEXT NOT NULL,done INTEGER NOT NULL DEFAULT 0);
    CREATE INDEX IF NOT EXISTS by_project ON project_tasks(project);
    CREATE TABLE IF NOT EXISTS activity(
        id INTEGER PRIMARY KEY AUTOINCREMENT, created INTEGER NOT NULL,kind TEXT NOT NULL,
        project INTEGER REFERENCES projects(id) ON DELETE SET NULL,seen INTEGER DEFAULT 0);
    CREATE TRIGGER IF NOT EXISTS project_changes AFTER UPDATE OF title,body,asset ON entries
    WHEN OLD.title IS NOT NEW.title OR OLD.body IS NOT NEW.body OR OLD.asset IS NOT NEW.asset BEGIN
        INSERT INTO activity(created,kind,project,seen)
        SELECT unixepoch(),'pr.changed',project,1 FROM project_entries WHERE entry=NEW.id;
    END;
    CREATE TRIGGER IF NOT EXISTS cap_activity AFTER INSERT ON activity BEGIN
        DELETE FROM activity WHERE id<=NEW.id-500;
    END;")?;
    Ok(())
}

pub fn record(db: &Connection, kind: &str, project: Option<i64>) -> Result<()> {
    db.execute(
        "INSERT INTO activity(created,kind,project) VALUES(?,?,?)",
        params![unix_now(), kind, project],
    )?;
    Ok(())
}

#[derive(Default, Clone)]
pub struct Project {
    pub id: i64,
    pub name: String,
    description: String,
    tech: String,
    link: String,
    pub repo: String,
    pub archived: bool,
    linked: HashSet<i64>,
    tasks: Vec<Task>,
    hosts: Vec<(i64, String)>,
}
#[derive(Default, Clone)]
struct Task {
    id: i64,
    title: String,
    priority: i32,
    due: String,
    done: bool,
}
struct Event {
    date: String,
    kind: String,
    project: Option<i64>,
    seen: bool,
}
#[derive(Default)]
pub struct Board {
    pub github: crate::github::Hub,
    pub open: bool,
    pub events: bool,
    pub help: bool,
    pub list: Vec<Project>,
    history: Vec<Event>,
    pub unread: usize,
    selected: i64,
    tab: usize,
    pub edit: Option<Project>,
    task: Task,
    filter: String,
    template: usize,
    pub dirty: bool,
    error: String,
    pub show_archived: bool,
}

pub fn repo_valid(s: &str) -> bool {
    let valid = |v: &str| {
        !matches!(v, "" | "." | "..")
            && v.len() <= 100
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    s.is_empty() || s.split_once('/').is_some_and(|(a, b)| valid(a) && valid(b))
}
const TEMPLATES: [(&str, &str); 6] = [
    ("pr.blank", ""),
    ("GitHub", "GitHub"),
    ("Docker", "Docker, Compose"),
    ("n8n", "n8n"),
    ("template.infra", "Linux, SSH"),
    ("template.ai", "AI"),
];
const PRIORITIES: [&str; 3] = ["pr.low", "pr.normal", "pr.high"];
impl Board {
    pub fn refresh(&mut self, db: &Connection) -> Result<()> {
        let mut list=db.prepare("SELECT id,name,description,tech,link,repo,archived FROM projects ORDER BY archived,name COLLATE NOCASE")?.query_map([],|r|Ok(Project{id:r.get(0)?,name:r.get(1)?,description:r.get(2)?,tech:r.get(3)?,link:r.get(4)?,repo:r.get(5)?,archived:r.get(6)?,..Default::default()}))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let index: std::collections::HashMap<_, _> =
            list.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
        let mut stmt=db.prepare("SELECT project,entry,title,
               CASE WHEN json_valid(fields) THEN coalesce(json_extract(fields,'$.host'),'')!='' ELSE 0 END
            FROM project_entries JOIN entries ON entry=entries.id WHERE trashed_at IS NULL ORDER BY title")?;
        for pair in stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get::<_, bool>(3)?,
            ))
        })? {
            let (pid, e, title, is_host) = pair?;
            if let Some(i) = index.get(&pid) {
                list[*i].linked.insert(e);
                if is_host {
                    list[*i].hosts.push((e, title));
                }
            }
        }
        let mut stmt=db.prepare("SELECT project,id,title,priority,due,done FROM project_tasks ORDER BY done,priority DESC,due='',due,id")?;
        for item in stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                Task {
                    id: r.get(1)?,
                    title: r.get(2)?,
                    priority: r.get::<_, i32>(3)?.clamp(0, 2),
                    due: r.get(4)?,
                    done: r.get(5)?,
                },
            ))
        })? {
            let (pid, t) = item?;
            if let Some(i) = index.get(&pid) {
                list[*i].tasks.push(t);
            }
        }
        let events=db.prepare("SELECT strftime('%Y-%m-%d %H:%M',created,'unixepoch','localtime'),kind,project,seen FROM activity ORDER BY id DESC LIMIT 500")?.query_map([],|r|Ok(Event{date:r.get(0)?,kind:r.get(1)?,project:r.get(2)?,seen:r.get(3)?}))?.collect::<rusqlite::Result<Vec<_>>>()?;
        self.unread = events.iter().filter(|v| !v.seen).count();
        self.history = events;
        self.list = list;
        self.dirty = false;
        Ok(())
    }
    fn save(&mut self, lib: &mut Library, p: &Project) -> Result<()> {
        ensure!(!p.name.trim().is_empty(), msg("error.title"));
        if !p.link.is_empty() {
            web_url(&p.link)?;
        }
        ensure!(repo_valid(p.repo.trim()), msg("pr.repo"));
        let tx = lib.db.transaction()?;
        let id=tx.query_row("INSERT INTO projects(id,name,description,tech,link,repo,archived) VALUES(NULLIF(?1,0),?2,?3,?4,?5,?6,?7)
          ON CONFLICT(id) DO UPDATE SET name=excluded.name,description=excluded.description,tech=excluded.tech,link=excluded.link,repo=excluded.repo,archived=excluded.archived RETURNING id",
            params![p.id,p.name.trim(),p.description,p.tech,p.link.trim(),p.repo.trim(),p.archived],|r|r.get(0))?;
        if p.id == 0 && self.template > 0 {
            for key in [
                "pr.plan",
                ["", "pr.git", "pr.dock", "pr.flow", "pr.infra", "pr.ai"][self.template],
                "pr.check",
            ] {
                tx.execute(
                    "INSERT INTO project_tasks(project,title,priority,due) VALUES(?,?,1,'')",
                    params![id, msg(key)],
                )?;
            }
        }
        record(&tx, "pr.saved", Some(id))?;
        tx.commit()?;
        self.select(id);
        self.show_archived = p.archived;
        self.edit = None;
        self.dirty = true;
        Ok(())
    }
    pub fn select(&mut self, id: i64) {
        if self.selected != id {
            self.task = Task {
                priority: 1,
                ..Default::default()
            };
            self.filter.clear();
        }
        self.selected = id;
        self.tab = 0;
        self.open = true;
    }
    fn change(&mut self, lib: &mut Library, cmd: Change) -> Result<()> {
        let db = lib.db.transaction()?;
        let id = self.selected;
        let key = match cmd {
            Change::Link(entry, on) => {
                db.execute(
                    if on {
                        "INSERT OR IGNORE INTO project_entries(project,entry) VALUES(?,?)"
                    } else {
                        "DELETE FROM project_entries WHERE project=? AND entry=?"
                    },
                    [id, entry],
                )?;
                if on {
                    "pr.added"
                } else {
                    "pr.removed"
                }
            }
            Change::Task(mut t) => {
                ensure!(!t.title.trim().is_empty(), msg("error.title"));
                t.due = t.due.trim().to_owned();
                expiry(&t.due)?;
                if t.id == 0 {
                    db.execute(
                        "INSERT INTO project_tasks(project,title,priority,due) VALUES(?,?,?,?)",
                        params![id, t.title.trim(), t.priority, t.due],
                    )?;
                } else {
                    db.execute("UPDATE project_tasks SET title=?,priority=?,due=?,done=? WHERE id=? AND project=?",params![t.title.trim(),t.priority,t.due,t.done,t.id,id])?;
                }
                if self.task.id == t.id {
                    self.task = Task {
                        priority: 1,
                        ..Default::default()
                    };
                }
                if t.done {
                    "pr.completed"
                } else {
                    "pr.task_changed"
                }
            }
        };
        record(&db, key, Some(id))?;
        db.commit()?;
        self.dirty = true;
        Ok(())
    }
    fn history(
        history: &[Event],
        list: &[Project],
        ui: &mut egui::Ui,
        lang: Lang,
        id: Option<i64>,
    ) {
        for e in history.iter().filter(|e| id.is_none() || id == e.project) {
            ui.horizontal_wrapped(|ui| {
                ui.weak(&e.date);
                if let Some(p) = list.iter().find(|p| Some(p.id) == e.project) {
                    ui.strong(&p.name);
                }
                if e.seen {
                    ui.label(tr(lang, &e.kind));
                } else {
                    ui.strong(tr(lang, &e.kind));
                }
            });
        }
    }
}
enum Change {
    Link(i64, bool),
    Task(Task),
}

fn field(ui: &mut egui::Ui, value: &mut String, label: &str) {
    ui.label(label);
    ui.add(egui::TextEdit::singleline(value).desired_width(f32::INFINITY));
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let lang = app.lang();
    let Some(lib) = app.library.as_mut() else {
        return;
    };
    let board = &mut app.board;
    if board.dirty {
        if let Err(e) = board.refresh(&lib.db) {
            app.status = e.to_string();
            board.dirty = false;
        }
    }
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F1)) {
        board.help = !board.help;
    }
    if board.help {
        egui::Window::new(tr(lang, "pr.help"))
            .default_width(470.)
            .open(&mut board.help)
            .vscroll(true)
            .show(ctx, |ui| {
                for key in [
                    "pr.quick",
                    "pr.title",
                    "GitHub",
                    "kind.prompt",
                    "kind.credential",
                    "kind.workflow",
                    "popup.backup_heading",
                    "desk.kde",
                ] {
                    ui.collapsing(tr(lang, key), |ui| {
                        ui.label(tr(lang, &format!("help.{key}")));
                    });
                }
            });
    }
    if board.events {
        let mut open = true;
        egui::Window::new(tr(lang, "pr.events"))
            .open(&mut open)
            .default_size([500., 360.])
            .show(ctx, |ui| {
                if ui.button(tr(lang, "pr.read")).clicked() {
                    match lib
                        .db
                        .execute("UPDATE activity SET seen=1 WHERE seen=0", [])
                    {
                        Ok(_) => board.dirty = true,
                        Err(e) => app.status = e.to_string(),
                    }
                }
                if board.history.is_empty() {
                    ui.weak(tr(lang, "pr.empty"));
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    Board::history(&board.history, &board.list, ui, lang, None)
                });
            });
        board.events = open;
    }
    let account = app
        .desk
        .settings
        .github
        .entry(lib.root.clone())
        .or_default();
    crate::github::poll(board, lib, account, app.desk.settings.notifications, ctx);
    if !board.open {
        return;
    }
    let mut open = true;
    let mut jump = None;
    let mut command = None;
    let mut selected = board
        .list
        .iter()
        .find(|p| p.archived == board.show_archived)
        .filter(|_| {
            !board
                .list
                .iter()
                .any(|p| p.id == board.selected && p.archived == board.show_archived)
        })
        .map(|p| p.id);
    egui::Window::new(tr(lang, "pr.title"))
        .default_size([710., 520.])
        .open(&mut open)
        .show(ctx, |ui| {
            if !board.error.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &board.error);
            }
            if let Some(p) = &mut board.edit {
                let mut save = false;
                let mut cancel = false;
                egui::ScrollArea::vertical()
                    .id_salt("project_edit")
                    .show(ui, |ui| {
                        if p.id == 0 {
                            ui.horizontal_wrapped(|ui| {
                                for (i, (key, tech)) in TEMPLATES.iter().enumerate() {
                                    if ui
                                        .selectable_value(&mut board.template, i, tr(lang, key))
                                        .changed()
                                    {
                                        p.tech = tech.to_string();
                                    }
                                }
                            });
                        }
                        field(ui, &mut p.name, tr(lang, "editor.title"));
                        field(ui, &mut p.tech, tr(lang, "pr.tech"));
                        field(ui, &mut p.link, tr(lang, "editor.url"));
                        field(ui, &mut p.repo, tr(lang, "pr.repo"));
                        ui.label(tr(lang, "pr.info"));
                        ui.add(
                            egui::TextEdit::multiline(&mut p.description)
                                .desired_rows(4)
                                .desired_width(f32::INFINITY),
                        );
                        ui.checkbox(&mut p.archived, tr(lang, "pr.archived"));
                        ui.horizontal(|ui| {
                            save = ui.button(tr(lang, "editor.save")).clicked();
                            cancel = ui.button(tr(lang, "editor.cancel")).clicked();
                        });
                    });
                if save {
                    let p = p.clone();
                    board.error = board
                        .save(lib, &p)
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_default();
                } else if cancel {
                    board.edit = None;
                    board.error.clear();
                }
                return;
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr(lang, "pr.create")).clicked() {
                    board.template = 0;
                    board.edit = Some(Default::default());
                }
                ui.checkbox(&mut board.show_archived, tr(lang, "pr.archived"));
                if ui.button(tr(lang, "pr.events")).clicked() {
                    board.events = true;
                }
            });
            egui::ScrollArea::horizontal()
                .id_salt("project_names")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for p in board
                            .list
                            .iter()
                            .filter(|p| p.archived == board.show_archived)
                        {
                            if ui
                                .selectable_label(board.selected == p.id, &p.name)
                                .clicked()
                            {
                                selected = Some(p.id);
                            }
                        }
                    });
                });
            if let Some(id) = selected {
                board.select(id);
            }
            let Some(p) = board
                .list
                .iter()
                .find(|p| p.id == board.selected && p.archived == board.show_archived)
            else {
                ui.label(tr(lang, "pr.choose"));
                return;
            };
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                for (i, key) in ["pr.about", "pr.items", "pr.tasks", "pr.history", "GitHub"]
                    .iter()
                    .enumerate()
                {
                    ui.selectable_value(&mut board.tab, i, tr(lang, key));
                }
            });
            egui::ScrollArea::vertical()
                .id_salt(("pr.content", p.id, board.tab))
                .show(ui, |ui| match board.tab {
                    0 => {
                        ui.heading(&p.name);
                        ui.label(&p.description);
                        ui.weak(&p.tech);
                        if !p.hosts.is_empty() && !app.desk.settings.disabled.contains("desk.hosts")
                        {
                            ui.strong(tr(lang, "desk.hosts"));
                            for (id, title) in &p.hosts {
                                if ui.link(title).clicked() {
                                    jump = Some(*id);
                                }
                            }
                        }
                        if let Ok(url) = web_url(&p.link) {
                            ui.hyperlink(url.as_str());
                        }
                        if !p.repo.is_empty() && repo_valid(&p.repo) {
                            ui.hyperlink(format!("https://github.com/{}", p.repo));
                        }
                        ui.label(format!(
                            "{} {}   ·   {} {}",
                            tr(lang, "pr.items"),
                            p.linked.len(),
                            tr(lang, "pr.tasks"),
                            p.tasks.iter().filter(|t| !t.done).count()
                        ));
                        if ui.button(tr(lang, "details.edit")).clicked() {
                            board.edit = Some(p.clone());
                        }
                    }
                    1 => {
                        ui.add(
                            egui::TextEdit::singleline(&mut board.filter)
                                .hint_text(tr(lang, "pr.filter"))
                                .desired_width(f32::INFINITY),
                        );
                        let query = board.filter.to_lowercase();
                        for e in app.entries.iter().filter(|e| {
                            p.linked.contains(&e.id)
                                || (!query.is_empty() && e.title.to_lowercase().contains(&query))
                        }) {
                            let mut on = p.linked.contains(&e.id);
                            ui.horizontal_wrapped(|ui| {
                                if ui.checkbox(&mut on, e.kind.label(lang)).changed() {
                                    command = Some(Change::Link(e.id, on));
                                }
                                if ui.link(&e.title).clicked() {
                                    jump = Some(e.id);
                                }
                            });
                        }
                    }
                    2 => {
                        let t = &mut board.task;
                        ui.add(
                            egui::TextEdit::singleline(&mut t.title)
                                .hint_text(tr(lang, "pr.task"))
                                .desired_width(f32::INFINITY),
                        );
                        ui.horizontal_wrapped(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut t.due)
                                    .hint_text(tr(lang, "pr.due"))
                                    .desired_width(145.),
                            );
                            for (i, key) in PRIORITIES.iter().enumerate() {
                                ui.selectable_value(&mut t.priority, i as i32, tr(lang, key));
                            }
                            if ui.button(tr(lang, "editor.save")).clicked() {
                                command = Some(Change::Task(t.clone()));
                            }
                        });
                        ui.separator();
                        let today = time::OffsetDateTime::now_utc().date().to_string();
                        for t in &p.tasks {
                            ui.push_id(t.id, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    let mut done = t.done;
                                    if ui.checkbox(&mut done, &t.title).changed() {
                                        command = Some(Change::Task(Task { done, ..t.clone() }));
                                    }
                                    ui.weak(tr(lang, PRIORITIES[t.priority as usize]));
                                    if !done && !t.due.is_empty() && t.due < today {
                                        ui.colored_label(ui.visuals().warn_fg_color, &t.due);
                                    } else {
                                        ui.label(&t.due);
                                    }
                                    if ui.small_button(tr(lang, "details.edit")).clicked() {
                                        board.task = t.clone();
                                    }
                                })
                            });
                        }
                    }
                    4 => crate::github::panel(&mut board.github, ui, lang, p.id, &p.repo, account),
                    _ => Board::history(&board.history, &board.list, ui, lang, Some(p.id)),
                });
        });
    if let Some(c) = command {
        board.error = board
            .change(lib, c)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
    }
    board.open = open && jump.is_none();
    if let Some(id) = jump {
        app.navigate_to(id, Scope::All, None);
    }
}

pub fn home(app: &mut App, ui: &mut egui::Ui) {
    if app.desk.settings.hidden.contains("pr.title") {
        return;
    }
    let lang = app.lang();
    let board = &mut app.board;
    let mut id = None;
    ui.horizontal_wrapped(|ui| {
        if ui.button(tr(lang, "pr.title")).clicked() {
            board.open = true;
        }
        for p in board.list.iter().filter(|p| !p.archived).take(6) {
            let pending = p.tasks.iter().filter(|t| !t.done).count();
            if ui.link(format!("{} ({pending})", p.name)).clicked() {
                id = Some(p.id);
            }
        }
        if ui
            .button(format!("{} ({})", tr(lang, "pr.events"), board.unread))
            .clicked()
        {
            board.events = true;
        }
    });
    if let Some(id) = id {
        board.show_archived = false;
        board.select(id);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_project_tabs_render_in_a_compact_window() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut app = App::default();
        app.load(d.path())?;
        app.board.template = 1;
        app.board.save(
            app.library.as_mut().unwrap(),
            &Project {
                name: "Sample".into(),
                repo: "owner/example".into(),
                ..Default::default()
            },
        )?;
        let ctx = egui::Context::default();
        for tab in 0..5 {
            app.board.tab = tab;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(740., 500.),
                )),
                ..Default::default()
            };
            ctx.run_ui(input, |ctx| app.show(ctx))
                .drop_without_applying_deltas();
            assert_eq!(app.board.tab, tab);
        }
        assert_eq!(app.board.list[0].tasks.len(), 3);
        Ok(())
    }
    #[test]
    fn projects_share_materials_across_reopen() -> Result<()> {
        let d = tempfile::tempdir()?;
        let previous = Library::open(d.path())?;
        previous.db.execute_batch("DROP TRIGGER project_changes;DROP TABLE sync_times;DROP TABLE project_entries;DROP TABLE project_tasks;DROP TABLE projects;DROP TABLE activity;PRAGMA user_version=8;")?;
        drop(previous);
        let mut lib = Library::open(d.path())?;
        lib.db.execute("INSERT INTO entries(section,title,kind,body,created_at,updated_at) VALUES(1,'sample','note','',1,1)",[])?;
        let entry = lib.db.last_insert_rowid();
        let mut b = Board::default();
        for name in ["alpha", "beta"] {
            b.save(
                &mut lib,
                &Project {
                    name: name.into(),
                    ..Default::default()
                },
            )?;
            b.change(&mut lib, Change::Link(entry, true))?;
        }
        lib.db.execute(
            "UPDATE entries SET body='new', fields=json_object('host','example.test') WHERE id=?",
            [entry],
        )?;
        b.refresh(&lib.db)?;
        assert_eq!(
            b.history.iter().filter(|e| e.kind == "pr.changed").count(),
            2
        );
        assert!(b.list.iter().all(|p| p.hosts.len() == 1));
        assert!(b
            .change(
                &mut lib,
                Change::Task(Task {
                    title: "test".into(),
                    due: "2026-02-31".into(),
                    ..Default::default()
                })
            )
            .is_err());
        b.change(
            &mut lib,
            Change::Task(Task {
                title: "test".into(),
                priority: 2,
                ..Default::default()
            }),
        )?;
        drop(lib);
        let mut lib = Library::open(d.path())?;
        b.refresh(&lib.db)?;
        assert_eq!(b.list.len(), 2);
        assert!(b.list.iter().all(|p| p.linked.contains(&entry)));
        assert_eq!(b.list[1].tasks[0].priority, 2);
        b.change(&mut lib, Change::Link(entry, false))?;
        b.refresh(&lib.db)?;
        assert!(!b.list[1].linked.contains(&entry) && b.list[0].linked.contains(&entry));
        Ok(())
    }
}
