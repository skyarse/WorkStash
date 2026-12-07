use crate::{
    appearance,
    catalog::{Catalog, Scope, Sort},
    desktop::{self, Picker, SecretResult},
    import::{self, ImportJob},
    library::{self, Library},
    model::{EntryDetail, EntryKind, EntrySummary, N8nProfile},
    panel::{OpenPanel, Panel},
    remote::{Choice, Remote, Resource, Snapshot},
    table::TableState,
    ui,
};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use egui_commonmark::CommonMarkCache;
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const DRAFT_DEBOUNCE: Duration = Duration::from_millis(450);
const SECRET_CLIPBOARD_TTL: Duration = Duration::from_secs(30);

pub fn config_file() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|v| PathBuf::from(v).join(".config")))
        .map(|p| p.join("workstash/library"))
}

pub struct Draft {
    pub id: Option<i64>,
    pub section: i64,
    pub kind: EntryKind,
    pub title: String,
    pub body: String,
    pub restored: bool,
    pub dirty_since: Option<Instant>,
}

pub enum ServerReply {
    List(Vec<Choice>),
    Downloaded(Snapshot),
}

pub struct ServerPanel {
    pub profile_name: String,
    pub base: String,
    pub key: Zeroizing<String>,
    pub save_profile: bool,
    pub kind: Resource,
    pub destination: i64,
    pub filter: String,
    pub choices: Vec<Choice>,
    pub job: Option<mpsc::Receiver<Result<ServerReply>>>,
}

impl Default for ServerPanel {
    fn default() -> Self {
        Self {
            profile_name: String::new(),
            base: String::new(),
            key: Zeroizing::new(String::new()),
            save_profile: true,
            kind: Resource::Workflow,
            destination: 1,
            filter: String::new(),
            choices: Vec::new(),
            job: None,
        }
    }
}

