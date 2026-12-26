use crate::{
    app::App,
    catalog::Scope,
    i18n::{msg, tr},
    kde::Capture,
    model::EntryKind,
};
use anyhow::Result;
use eframe::egui;
use std::{
    collections::HashMap,
    sync::{mpsc, Arc, Mutex},
};
use zbus::{
    blocking::{connection::Builder, Connection},
    zvariant::OwnedValue,
};
const SERVICE: &str = "io.github.skyarse.WorkStash.Runner";
const PATH: &str = "/runner";
type Match = (
    String,
    String,
    String,
    i32,
    f64,
    HashMap<String, OwnedValue>,
);
#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Note,
    Entry(i64),
    Project(i64),
}
struct Item {
    label: String,
    search: String,
    action: Action,
}
type Items = Arc<Mutex<Vec<Item>>>;
type Request = (Action, String);
struct Service {
    items: Items,
    tx: mpsc::SyncSender<Request>,
    ctx: egui::Context,
    token: Mutex<String>,
}
#[zbus::interface(name = "org.kde.krunner1")]
impl Service {
    fn actions(&self) -> Vec<(String, String, String)> {
        vec![]
    }
    fn teardown(&self) {
        self.token.lock().unwrap().clear();
    }
    fn set_activation_token(&self, token: &str) {
        if token.len() <= 4096 {
            *self.token.lock().unwrap() = token.into();
        }
    }
    #[zbus(name = "Match")]
    fn matches(&self, query: &str) -> Vec<Match> {
        if query.len() > 512 {
            return vec![];
        }
        let Some(q) = query
            .strip_prefix("ws ")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return vec![];
        };
        let q = q.to_lowercase();
        self.items
            .lock()
            .unwrap()
            .iter()
            .filter(|i| {
                if q == "new" {
                    i.action == Action::Note
                } else {
                    i.action != Action::Note && i.search.contains(&q)
                }
            })
            .take(12)
            .map(|i| {
                (
                    i.id(),
                    i.label.clone(),
                    "io.github.skyarse.WorkStash".into(),
                    70,
                    0.95,
                    HashMap::new(),
                )
            })
            .collect()
    }
    fn run(&self, match_id: &str, action_id: &str) {
        if !action_id.is_empty() {
            return;
        }
        let token = std::mem::take(&mut *self.token.lock().unwrap());
        if let Some(item) = self
            .items
            .lock()
            .unwrap()
            .iter()
            .find(|i| i.id() == match_id)
        {
            let _ = self.tx.try_send((item.action, token));
            self.ctx.request_repaint();
        }
    }
}
impl Item {
    fn id(&self) -> String {
        match self.action {
            Action::Note => "new".into(),
            Action::Entry(id) => format!("entry{id}"),
            Action::Project(id) => format!("project{id}"),
        }
    }
    fn entry(id: i64, title: &str, kind: EntryKind) -> Option<Self> {
        if kind == EntryKind::Credential {
            return None;
        }
        let aliases = match kind {
            EntryKind::Workflow => "n8n",
            EntryKind::Skill => "github",
            _ => "",
        };
        Some(Self {
            label: format!("WorkStash · {title}"),
            search: format!("{title} {} {aliases}", kind.as_db_str()).to_lowercase(),
            action: Action::Entry(id),
        })
    }
}
pub struct Runner {
    _bus: Connection,
    items: Items,
    rx: mpsc::Receiver<Request>,
}
impl Drop for Runner {
    fn drop(&mut self) {
        self.items.lock().unwrap().clear();
    }
}
fn connect(ctx: &egui::Context) -> Result<Runner> {
    let (tx, rx) = mpsc::sync_channel(4);
    let items = Items::default();
    let service = Service {
        items: items.clone(),
        tx,
        ctx: ctx.clone(),
        token: Default::default(),
    };
    let bus = Builder::session()?
        .name(SERVICE)?
        .serve_at(PATH, service)?
        .build()?;
    Ok(Runner {
        _bus: bus,
        items,
        rx,
    })
}
pub fn update(app: &mut App, ctx: &egui::Context, dirty: bool) {
    if app.library.is_none()
        || app.vault.locked()
        || !app.desk.settings.runner
        || !app.desk.enabled("desk.kde")
    {
        app.runner = None;
        return;
    }
    let fresh = app.runner.is_none();
    if fresh {
        match connect(ctx) {
            Err(e) => {
                app.desk.settings.runner = false;
                app.status = format!("{} · {e}", msg("kr.fail"));
                return;
            }
            Ok(r) => app.runner = Some(r),
        }
    }
    let Some(r) = app.runner.as_ref() else { return };
    if dirty || fresh {
        let mut items = Vec::new();
        if app.desk.enabled("kind.note") {
            items.push(Item {
                label: tr(app.lang(), "kr.new").into(),
                search: String::new(),
                action: Action::Note,
            });
        }
        for p in app.board.list.iter().filter(|p| !p.archived) {
            let alias = if p.repo.is_empty() { "" } else { "github" };
            items.push(Item {
                label: format!("WorkStash · {}", p.name),
                search: format!("{} {alias} {}", p.name, p.repo).to_lowercase(),
                action: Action::Project(p.id),
            });
        }
        items.extend(
            app.entries
                .iter()
                .filter(|e| app.desk.enabled(crate::desk::kind_key(e.kind)))
                .filter_map(|e| Item::entry(e.id, &e.title, e.kind)),
        );
        *r.items.lock().unwrap() = items;
    }
    if let Ok((action, token)) = r.rx.try_recv() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        if !token.is_empty() {
            app.runner_token = Some(token);
        }
        match action {
            Action::Entry(id) => app.navigate_to(id, Scope::All, None),
            Action::Project(id) => {
                app.board.show_archived = false;
                app.board.edit = None;
                app.board.select(id);
            }
            Action::Note => {
                if matches!(app.capture, Capture::None) {
                    app.capture = Capture::note()
                }
            }
        }
        ctx.request_repaint();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_fields_are_not_indexed() {
        assert!(Item::entry(1, "docker", EntryKind::Credential).is_none());
        let (tx, _) = mpsc::sync_channel(1);
        let s = Service {
            items: Default::default(),
            token: Default::default(),
            ctx: Default::default(),
            tx,
        };
        s.items
            .lock()
            .unwrap()
            .push(Item::entry(2, "Сервер", EntryKind::Workflow).unwrap());
        assert_eq!(s.matches("ws сервер").len(), 1);
        assert!(s.matches("сервер").is_empty());
        assert_eq!(s.matches("ws n8n")[0].0, "entry2");
    }
    #[test]
    fn runner_session_bus() -> Result<()> {
        if std::env::var_os("WORKSTASH_TEST_RUNNER").is_none() {
            return Ok(());
        }
        let r = connect(&egui::Context::default())?;
        let client = Connection::session()?;
        let proxy = zbus::blocking::Proxy::new(&client, SERVICE, PATH, "org.kde.krunner1")?;
        r.items
            .lock()
            .unwrap()
            .push(Item::entry(4, "Docker", EntryKind::Note).unwrap());
        let rows: Vec<Match> = proxy.call("Match", &("ws docker",))?;
        assert_eq!(rows.len(), 1);
        proxy.call::<_, _, ()>("Run", &(rows[0].0.as_str(), ""))?;
        assert_eq!(r.rx.try_recv()?.0, Action::Entry(4));
        r.items.lock().unwrap().clear();
        let rows: Vec<Match> = proxy.call("Match", &("ws docker",))?;
        assert!(rows.is_empty());
        Ok(())
    }
}
