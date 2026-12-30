use crate::{
    desktop,
    i18n::{msg, tr, Lang},
    library::{unix_now, Library},
    projects::{record, repo_valid, Board},
};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::Read,
    sync::mpsc::{self, Receiver},
    time::Duration,
};
use zeroize::Zeroizing;

#[derive(Default, Serialize, Deserialize)]
pub struct Account {
    key_id: Option<String>,
    watches: BTreeMap<i64, Watch>,
}
#[derive(Default, Serialize, Deserialize)]
struct Watch {
    repo: String,
    next: i64,
    release: Option<u64>,
    build: Option<(u64, u64)>,
    failed: bool,
}
#[derive(Default)]
pub struct Hub {
    token: Zeroizing<String>,
    result: Option<(String, usize, Vec<Row>)>,
    fetch: Option<Receiver<Result<Page>>>,
    write: Option<(Option<String>, Receiver<Result<()>>)>,
    error: String,
    poll: Option<Receiver<Update>>,
}
impl Hub {
    pub fn writing(&self) -> bool {
        self.write.is_some()
    }

    pub fn lock(&mut self) {
        *self = Self {
            write: self.write.take(),
            ..Default::default()
        };
    }

    pub fn finish_write(&mut self, account: &mut Account) -> Result<bool> {
        let Some((id, rx)) = self.write.take() else {
            return Ok(false);
        };
        match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                self.write = Some((id, rx));
                return Ok(false);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                anyhow::bail!(msg("error.keyring_interrupted"))
            }
            Ok(result) => result?,
        }
        account.key_id = id;
        self.token = Default::default();
        self.result = None;
        self.error.clear();
        Ok(true)
    }
}

struct Update {
    id: i64,
    repo: String,
    result: Result<(u64, (u64, u64), bool)>,
}
type Page = (String, usize, Vec<Row>);
struct Row {
    title: String,
    detail: String,
    link: String,
}
const VIEWS: [(&str, &str); 9] = [
    ("gh.commits", "commits"),
    ("gh.branches", "branches"),
    ("gh.releases", "releases"),
    ("gh.pr", "pulls?state=open"),
    ("gh.issues", "issues?state=open"),
    ("gh.builds", "actions/runs"),
    ("gh.files", "actions/artifacts"),
    ("gh.alerts", "code-scanning/alerts?state=open"),
    ("gh.repos", ""),
];

