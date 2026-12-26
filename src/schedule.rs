use crate::{
    app::{config_file, App},
    desktop,
    i18n::{msg, tr},
    library::{unix_now, Library, SnapshotChange, MAX_WORKFLOW_REVISIONS},
    model::EntryKind,
    remote::{self, Remote, Resource},
    vault::Vault,
};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Plan {
    servers: BTreeMap<String, String>,
    keep: usize,
    minutes: i64,
    tray: bool,
}
impl Default for Plan {
    fn default() -> Self {
        Self {
            servers: Default::default(),
            keep: MAX_WORKFLOW_REVISIONS,
            minutes: 30,
            tray: false,
        }
    }
}
#[derive(Default)]
pub struct Worker {
    rx: Option<mpsc::Receiver<Result<Outcome>>>,
    last: Option<Instant>,
    stop: Arc<AtomicBool>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
#[derive(Default)]
struct Outcome {
    changed: bool,
    failed: bool,
}
impl Worker {
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
    }
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }
    fn start(&mut self, root: PathBuf, plan: &Plan, notify: bool, ctx: Option<egui::Context>) {
        let now = Instant::now();
        if self.busy()
            || self
                .last
                .is_some_and(|t| now.duration_since(t) < Duration::from_secs(59))
        {
            return;
        }
        self.last = Some(now);
        self.stop = Arc::default();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let plan = plan.clone();
        let stop = self.stop.clone();
        std::thread::spawn(move || {
            let r = run(root, &plan, &stop, ctx.is_none(), notify);
            let _ = tx.send(r);
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }
}
fn due(lib: &Library, base: &str, minutes: i64, now: i64) -> Result<bool> {
    Ok(lib.db.execute("INSERT INTO sync_times VALUES(?1,?2) ON CONFLICT(base) DO UPDATE SET checked=?2 WHERE checked<=?3 OR checked>?2",rusqlite::params![base,now,now-minutes.clamp(5,1440)*60])?>0)
}
fn run(root: PathBuf, plan: &Plan, stop: &AtomicBool, tray: bool, notify: bool) -> Result<Outcome> {
    ensure!(root.join("catalog.sqlite3").is_file(), msg("error.folder"));
    let mut lib = Library::open(root.parent().context(msg("error.folder"))?)?;
    let mut out = Outcome::default();
    if tray && Vault::load(&lib)?.locked() {
        return Ok(out);
    }
    lib.workflow_limit = plan.keep;
    let profiles = lib.n8n_profiles()?;
    for (base, slot) in &plan.servers {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if !profiles
            .iter()
            .any(|p| &p.base_url == base && p.credential_token.as_ref() == Some(slot))
            || !due(&lib, base, plan.minutes, unix_now())?
        {
            continue;
        }
        let targets = targets(&lib, base)?;
        if targets.is_empty() {
            continue;
        }
        let remote = match desktop::read_secret_blocking(slot).and_then(|k| Remote::new(base, &k)) {
            Ok(r) => r,
            Err(_) => {
                out.failed = true;
                continue;
            }
        };
        for (entry, source, id) in targets {
            if stop.load(Ordering::Acquire) {
                break;
            }
            let result = remote.download(Resource::Workflow, &id).and_then(|s| {
                if stop.load(Ordering::Acquire) {
                    return Ok(false);
                }
                ensure!(s.source == source, msg("error.n8n_response"));
                let section = lib.db.query_row(
                    "SELECT section FROM entries WHERE id=? AND source=? AND trashed_at IS NULL",
                    rusqlite::params![entry, source],
                    |r| r.get(0),
                )?;
                let (_, change) =
                    lib.snapshot(section, EntryKind::Workflow, &source, &s.title, &s.value)?;
                Ok(!matches!(change, SnapshotChange::Same))
            });
            match result {
                Ok(changed) => out.changed |= changed,
                Err(_) => out.failed = true,
            }
        }
    }
    for (yes, k) in [(out.changed, "flow.synced"), (out.failed, "sync.error")] {
        if yes {
            crate::projects::record(&lib.db, k, None)?;
            if notify {
                desktop::notify(msg(k));
            }
        }
    }
    Ok(out)
}
fn targets(lib: &Library, base: &str) -> Result<Vec<(i64, String, String)>> {
    let mut result = Vec::new();
    for e in lib
        .entry_summaries()?
        .into_iter()
        .filter(|e| e.kind == EntryKind::Workflow)
    {
        let Some(source) = e.source else { continue };
        if let Some((b, Resource::Workflow, id)) = remote::parse_source_url(&source) {
            if b == base {
                result.push((e.id, source, id));
            }
        }
    }
    Ok(result)
}
pub fn finish(app: &mut App) {
    if let Some(rx) = &app.schedule.rx {
        let r = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Err(anyhow::anyhow!(msg("sync.error"))),
            Ok(result) => result,
        };
        app.schedule.rx = None;
        match r {
            Ok(out) => {
                if out.changed {
                    let r = app.reload();
                    app.report(r);
                }
                if out.failed {
                    app.board.dirty = true;
                    app.status = msg("sync.error").into();
                }
            }
            Err(e) => app.status = e.to_string(),
        }
    }
}
pub fn poll(app: &mut App, ctx: &egui::Context) {
    finish(app);
    let busy = app.server_busy() || app.import_job.is_some() || app.export_job.is_some();
    let Some(lib) = &mut app.library else { return };
    let Some(plan) = app.desk.settings.schedules.get(&lib.root) else {
        return;
    };
    lib.workflow_limit = plan.keep;
    if plan.servers.is_empty() || app.desk.settings.disabled.contains("kind.workflow") {
        return;
    }
    ctx.request_repaint_after(Duration::from_secs(60));
    if !busy {
        app.schedule.start(
            lib.root.clone(),
            plan,
            app.desk.settings.notifications,
            Some(ctx.clone()),
        );
    }
}
pub fn settings(app: &mut App, ui: &mut egui::Ui) {
    if !app.desk.enabled("kind.workflow") {
        return;
    }
    let Some(lib) = app.library.as_ref() else {
        return;
    };
    let lang = app.lang();
    ui.collapsing(tr(lang, "sync.title"), |ui| {
        let p = app
            .desk
            .settings
            .schedules
            .entry(lib.root.clone())
            .or_default();
        ui.weak(tr(lang, "sync.hint"));
        if app.n8n_profiles.is_empty() {
            ui.label(tr(lang, "sync.none"));
        }
        for profile in &app.n8n_profiles {
            let Some(token) = &profile.credential_token else {
                continue;
            };
            let mut active = p.servers.get(&profile.base_url) == Some(token);
            if ui
                .checkbox(
                    &mut active,
                    format!("{} · {}", profile.name, profile.base_url),
                )
                .changed()
            {
                if active {
                    p.servers.insert(profile.base_url.clone(), token.clone());
                } else {
                    p.servers.remove(&profile.base_url);
                    app.schedule.cancel();
                }
                app.schedule.last = None;
            }
        }
        ui.add(egui::Slider::new(&mut p.minutes, 5..=1440).text(tr(lang, "sync.minutes")));
        ui.add(egui::Slider::new(&mut p.keep, 1..=100).text(tr(lang, "sync.keep")));
        ui.checkbox(&mut p.tray, tr(lang, "sync.tray"));
    });
}
pub struct Tray {
    root: PathBuf,
    plan: Plan,
    notify: bool,
    worker: Worker,
}
impl Tray {
    pub fn load() -> Option<Self> {
        let mut d = crate::desk::Desk::default();
        d.start();
        if !d.enabled("kind.workflow") {
            return None;
        }
        let path = std::fs::read_to_string(config_file()?).ok()?;
        let root = PathBuf::from(path.trim())
            .canonicalize()
            .ok()?
            .join("WorkStash.library");
        let plan = d
            .settings
            .schedules
            .remove(&root)
            .filter(|p| p.tray && !p.servers.is_empty())?;
        Some(Self {
            root,
            plan,
            notify: d.settings.notifications,
            worker: Worker::default(),
        })
    }
    pub fn tick(&mut self) {
        if let Some(rx) = &self.worker.rx {
            if matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                return;
            }
            self.worker.rx = None;
        }
        self.worker
            .start(self.root.clone(), &self.plan, self.notify, None);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_due_and_matching_workflows() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut l = Library::open(d.path())?;
        let base = "https://example.test";
        assert!(due(&l, base, 30, 100)?);
        assert!(!due(&l, base, 30, 1899)?);
        assert!(due(&l, base, 30, 1900)?);
        for (server, kind, path) in [
            (base, EntryKind::Workflow, "workflows"),
            (
                "https://example.test.evil",
                EntryKind::Workflow,
                "workflows",
            ),
            (base, EntryKind::Table, "data-tables"),
        ] {
            l.snapshot(
                1,
                kind,
                &format!("{server}/api/v1/{path}/42"),
                "test",
                &serde_json::json!({"nodes":[]}),
            )?;
        }
        assert_eq!(targets(&l, base)?.len(), 1);
        Ok(())
    }
}