impl ServerPanel {
    pub fn start(&mut self, id: Option<String>, ctx: egui::Context) -> Result<()> {
        let remote = Remote::new(&self.base, self.key.as_str().to_owned())?;
        let kind = self.kind;
        let (tx, rx) = mpsc::channel();
        self.job = Some(rx);
        thread::spawn(move || {
            let result = match id {
                Some(id) => remote.download(kind, &id).map(ServerReply::Downloaded),
                None => remote.list(kind).map(ServerReply::List),
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        Ok(())
    }
}

pub struct PickerJob {
    pub kind: Picker,
    pub rx: mpsc::Receiver<Option<PathBuf>>,
}

pub struct QuickRefresh {
    pub base: String,
    pub kind: Resource,
    pub remote_id: String,
    pub section: i64,
}

pub struct App {
    pub appearance: Option<appearance::Appearance>,
    pub panel: Option<OpenPanel>,
    pub selecting: bool,
    pub marked: BTreeSet<i64>,
    pub moving: Vec<i64>,
    pub deleting: Vec<i64>,
    pub kind_filter: Option<EntryKind>,
    pub catalog_view: Catalog,
    pub search_hits: Option<HashSet<i64>>,
    pub sort: Sort,
    pub focus_search: bool,
    pub table: Option<TableState>,
    pub library: Option<Library>,
    pub entries: Vec<EntrySummary>,
    pub sections: Vec<(i64, String)>,
    pub n8n_profiles: Vec<N8nProfile>,
    pub imported_sources: HashSet<String>,
    pub scope: Scope,
    pub selected: Option<i64>,
    pub selected_detail: Option<EntryDetail>,
    pub linked_workflows: Vec<(i64, i64, String)>,
    pub nav_history: Vec<i64>,
    pub raw_text_view: bool,
    pub markdown_cache: CommonMarkCache,
    pub query: String,
    pub section_name: String,
    pub draft: Option<Draft>,
    pub secret: Zeroizing<String>,
    pub secret_job: Option<mpsc::Receiver<Result<SecretResult>>>,
    pub secret_clipboard: Option<([u8; 32], Instant)>,
    pub server: Option<ServerPanel>,
    pub pending_refresh: Option<QuickRefresh>,
    pub picker_job: Option<PickerJob>,
    pub import_job: Option<ImportJob>,
    pub status: String,
}

impl Default for App {
    fn default() -> Self {
        Self {
            appearance: None,
            panel: None,
            selecting: false,
            marked: BTreeSet::new(),
            moving: Vec::new(),
            deleting: Vec::new(),
            kind_filter: None,
            catalog_view: Catalog::default(),
            search_hits: None,
            sort: Sort::default(),
            focus_search: false,
            table: None,
            library: None,
            entries: Vec::new(),
            sections: Vec::new(),
            n8n_profiles: Vec::new(),
            imported_sources: HashSet::new(),
            scope: Scope::All,
            selected: None,
            selected_detail: None,
            linked_workflows: Vec::new(),
            nav_history: Vec::new(),
            raw_text_view: false,
            markdown_cache: CommonMarkCache::default(),
            query: String::new(),
            section_name: String::new(),
            draft: None,
            secret: Zeroizing::new(String::new()),
            secret_job: None,
            secret_clipboard: None,
            server: None,
            pending_refresh: None,
            picker_job: None,
            import_job: None,
            status: String::new(),
        }
    }
}

impl App {
    pub fn new(ctx: &egui::Context) -> Self {
        let mut app = Self {
            appearance: Some(appearance::Appearance::new(ctx)),
            ..Self::default()
        };
        if let Some(path) = config_file().and_then(|p| fs::read_to_string(p).ok()) {
            let parent = Path::new(path.trim());
            if parent.join("WorkStash.library/catalog.sqlite3").is_file() {
                if let Err(e) = app.load(parent) {
                    app.status = format!("{e:#}");
                }
            }
        }
        app
    }

    pub fn load(&mut self, path: &Path) -> Result<()> {
        let lib = Library::open(path)?;
        let entries = lib.entry_summaries()?;
        let sections = lib.sections()?;
        let n8n_profiles = lib.n8n_profiles()?;
        let imported_sources = lib.imported_sources()?;
        self.library = Some(lib);
        self.entries = entries;
        self.sections = sections;
        self.n8n_profiles = n8n_profiles;
        self.imported_sources = imported_sources;
        self.catalog_view.invalidate();
        self.search_hits = None;
        self.selected = None;
        self.selected_detail = None;
        self.linked_workflows.clear();
        self.nav_history.clear();
        self.scope = Scope::All;
        self.kind_filter = None;
        self.table = None;
        self.panel = None;
        self.selecting = false;
        self.marked.clear();
        self.moving.clear();
        self.deleting.clear();
        self.draft = None;
        self.server = None;
        self.pending_refresh = None;
        self.secret = Zeroizing::new(String::new());
        self.query.clear();
        self.status.clear();
        Ok(())
    }

    pub fn start_picker(&mut self, picker: Picker, ctx: &egui::Context) {
        if self.picker_job.is_some() {
            return;
        }
        if picker == Picker::Library && self.import_job.is_some() {
            self.status = "Дождитесь завершения импорта".into();
            return;
        }
        let rx = desktop::choose_async(picker, ctx.clone());
        self.picker_job = Some(PickerJob { kind: picker, rx });
    }

    fn apply_library_path(&mut self, path: PathBuf) -> Result<()> {
        ensure!(self.import_job.is_none(), "Дождитесь завершения импорта");
        let path = if path.file_name().is_some_and(|s| s == "WorkStash.library")
            && path.join("catalog.sqlite3").is_file()
        {
            path.parent()
                .context("Не найдена родительская папка")?
                .to_owned()
        } else {
            path
        };
        self.load(&path)?;
        if let Some(file) = config_file() {
            fs::create_dir_all(file.parent().unwrap())?;
            let mut tmp = tempfile::NamedTempFile::new_in(file.parent().unwrap())?;
            use std::io::Write;
            tmp.write_all(path.to_str().context("Путь не в UTF-8")?.as_bytes())?;
            tmp.persist(file)?;
        }
        Ok(())
    }

    pub fn reload(&mut self) -> Result<()> {
        let lib = self.library.as_ref().context("Откройте библиотеку")?;
        self.sections = lib.sections()?;
        self.entries = lib.entry_summaries()?;
        self.n8n_profiles = lib.n8n_profiles()?;
        self.imported_sources = lib.imported_sources()?;
        self.catalog_view.invalidate();
        self.search_hits = None;
        if let Some(id) = self.selected {
            self.load_selected_detail(id);
        }
        Ok(())
    }

    pub fn report(&mut self, r: Result<()>) {
        if let Err(e) = r {
            self.status = format!("{e:#}");
        }
    }

    pub fn import(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        ensure!(self.import_job.is_none(), "Импорт уже идёт");
        let lib = self.library.as_ref().context("Откройте библиотеку")?;
        let parent = lib.root.parent().context("Папка библиотеки недоступна")?;
        self.status.clear();
        self.import_job = Some(ImportJob::start(
            parent.to_owned(),
            self.scope.section().unwrap_or(1),
            paths,
            ctx.clone(),
        ));
        Ok(())
    }

    pub fn switch_scope(&mut self, scope: Scope) {
        self.flush_draft_now();
        self.scope = scope;
        self.selected = None;
        self.selected_detail = None;
        self.linked_workflows.clear();
        self.nav_history.clear();
        self.draft = None;
        self.kind_filter = None;
        self.selecting = false;
        self.marked.clear();
        self.secret = Zeroizing::new(String::new());
    }

    pub fn select_entry(&mut self, id: i64, push_history: bool) {
        self.flush_draft_now();
        if push_history {
            if let Some(prev) = self.selected {
                if prev != id {
                    self.nav_history.push(prev);
                }
            }
        } else {
            self.nav_history.clear();
        }
        self.draft = None;
        self.selected = Some(id);
        self.secret = Zeroizing::new(String::new());
        self.load_selected_detail(id);
    }

    pub fn clear_selection(&mut self) {
        self.flush_draft_now();
        self.draft = None;
        self.selected = None;
        self.selected_detail = None;
        self.linked_workflows.clear();
        self.nav_history.clear();
        self.secret = Zeroizing::new(String::new());
    }

    pub fn load_selected_detail(&mut self, id: i64) {
        let Some(lib) = self.library.as_ref() else {
            return;
        };
        match lib.entry_detail(id) {
            Ok(Some(detail)) => {
                self.linked_workflows = if detail.summary.kind == EntryKind::Credential {
                    lib.workflows_for_credential(&detail.summary.title)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                self.selected_detail = Some(detail);
            }
            Ok(None) => {
                self.selected = None;
                self.selected_detail = None;
                self.linked_workflows.clear();
            }
            Err(err) => {
                self.status = format!("{err:#}");
            }
        }
    }

    pub fn entry_index(&self, id: i64) -> Option<usize> {
        self.entries.iter().position(|entry| entry.id == id)
    }

    pub fn toggle_favorite(&mut self, index: usize) {
        let entry = &mut self.entries[index];
        let id = entry.id;
        let next = !entry.favorite;
        let result = self.library.as_ref().unwrap().set_favorite(id, next);
        match result {
            Ok(()) => {
                entry.favorite = next;
                if let Some(detail) = &mut self.selected_detail {
                    if detail.summary.id == id {
                        detail.summary.favorite = next;
                    }
                }
                self.catalog_view.invalidate();
            }
            Err(error) => self.status = format!("{error:#}"),
        }
    }

    pub fn new_draft(&mut self, kind: EntryKind) {
        self.flush_draft_now();
        self.open_draft(Draft {
            id: None,
            section: self.scope.section().unwrap_or(1),
            kind,
            title: String::new(),
            body: String::new(),
            restored: false,
            dirty_since: None,
        });
    }

    pub fn open_draft(&mut self, mut draft: Draft) {
        let slot = library::draft_slot(draft.id, draft.kind);
        match self.library.as_ref().unwrap().draft(&slot) {
            Ok(Some(saved)) => {
                draft.section = saved.section;
                draft.kind = saved.kind;
                draft.title = saved.title;
                draft.body = saved.body;
                draft.restored = true;
            }
            Ok(None) => {}
            Err(err) => {
                self.status = format!("{err:#}");
                return;
            }
        }
        self.draft = Some(draft);
        self.panel = None;
    }

    pub fn flush_draft_now(&mut self) {
        let Some(d) = self.draft.as_mut() else {
            return;
        };
        if d.dirty_since.take().is_none() {
            return;
        }
        let slot = library::draft_slot(d.id, d.kind);
        if let Some(lib) = self.library.as_ref() {
            if let Err(err) = lib.keep_draft(&slot, d.section, d.kind, &d.title, &d.body) {
                self.status = format!("Не удалось сохранить черновик: {err:#}");
            }
        }
    }

    fn poll_draft_autosave(&mut self, ctx: &egui::Context) {
        let Some(dirty_since) = self.draft.as_ref().and_then(|d| d.dirty_since) else {
            return;
        };
        let elapsed = dirty_since.elapsed();
        if elapsed >= DRAFT_DEBOUNCE {
            self.flush_draft_now();
        } else {
            ctx.request_repaint_after(DRAFT_DEBOUNCE - elapsed);
        }
    }

    pub fn trigger(&mut self, r: &egui::Response, kind: Panel) {
        if let Some(panel) = &mut self.panel {
            panel.track(r);
        }
        if r.clicked() {
            let closing = self
                .panel
                .is_some_and(|p| p.kind == kind && p.anchored_at(r));
            self.panel = if closing {
                None
            } else {
                Some(OpenPanel::at(kind, r))
            };
        }
    }

    pub fn refresh_catalog(&mut self) {
        if self.catalog_view.needs_search(&self.query) {
            let trimmed = self.query.trim();
            if trimmed.is_empty() {
                self.search_hits = None;
            } else if let Some(lib) = self.library.as_ref() {
                match lib.search_ids(trimmed) {
                    Ok(hits) => self.search_hits = Some(hits),
                    Err(err) => {
                        self.status = format!("Ошибка поиска: {err:#}");
                        self.search_hits = Some(HashSet::new());
                    }
                }
            }
        }
        if !self.catalog_view.refresh(
            &self.entries,
            self.scope,
            self.sort,
            &mut self.kind_filter,
            &self.query,
            self.search_hits.as_ref(),
        ) {
            return;
        }
        if !self.marked.is_empty() {
            let visible: BTreeSet<_> = self
                .catalog_view
                .rows
                .iter()
                .map(|&index| self.entries[index].id)
                .collect();
            self.marked.retain(|id| visible.contains(id));
        }
        if let Some(id) = self.selected {
            if !self
                .catalog_view
                .rows
                .iter()
                .any(|&index| self.entries[index].id == id)
            {
                self.selected = None;
                self.selected_detail = None;
                self.linked_workflows.clear();
                self.secret = Zeroizing::new(String::new());
            }
        }
    }

    pub fn delete_selected_entries(&mut self, ids: Vec<i64>, ctx: &egui::Context) {
        if ids.is_empty() {
            return;
        }
        let count = ids.len();
        let result = self
            .library
            .as_mut()
            .context("Откройте библиотеку")
            .and_then(|lib| lib.delete_entries(&ids));
        match result {
            Ok(tokens) => {
                if !tokens.is_empty() {
                    self.secret_job = Some(desktop::delete_secrets_async(tokens, ctx.clone()));
                }
                if self.selected.is_some_and(|id| ids.contains(&id)) {
                    self.selected = None;
                    self.selected_detail = None;
                    self.linked_workflows.clear();
                    self.draft = None;
                }
                self.marked.retain(|id| !ids.contains(id));
                self.deleting.clear();
                self.selecting = false;
                self.panel = None;
                self.status = format!("Удалено записей: {count}");
                let r = self.reload();
                self.report(r);
            }
            Err(err) => self.status = format!("{err:#}"),
        }
    }

    pub fn start_quick_n8n_refresh(&mut self, source: &str, section: i64, ctx: &egui::Context) {
        let Some((base, kind, remote_id)) = crate::remote::parse_source_url(source) else {
            self.status = "Не удалось распознать адрес сервера n8n".into();
            return;
        };
        let profile = self
            .n8n_profiles
            .iter()
            .find(|p| p.base_url.eq_ignore_ascii_case(&base))
            .cloned();
        if let Some(profile) = profile {
            if let Some(token) = profile.credential_token {
                self.pending_refresh = Some(QuickRefresh {
                    base,
                    kind,
                    remote_id,
                    section,
                });
                self.secret_job = Some(desktop::read_secret_async(
                    token,
                    Some(profile.id),
                    ctx.clone(),
                ));
                self.status = "Загрузка ключа из системного хранилища…".into();
                return;
            }
        }
        // No saved profile with key: open n8n panel pre-filled with server URL.
        let panel = self.server.get_or_insert_with(Default::default);
        panel.base = base;
        panel.kind = kind;
        panel.destination = section;
        self.status = "Введите API key для обновления снапшота".into();
    }

    fn poll_picker(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.picker_job else {
            return;
        };
        match job.rx.try_recv() {
            Ok(Some(path)) => {
                let kind = job.kind;
                self.picker_job = None;
                let res = match kind {
                    Picker::Library => self.apply_library_path(path),
                    Picker::File | Picker::Folder | Picker::Joplin => self.import(vec![path], ctx),
                };
                self.report(res);
            }
            Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                self.picker_job = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    fn poll_secret(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.secret_job else {
            return;
        };
        let outcome = match rx.try_recv() {
            Ok(res) => {
                self.secret_job = None;
                res
            }
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.secret_job = None;
                Err(anyhow::anyhow!("Операция с системным хранилищем прервана"))
            }
        };
        match outcome {
            Ok(SecretResult::Stored) => {
                self.secret = Zeroizing::new(String::new());
                self.status = "Секрет сохранён в системном хранилище".into();
            }
            Ok(SecretResult::Deleted) => {}
            Ok(SecretResult::Read {
                value,
                for_n8n_profile,
            }) => {
                if for_n8n_profile.is_some() {
                    if let Some(refresh) = self.pending_refresh.take() {
                        let panel = self.server.get_or_insert_with(Default::default);
                        panel.base = refresh.base;
                        panel.key = value;
                        panel.kind = refresh.kind;
                        panel.destination = refresh.section;
                        if let Err(err) = panel.start(Some(refresh.remote_id), ctx.clone()) {
                            self.status = format!("{err:#}");
                        } else {
                            self.status = "Обновление снапшота из n8n…".into();
                        }
                    } else if let Some(panel) = &mut self.server {
                        panel.key = value;
                        self.status = "API key загружен из системного хранилища".into();
                    }
                } else {
                    let (hash, klipper_safe) = desktop::copy_secret(&value, ctx);
                    self.secret_clipboard = Some((hash, Instant::now() + SECRET_CLIPBOARD_TTL));
                    ctx.request_repaint_after(SECRET_CLIPBOARD_TTL);
                    self.status = if klipper_safe {
                        "Секрет скопирован (скрыт от истории Klipper, очистка через 30 с)".into()
                    } else {
                        "Секрет скопирован (автоочистка буфера через 30 с)".into()
                    };
                }
            }
            Err(err) => {
                self.pending_refresh = None;
                self.status = format!("{err:#}");
            }
        }
    }

    fn poll_secret_clipboard(&mut self, ctx: &egui::Context) {
        let Some((hash, deadline)) = self.secret_clipboard else {
            return;
        };
        let now = Instant::now();
        if now >= deadline {
            desktop::clear_secret_clipboard(hash, ctx);
            self.secret_clipboard = None;
        } else {
            ctx.request_repaint_after(deadline - now);
        }
    }

    fn poll_import(&mut self) {
        let Some(job) = &mut self.import_job else {
            return;
        };
        let result = loop {
            match job.updates.try_recv() {
                Ok(import::Update::Progress(done)) => job.done = done,
                Ok(import::Update::Finished(result)) => break result,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    break Err(anyhow::anyhow!("Импорт прерван"));
                }
            }
        };
        self.import_job = None;
        match result {
            Ok(message) => self.status = message,
            Err(error) => self.status = format!("{error:#}"),
        }
        let result = self.reload();
        self.report(result);
    }

    fn poll_server(&mut self, ctx: &egui::Context) {
        let Some(p) = self.server.as_mut() else {
            return;
        };
        let mut received = None;
        if let Some(rx) = &p.job {
            match rx.try_recv() {
                Ok(msg) => {
                    received = Some(msg);
                    p.job = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    p.job = None;
                    self.status = "Загрузка прервана".into();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        match received {
            Some(Ok(ServerReply::List(rows))) => {
                self.status = format!("Найдено: {}", rows.len());
                p.choices = rows;
                if p.save_profile {
                    let base = p.base.trim().trim_end_matches('/').to_owned();
                    let name = p.profile_name.clone();
                    let key = Zeroizing::new(p.key.as_str().to_owned());
                    let token = format!("n8n-profile-{}", simple_hash(&base));
                    if let Some(lib) = self.library.as_ref() {
                        if lib.save_n8n_profile(&name, &base, Some(&token)).is_ok() {
                            self.n8n_profiles = lib.n8n_profiles().unwrap_or_default();
                            if !key.is_empty() {
                                self.secret_job =
                                    Some(desktop::store_secret_async(token, key, ctx.clone()));
                            }
                        }
                    }
                }
            }
            Some(Ok(ServerReply::Downloaded(s))) => {
                let dest = p.destination;
                let r = self
                    .library
                    .as_mut()
                    .unwrap()
                    .snapshot(dest, s.kind.entry_kind(), &s.source, &s.title, &s.value)
                    .and_then(|_| self.reload());
                if r.is_ok() {
                    self.status = format!("Сохранено: {}", s.title);
                }
                self.report(r);
            }
            Some(Err(e)) => self.status = format!("{e:#}"),
            None => {}
        }
        if !self.panel.is_some_and(|p| p.kind == Panel::Server)
            && self.server.as_ref().is_some_and(|s| s.job.is_none())
            && self.pending_refresh.is_none()
        {
            self.server = None;
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        if let Some(appearance) = &mut self.appearance {
            appearance.apply(ctx);
        }
        if self.panel.is_some_and(|p| p.should_close(ctx)) {
            self.panel = None;
        }
        self.poll_picker(ctx);
        self.poll_secret(ctx);
        self.poll_secret_clipboard(ctx);
        self.poll_server(ctx);
        self.poll_import();
        self.poll_draft_autosave(ctx);
        if let Some(table) = &mut self.table {
            table.poll();
            let selected_asset = self
                .selected_detail
                .as_ref()
                .and_then(|d| d.summary.asset.as_deref());
            if selected_asset != Some(table.asset()) {
                self.table = None;
            }
        }

        if self.import_job.is_some() || self.secret_job.is_some() || !self.status.is_empty() {
            egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
                if let Some(job) = &self.import_job {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("Импорт: {} из {}", job.done, job.total));
                        ui.add(
                            egui::ProgressBar::new(job.done as f32 / job.total.max(1) as f32)
                                .desired_width(130.),
                        );
                    });
                }
                if self.secret_job.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Обращение к системному хранилищу секретов…");
                    });
                }
                if !self.status.is_empty() {
                    ui.horizontal(|ui| {
                        if ui
                            .small_button("×")
                            .on_hover_text("Закрыть сообщение")
                            .clicked()
                        {
                            self.status.clear();
                        }
                        ui.add(egui::Label::new(&self.status).truncate())
                            .on_hover_text(&self.status);
                    });
                }
            });
        }

        if self.library.is_none() {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.25).min(178.));
                    ui.label(egui::RichText::new("WorkStash").size(34.).strong());
                    ui.add_space(16.);
                    ui.label("Выберите папку для новой или существующей библиотеки.");
                    ui.add_space(8.);
                    if ui
                        .add(appearance::primary_button(ui, "Выбрать папку…"))
                        .clicked()
                    {
                        self.start_picker(Picker::Library, ctx);
                    }
                    let button = ui.button("Настройки…");
                    self.trigger(&button, Panel::Settings);
                });
            });
            ui::popups::show(self, ctx);
            return;
        }

        let paths: Vec<_> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !paths.is_empty() {
            let r = self.import(paths, ctx);
            self.report(r);
        }

        let wide = ctx.screen_rect().width() >= 920.;
        if self.panel.is_none()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F))
        {
            self.focus_search = true;
            if !wide {
                self.clear_selection();
            }
        }

        let sidebar_fill = ctx.style().visuals.window_fill;
        let panel_fill = ctx.style().visuals.panel_fill;
        egui::SidePanel::left("sections")
            .default_width(210.)
            .width_range(180.0..=270.)
            .frame(
                egui::Frame::new()
                    .fill(sidebar_fill)
                    .inner_margin(egui::Margin::symmetric(13, 16)),
            )
            .show(ctx, |ui| ui::sidebar::show(self, ui, ctx));

        if wide {
            let max_width = (ctx.available_rect().width() * 0.6).max(340.);
            egui::SidePanel::right("details")
                .default_width(430.)
                .width_range(310.0..=max_width)
                .frame(
                    egui::Frame::new()
                        .fill(sidebar_fill)
                        .inner_margin(egui::Margin::symmetric(18, 17)),
                )
                .show(ctx, |ui| ui::details::show(self, ui, ctx));
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(panel_fill)
                    .inner_margin(egui::Margin::symmetric(18, 16)),
            )
            .show(ctx, |ui| {
                if !wide && (self.selected.is_some() || self.draft.is_some()) {
                    if ui.button("← К материалам").clicked() {
                        self.clear_selection();
                    }
                    ui::details::show(self, ui, ctx);
                } else {
                    ui::catalog::show(self, ui);
                }
            });

        ui::popups::show(self, ctx);
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.show(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.flush_draft_now();
    }
}