fn get(repo: &str, path: &str, key: &str) -> Result<Value> {
    ensure!(!repo.is_empty() && repo_valid(repo), msg("pr.repo"));
    let endpoint = if path.is_empty() {
        if key.is_empty() {
            format!(
                "users/{}/repos?sort=updated",
                repo.split('/').next().unwrap()
            )
        } else {
            "user/repos?sort=updated".to_owned()
        }
    } else {
        format!("repos/{repo}/{path}")
    };
    let sep = if endpoint.contains('?') { '&' } else { '?' };
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .redirects(0)
        .build();
    let mut req = agent
        .get(&format!(
            "https://api.github.com/{endpoint}{sep}per_page=30"
        ))
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", "WorkStash");
    if !key.is_empty() {
        ensure!(key.bytes().all(|b| b.is_ascii_graphic()), msg("gh.auth"));
        req = req.set("Authorization", &format!("Bearer {key}"));
    }
    let response = req.call().map_err(|e| match e {
        ureq::Error::Status(n, _) => anyhow::anyhow!("GitHub HTTP {n} · {}", msg("gh.auth")),
        _ => anyhow::anyhow!(msg("gh.network")),
    })?;
    ensure!(response.status() == 200, msg("gh.network"));
    let mut bytes = Vec::new();
    const MAX: u64 = 6 * 1024 * 1024;
    response
        .into_reader()
        .take(MAX + 1)
        .read_to_end(&mut bytes)?;
    ensure!((bytes.len() as u64) <= MAX, msg("gh.network"));
    Ok(serde_json::from_slice(&bytes)?)
}
fn parse(repo: &str, tab: usize, v: &Value) -> Result<Vec<Row>> {
    let rows = match tab {
        5 => &v["workflow_runs"],
        6 => &v["artifacts"],
        _ => v,
    }
    .as_array()
    .context(msg("gh.network"))?;
    let text = |v: &Value| {
        v.as_str()
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(240)
            .collect::<String>()
    };
    let mut result = Vec::new();
    for r in rows {
        if tab == 4 && r.get("pull_request").is_some() {
            continue;
        }
        let mut link = text(&r["html_url"]);
        let (title, detail) = match tab {
            0 => (
                text(&r["commit"]["message"]),
                text(&r["commit"]["author"]["date"]),
            ),
            1 => {
                link = format!("https://github.com/{repo}/tree/{}", text(&r["name"]));
                (
                    text(&r["name"]),
                    text(&r["commit"]["sha"]).chars().take(8).collect(),
                )
            }
            2 => (text(&r["tag_name"]), text(&r["published_at"])),
            3 | 4 => (
                text(&r["title"]),
                format!("#{} · {}", r["number"], text(&r["user"]["login"])),
            ),
            5 => (
                text(&r["name"]),
                format!(
                    "{} · {} · {}",
                    text(&r["head_branch"]),
                    text(if r["conclusion"].is_null() {
                        &r["status"]
                    } else {
                        &r["conclusion"]
                    }),
                    text(&r["created_at"])
                ),
            ),
            6 => {
                if r["expired"] == true {
                    continue;
                }
                if let (Some(run), Some(id)) = (r["workflow_run"]["id"].as_u64(), r["id"].as_u64())
                {
                    link = format!("https://github.com/{repo}/actions/runs/{run}/artifacts/{id}");
                }
                (text(&r["name"]), format!("{} B", r["size_in_bytes"]))
            }
            7 => (
                text(&r["rule"]["description"]),
                text(&r["rule"]["severity"]),
            ),
            _ => (text(&r["full_name"]), text(&r["description"])),
        };
        if !link.starts_with("https://github.com/") {
            link.clear();
        }
        result.push(Row {
            title,
            detail,
            link,
        });
    }
    Ok(result)
}
fn key(id: Option<String>, token: Zeroizing<String>) -> Result<Zeroizing<String>> {
    if token.is_empty() {
        if let Some(id) = id {
            return desktop::read_secret_blocking(&id);
        }
    }
    Ok(token)
}
fn latest(repo: &str, secret: &str) -> Result<(u64, (u64, u64), bool)> {
    let releases = get(repo, "releases", secret)?;
    let builds = get(repo, "actions/runs?status=completed", secret)?;
    let run = &builds["workflow_runs"][0];
    ensure!(
        releases.is_array() && builds["workflow_runs"].is_array(),
        msg("gh.network")
    );
    Ok((
        releases[0]["id"].as_u64().unwrap_or(0),
        (
            run["id"].as_u64().unwrap_or(0),
            run["run_attempt"].as_u64().unwrap_or(0),
        ),
        run["conclusion"] == "success",
    ))
}
pub fn poll(
    board: &mut Board,
    lib: &Library,
    account: &mut Account,
    notify: bool,
    ctx: &egui::Context,
) {
    let is_open = board.open;
    let h = &mut board.github;
    if !is_open && !h.token.is_empty() {
        h.token = Default::default();
    }
    if let Some(res) = h.fetch.as_ref().and_then(|rx| rx.try_recv().ok()) {
        h.fetch = None;
        match res {
            Ok(r) => h.result = Some(r),
            Err(e) => h.error = e.to_string(),
        }
    }
    if let Some(update) = h.poll.as_ref().and_then(|rx| rx.try_recv().ok()) {
        h.poll = None;
        if let Some(w) = account
            .watches
            .get_mut(&update.id)
            .filter(|w| w.repo == update.repo)
        {
            let mut event = |k| {
                if let Err(e) = record(&lib.db, k, Some(update.id)) {
                    h.error = e.to_string();
                }
                board.dirty = true;
                if notify {
                    desktop::notify(msg(k));
                }
            };
            match update.result {
                Ok((rel, build, success)) => {
                    if w.release.replace(rel).is_some_and(|prev| prev != rel) && rel != 0 {
                        event("gh.new_release");
                    }
                    if w.build.replace(build).is_some_and(|prev| prev != build) && build.0 != 0 {
                        event(if success { "gh.ok" } else { "gh.failed" });
                    }
                    w.failed = false;
                }
                Err(_) => {
                    if !w.failed {
                        event("gh.error");
                    }
                    w.failed = true;
                }
            }
        }
    }
    if account.watches.is_empty() || h.poll.is_some() {
        return;
    }
    let now = unix_now();
    for (&id, w) in &mut account.watches {
        if !board
            .list
            .iter()
            .any(|p| p.id == id && p.repo == w.repo && !p.archived)
        {
            continue;
        }
        if w.next > now {
            ctx.request_repaint_after(Duration::from_secs((w.next - now) as u64));
            continue;
        }
        w.next = now + 1800;
        let (tx, rx) = mpsc::channel();
        h.poll = Some(rx);
        let token = account.key_id.clone();
        let repo = w.repo.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = key(token, Default::default()).and_then(|k| latest(&repo, &k));
            let _ = tx.send(Update { id, repo, result });
            ctx.request_repaint();
        });
        break;
    }
}
pub fn panel(h: &mut Hub, ui: &mut egui::Ui, lang: Lang, id: i64, repo: &str, a: &mut Account) {
    if repo.is_empty() || !repo_valid(repo) {
        ui.label(tr(lang, "gh.setup"));
        return;
    }
    ui.strong(repo);
    ui.collapsing(tr(lang, "gh.account"), |ui| {
        ui.weak(tr(lang, "gh.hint"));
        let enabled = h.write.is_none() && h.fetch.is_none();
        crate::ui::secret_field(
            ui,
            egui::TextEdit::singleline(&mut *h.token).hint_text("GitHub token"),
            enabled,
        );
        if ui
            .add_enabled(
                enabled && !h.token.is_empty(),
                egui::Button::new(tr(lang, "gh.store")),
            )
            .clicked()
        {
            let slot = a
                .key_id
                .clone()
                .unwrap_or_else(|| format!("github-{:032x}", rand::random::<u128>()));
            h.write = Some((
                Some(slot.clone()),
                desktop::store_secret_async(None, slot, h.token.clone(), ui.ctx().clone()),
            ));
        }
        if let Some(slot) = &a.key_id {
            if ui
                .add_enabled(enabled, egui::Button::new(tr(lang, "gh.forget")))
                .clicked()
            {
                h.write = Some((
                    None,
                    desktop::delete_secrets_async(vec![slot.clone()], ui.ctx().clone()),
                ));
            }
        }
    });
    let mut watch = a.watches.get(&id).is_some_and(|w| w.repo == repo);
    if ui.checkbox(&mut watch, tr(lang, "gh.watch")).changed() {
        if watch {
            a.watches.insert(
                id,
                Watch {
                    repo: repo.into(),
                    ..Default::default()
                },
            );
        } else {
            a.watches.remove(&id);
        }
        ui.ctx().request_repaint();
    }
    if a.watches.get(&id).is_some_and(|w| w.failed) {
        ui.label(tr(lang, "gh.error"));
    }
    ui.horizontal_wrapped(|ui| {
        for (i, (label, path)) in VIEWS.iter().copied().enumerate() {
            if ui
                .add_enabled(
                    h.fetch.is_none() && h.write.is_none(),
                    egui::Button::new(tr(lang, label)).selected(
                        h.result
                            .as_ref()
                            .is_some_and(|(r, t, _)| r == repo && *t == i),
                    ),
                )
                .clicked()
            {
                let (tx, rx) = mpsc::channel();
                h.fetch = Some(rx);
                h.error.clear();
                h.result = None;
                let repo = repo.to_owned();
                let ctx = ui.ctx().clone();
                let token = h.token.clone();
                let slot = a.key_id.clone();
                std::thread::spawn(move || {
                    let res = key(slot, token)
                        .and_then(|k| get(&repo, path, &k))
                        .and_then(|v| parse(&repo, i, &v))
                        .map(|rows| (repo, i, rows));
                    let _ = tx.send(res);
                    ctx.request_repaint();
                });
            }
        }
    });
    if h.fetch.is_some() || h.write.is_some() {
        ui.spinner();
    }
    if !h.error.is_empty() {
        ui.colored_label(ui.visuals().error_fg_color, &h.error);
    }
    if let Some((_, tab, rows)) = h.result.as_ref().filter(|(r, _, _)| r == repo) {
        ui.weak(tr(lang, if *tab == 6 { "gh.download" } else { "gh.limit" }));
        if rows.is_empty() {
            ui.label(tr(lang, "gh.empty"));
        }
        for r in rows {
            ui.separator();
            if r.link.is_empty() {
                ui.label(&r.title);
            } else {
                ui.hyperlink_to(&r.title, &r.link);
            }
            ui.weak(&r.detail);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn release_and_build_events_skip_baseline_and_repeats() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let lib = Library::open(dir.path())?;
        lib.db.execute("INSERT INTO projects(id,name,description,tech,link,repo) VALUES(1,'sample','','','','owner/example')",[])?;
        let mut board = Board::default();
        board.refresh(&lib.db)?;
        let mut a = Account::default();
        a.watches.insert(
            1,
            Watch {
                repo: "owner/example".into(),
                next: unix_now() + 60,
                ..Default::default()
            },
        );
        for n in [1, 1, 2, 2] {
            let (tx, rx) = mpsc::channel();
            tx.send(Update {
                id: 1,
                repo: "owner/example".into(),
                result: Ok((n, (n, 1), true)),
            })?;
            board.github.poll = Some(rx);
            poll(&mut board, &lib, &mut a, false, &egui::Context::default());
        }
        board.refresh(&lib.db)?;
        assert_eq!(board.unread, 2);
        let mut settings = crate::desk::Settings::default();
        settings.github.insert(lib.root.clone(), a);
        let restored: crate::desk::Settings =
            serde_json::from_slice(&serde_json::to_vec(&settings)?)?;
        assert_eq!(restored.github[&lib.root].watches[&1].release, Some(2));
        Ok(())
    }
    #[test]
    fn no_redirects_or_mixed_pull_requests() -> Result<()> {
        for repo in ["..//a", "a/b?x", "../x", "a/b/c"] {
            assert!(!repo_valid(repo));
        }
        let rows = parse(
            "a/b",
            4,
            &json!([{"pull_request":{}},{"title":"issue","html_url":"https://github.com.evil.test"}]),
        )?;
        assert_eq!(rows.len(), 1);
        assert!(rows[0].link.is_empty());
        let files = parse(
            "a/b",
            6,
            &json!({"artifacts":[{"expired":true},{"id":4,"workflow_run":{"id":2}}]}),
        )?;
        assert_eq!(
            files[0].link,
            "https://github.com/a/b/actions/runs/2/artifacts/4"
        );
        Ok(())
    }

    #[test]
    fn pending_write_survives_lock_and_blocks_close_and_switch() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut app = crate::app::App::default();
        app.load(tmp.path())?;
        let root = app.library.as_ref().unwrap().root.clone();
        let (tx, rx) = mpsc::channel();
        app.board.github.write = Some((Some("mock".into()), rx));
        app.board.github.lock();
        assert!(!app.can_close());
        let other = tempfile::tempdir()?;
        assert!(app.apply_library_path(other.path().to_owned()).is_err());
        assert!(app.load(other.path()).is_err());
        tx.send(Ok(())).unwrap();
        let ctx = egui::Context::default();
        ctx.run_ui(Default::default(), |ctx| app.show(ctx))
            .drop_without_applying_deltas();
        assert_eq!(
            app.desk.settings.github[&root].key_id.as_deref(),
            Some("mock")
        );
        assert!(app.can_close());
        let (tx, rx) = mpsc::channel();
        app.board.github.write = Some((None, rx));
        drop(tx);
        assert!(app
            .board
            .github
            .finish_write(app.desk.settings.github.get_mut(&root).unwrap())
            .is_err());
        assert!(app.can_close());
        assert_eq!(
            app.desk.settings.github[&root].key_id.as_deref(),
            Some("mock")
        );
        Ok(())
    }
}