fn simple_hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod ui_tests {
    use super::*;

    fn catalog_frame(
        app: &mut App,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Pos2)> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1020., 680.),
            )),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            app.show(ctx);
        })
        .shapes
        .into_iter()
        .filter_map(|s| {
            if let egui::Shape::Text(text) = s.shape {
                Some((
                    text.galley.job.text.clone(),
                    text.visual_bounding_rect().center(),
                ))
            } else {
                None
            }
        })
        .collect()
    }

    fn click(app: &mut App, ctx: &egui::Context, pos: egui::Pos2) {
        for pressed in [true, false] {
            catalog_frame(
                app,
                ctx,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        catalog_frame(app, ctx, vec![]);
    }

    #[test]
    fn panels_follow_buttons_and_inline_editor_opens_from_add_menu() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let mut app = App::default();
        app.load(dir.path())?;
        let labels = catalog_frame(&mut app, &ctx, vec![]);
        let point = |name: &str| labels.iter().find(|(s, _)| s == name).unwrap().1;
        let settings = point("Настройки…");
        click(&mut app, &ctx, settings);
        assert_eq!(app.panel.unwrap().kind, Panel::Settings);

        click(&mut app, &ctx, point("+ Добавить"));
        assert_eq!(app.panel.unwrap().kind, Panel::Add);
        let menu = catalog_frame(&mut app, &ctx, vec![]);
        let text = menu
            .iter()
            .find(|(s, _)| s == "Текстовая запись")
            .unwrap()
            .1;
        click(&mut app, &ctx, text);
        // Editor now opens inline in details pane rather than inside a narrow popup.
        assert!(app.panel.is_none());
        assert!(app.draft.is_some());

        click(&mut app, &ctx, settings);
        assert_eq!(app.panel.unwrap().kind, Panel::Settings);
        catalog_frame(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
        );
        assert!(app.panel.is_none());
        Ok(())
    }

    #[test]
    fn table_tab_filters_existing_workflow_and_search() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let section = lib.add_section("n8n")?;
        lib.snapshot(
            section,
            EntryKind::Workflow,
            "wf",
            "Пример workflow",
            &serde_json::json!({"nodes":[]}),
        )?;
        lib.snapshot(
            section,
            EntryKind::Table,
            "tb",
            "Пример таблицы",
            &serde_json::json!({"rows":[]}),
        )?;
        drop(lib);

        let mut app = App::default();
        app.load(dir.path())?;
        app.scope = Scope::Section(section);
        app.query = "пример".into();
        let ctx = egui::Context::default();
        let labels = catalog_frame(&mut app, &ctx, vec![]);
        assert!(labels.iter().any(|(s, _)| s == "Пример workflow"));
        let pos = labels.iter().find(|(s, _)| s == "Таблицы").unwrap().1;
        click(&mut app, &ctx, pos);
        let labels = catalog_frame(&mut app, &ctx, vec![]);
        assert_eq!(app.kind_filter, Some(EntryKind::Table));
        assert!(labels.iter().any(|(s, _)| s == "Пример таблицы"));
        assert!(!labels.iter().any(|(s, _)| s == "Пример workflow"));
        Ok(())
    }

    #[test]
    fn material_can_be_favorited_and_unfavorited_from_details() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut library = Library::open(dir.path())?;
        let id = library.save_text(None, 1, EntryKind::Note, "Рабочая запись", "Текст")?;
        drop(library);
        let mut app = App::default();
        app.load(dir.path())?;
        let ctx = egui::Context::default();
        appearance::configure(&ctx);
        let point = |app: &mut App, label| {
            catalog_frame(app, &ctx, vec![])
                .into_iter()
                .find(|(text, _)| text == label)
                .unwrap()
                .1
        };

        let row = point(&mut app, "Рабочая запись");
        click(&mut app, &ctx, row);
        assert_eq!(app.selected, Some(id));
        let favorite = point(&mut app, "В избранное");
        click(&mut app, &ctx, favorite);
        assert!(app.entries[0].favorite);

        let favorites = point(&mut app, "Избранное");
        click(&mut app, &ctx, favorites);
        assert_eq!(app.scope, Scope::Favorites);
        let row = point(&mut app, "Рабочая запись");
        click(&mut app, &ctx, row);
        let remove = point(&mut app, "Убрать из избранного");
        click(&mut app, &ctx, remove);
        assert!(app.catalog_view.rows.is_empty());
        assert!(app.selected.is_none());
        assert!(!app.entries[0].favorite);
        Ok(())
    }
}
