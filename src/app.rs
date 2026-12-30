use crate::i18n::{msg, msg_fmt};
use crate::{
    appearance,
    catalog::{Catalog, Scope, Sort},
    desktop::{self, Picker},
    i18n::{self, Lang, LangPreference},
    import::{self, ImportJob},
    joplin,
    library::{self, Library},
    model::{Draft, EntryDetail, EntryKind, EntrySummary, N8nProfile},
    panel::{OpenPanel, Panel},
    remote::{self, Choice, Remote, Resource, Snapshot},
    table::TableState,
    ui,
};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use egui_commonmark::CommonMarkCache;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    io::Write,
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
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|v| PathBuf::from(v).join(".config")))
        .map(|p| p.join("workstash/library"))
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context(msg("error.config"))?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.persist(path)?;
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub struct NavEntry {
    pub id: i64,
    pub scope: Scope,
    pub kind_filter: Option<EntryKind>,
}

pub enum SecretTask {
    SaveCredential(mpsc::Receiver<Result<()>>),
    CopyCredential(String, mpsc::Receiver<Result<Zeroizing<String>>>),
    SaveN8nProfile(mpsc::Receiver<Result<()>>),
    LoadN8nProfile {
        profile_id: i64,
        rx: mpsc::Receiver<Result<Zeroizing<String>>>,
    },
    QuickRefresh {
        refresh: QuickRefresh,
        rx: mpsc::Receiver<Result<Zeroizing<String>>>,
    },
    BulkRefresh {
        base: String,
        targets: Vec<BulkTarget>,
        rx: mpsc::Receiver<Result<Zeroizing<String>>>,
    },
    Delete(Vec<String>, mpsc::Receiver<Result<()>>),
}

pub struct BulkTarget {
    pub token: String,
    pub section: i64,
    pub kind: Resource,
    pub remote_id: String,
    pub title: String,
}

pub enum BulkUpdate {
    Item {
        token: String,
        section: i64,
        title: String,
        result: Result<Snapshot>,
    },
    Finished,
}

pub struct BulkRefreshJob {
    pub updates: mpsc::Receiver<BulkUpdate>,
    pub done: usize,
    pub total: usize,
    pub updated: usize,
    pub failed: usize,
    pub errors: Vec<String>,
}

pub enum ServerReply {
    List(Vec<Choice>),
    Downloaded(Snapshot),
}

pub struct ServerPanel {
    pub expected: Option<String>,
    pub active_profile_id: Option<i64>,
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
            expected: None,
            active_profile_id: None,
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
        ensure!(self.job.is_none(), msg("error.busy"));
        let remote = Remote::new(&self.base, &self.key)?;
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
    pub token: String,
    pub base: String,
    pub kind: Resource,
    pub remote_id: String,
    pub section: i64,
}

pub struct PromptFillState {
    pub title: String,
    pub template: String,
    pub vars: Vec<String>,
    pub values: HashMap<String, String>,
}

pub struct App {
    pub runner: Option<crate::runner::Runner>,
    pub runner_token: Option<String>,
    pub schedule: crate::schedule::Worker,
    pub launcher: Option<std::rc::Rc<std::cell::RefCell<crate::launcher::Launcher>>>,
    pub launch_action: Option<crate::launcher::Action>,
    pub appearance: Option<appearance::Appearance>,
    pub lang_pref: LangPreference,
    pub panel: Option<OpenPanel>,
    pub selecting: bool,
    pub marked: BTreeSet<i64>,
    pub moving: Vec<i64>,
    pub deleting: Vec<i64>,
    pub kind_filter: Option<EntryKind>,
    pub tag_filter: Option<String>,
    pub catalog_view: Catalog,
    pub search_hits: Option<HashSet<i64>>,
    pub sort: Sort,
    pub focus_search: bool,
    pub table: Option<TableState>,
    pub library: Option<Library>,
    pub entries: Vec<EntrySummary>,
    pub trash: Vec<(i64, String)>,
    pub access: ui::access::AccessState,
    pub workspace: crate::workspace::Workspace,
    sidebar_width: f32,
    pub desk: crate::desk::Desk,
    pub board: crate::projects::Board,
    pub manager: crate::collections::Manager,
    pub vault: crate::vault::Vault,
    pub sections: Vec<(i64, String)>,
    pub tags: Vec<(String, usize)>,
    pub n8n_profiles: Vec<N8nProfile>,
    pub imported_sources: HashSet<String>,
    pub scope: Scope,
    pub selected: Option<i64>,
    pub selected_detail: Option<EntryDetail>,
    pub rendered_markdown: String,
    pub preview_truncated: bool,
    pub linked_workflows: Vec<(i64, i64, String)>,
    pub nav_history: Vec<NavEntry>,
    pub raw_text_view: bool,
    pub capture: crate::kde::Capture,
    pub flow: Option<crate::flow::Flow>,
    pub skill: Option<crate::skills::Skill>,
    pub equipment: crate::equipment::Status,
    pub changes: Option<crate::notebook::Comparison>,
    pub markdown_cache: CommonMarkCache,
    pub query: String,
    pub section_name: String,
    pub new_tag_input: String,
    pub palette: Option<ui::palette::PaletteState>,
    pub editor: ui::rich::Editor,
    pub images: ui::rich::Images,
    pub draft: Option<Draft>,
    pub secret: Zeroizing<String>,
    pending_cleanup: bool,
    pub secret_jobs: Vec<SecretTask>,
    pub secret_clipboard: Option<([u8; 32], bool, Instant)>,
    pub server: Option<ServerPanel>,
    pub prompt_fill: Option<PromptFillState>,
    pub picker_job: Option<PickerJob>,
    pub import_job: Option<ImportJob>,
    pub preview: Option<import::Decision>,
    pub export_job: Option<mpsc::Receiver<Result<String>>>,
    pub bulk_refresh_job: Option<BulkRefreshJob>,
    pub status: String,
}

impl Default for App {
    fn default() -> Self {
        Self {
            launcher: None,
            launch_action: None,
            appearance: None,
            lang_pref: LangPreference::Ru,
            panel: None,
            selecting: false,
            marked: BTreeSet::new(),
            moving: Vec::new(),
            deleting: Vec::new(),
            kind_filter: None,
            tag_filter: None,
            catalog_view: Catalog::default(),
            search_hits: None,
            sort: Sort::default(),
            focus_search: false,
            table: None,
            library: None,
            entries: Vec::new(),
            trash: Vec::new(),
            access: Default::default(),
            workspace: Default::default(),
            sidebar_width: 252.,
            desk: Default::default(),
            board: Default::default(),
            runner: None,
            runner_token: None,
            schedule: Default::default(),
            manager: Default::default(),
            vault: Default::default(),
            sections: Vec::new(),
            tags: Vec::new(),
            n8n_profiles: Vec::new(),
            imported_sources: HashSet::new(),
            scope: Scope::All,
            selected: None,
            selected_detail: None,
            rendered_markdown: String::new(),
            preview_truncated: false,
            linked_workflows: Vec::new(),
            nav_history: Vec::new(),
            raw_text_view: false,
            capture: Default::default(),
            flow: None,
            skill: None,
            equipment: Default::default(),
            changes: None,
            markdown_cache: CommonMarkCache::default(),
            query: String::new(),
            section_name: String::new(),
            new_tag_input: String::new(),
            palette: None,
            editor: Default::default(),
            images: Default::default(),
            draft: None,
            secret: Zeroizing::new(String::new()),
            pending_cleanup: false,
            secret_jobs: Vec::new(),
            secret_clipboard: None,
            server: None,
            prompt_fill: None,
            picker_job: None,
            import_job: None,
            preview: None,
            export_job: None,
            bulk_refresh_job: None,
            status: String::new(),
        }
    }
}

impl App {
    pub fn lang(&self) -> Lang {
        self.lang_pref.resolve()
    }

    pub fn new(ctx: &egui::Context) -> Self {
        let mut app = Self {
            appearance: Some(appearance::Appearance::new(ctx)),
            lang_pref: LangPreference::load_default(),
            ..Self::default()
        };
        let result = app.desk.start().context(msg("error.config"));
        app.report(result);
        i18n::set_message_language(app.lang());
        if let Some(width) = config_file()
            .and_then(|p| fs::read_to_string(p.with_file_name("sidebar-width")).ok())
            .and_then(|s| s.trim().parse::<f32>().ok())
            .filter(|w| (200.0..=460.0).contains(w))
        {
            app.sidebar_width = width;
        }
        if let Some(path) = config_file().and_then(|p| fs::read_to_string(p).ok()) {
            let parent = Path::new(path.trim());
            if parent.join("WorkStash.library/catalog.sqlite3").is_file() {
                if let Err(e) = app.load(parent) {
                    app.status = format!("{e:#}");
                }
            }
        }
        if app.library.is_none() && config_file().is_some_and(|p| !p.exists()) {
            let result = crate::collections::default_dir().and_then(|p| app.apply_library_path(p));
            app.report(result);
        }
        app
    }

    pub fn load(&mut self, path: &Path) -> Result<()> {
        ensure!(!self.board.github.writing(), msg("desktop.busy"));
        ensure!(!self.capture.pending(), msg("kde.pending"));
        ensure!(self.skill.is_none(), msg("skill.unfinished"));
        self.try_flush_draft()?;
        let lib = Library::open(path)?;
        let entries = lib.entry_summaries()?;
        let trash = lib.trash()?;
        let sections = lib.sections()?;
        let mut workspace = crate::workspace::Workspace::default();
        workspace.refresh(&lib.db)?;
        let tags = lib.all_tags()?;
        let n8n_profiles = lib.n8n_profiles()?;
        let imported_sources = lib.imported_sources()?;
        if let Some(old_lib) = self.library.as_ref() {
            joplin::cleanup_html_previews(&old_lib.root);
        }
        self.save_settings()?;
        self.desk.layout = self
            .desk
            .settings
            .layouts
            .remove(&lib.root)
            .unwrap_or_default();
        self.sort = if self.desk.layout.manual {
            Sort::Manual
        } else {
            Sort::default()
        };
        self.desk.home = self.desk.live;
        self.desk
            .settings
            .names
            .entry(lib.root.clone())
            .or_insert_with(|| {
                lib.root
                    .parent()
                    .and_then(|p| p.file_name())
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into()
            });
        workspace.tabs = self
            .desk
            .layout
            .tabs
            .iter()
            .copied()
            .filter(|id| entries.iter().any(|e| e.id == *id))
            .collect();
        workspace.collapsed = self.desk.layout.collapsed.clone();
        self.pending_cleanup = !lib.pending_deletions()?.is_empty();
        self.runner = None;
        self.board = Default::default();
        self.schedule = Default::default();
        self.flow = None;
        self.skill = None;
        self.changes = None;
        self.vault = crate::vault::Vault::load(&lib)?;
        self.manager = Default::default();
        self.library = Some(lib);
        self.entries = entries;
        self.trash = trash;
        self.workspace = workspace;
        self.images = Default::default();
        self.editor.start(false);
        self.sections = sections;
        self.tags = tags;
        self.n8n_profiles = n8n_profiles;
        self.imported_sources = imported_sources;
        self.catalog_view.invalidate();
        self.search_hits = None;
        self.selected = None;
        self.selected_detail = None;
        self.rendered_markdown.clear();
        self.preview_truncated = false;
        self.linked_workflows.clear();
        self.nav_history.clear();
        self.scope = Scope::All;
        self.kind_filter = None;
        self.tag_filter = None;
        self.new_tag_input.clear();
        self.palette = None;
        self.table = None;
        self.panel = None;
        self.selecting = false;
        self.marked.clear();
        self.moving.clear();
        self.deleting.clear();
        self.draft = None;
        self.server = None;
        self.prompt_fill = None;
        self.export_job = None;
        self.bulk_refresh_job = None;
        self.secret_jobs.clear();
        self.access = Default::default();
        self.secret = Zeroizing::new(String::new());
        self.query.clear();
        self.status.clear();
        self.refresh_desk();
        self.board.dirty = true;
        Ok(())
    }

    pub fn start_picker(&mut self, picker: Picker, ctx: &egui::Context) {
        if self.picker_job.is_some() {
            return;
        }
        if picker == Picker::Library && self.import_job.is_some() {
            self.status = msg("error.wait_import").into();
            return;
        }
        let rx = desktop::choose_async(picker.clone(), ctx.clone());
        self.picker_job = Some(PickerJob { kind: picker, rx });
    }

    pub fn apply_library_path(&mut self, path: PathBuf) -> Result<()> {
        ensure!(
            self.import_job.is_none()
                && self.export_job.is_none()
                && self.secret_jobs.is_empty()
                && !self.board.github.writing()
                && !self.server_busy(),
            msg("error.wait_import")
        );
        let path = if path.file_name().is_some_and(|s| s == "WorkStash.library")
            && path.join("catalog.sqlite3").is_file()
        {
            path.parent().context(msg("error.parent"))?.to_owned()
        } else {
            path
        };
        self.load(&path)?;
        if let Some(file) = config_file() {
            write_atomic(
                &file,
                path.to_str()
                    .context(msg("error.path_encoding"))?
                    .as_bytes(),
            )?;
        }
        Ok(())
    }

    pub fn reload(&mut self) -> Result<()> {
        let lib = self.library.as_ref().context(msg("error.open_library"))?;
        self.sections = lib.sections()?;
        self.workspace.refresh(&lib.db)?;
        let entries = lib.entry_summaries()?;
        let trash = lib.trash()?;
        if let Some(palette) = &mut self.palette {
            palette.restore_id = palette
                .results
                .get(palette.selected)
                .and_then(|&index| self.entries.get(index))
                .map(|entry| entry.id);
            palette.last_query = None;
            palette.results.clear();
        }
        self.workspace
            .tabs
            .retain(|id| entries.iter().any(|e| e.id == *id));
        self.desk.featured = None;
        self.entries = entries;
        self.trash = trash;
        self.catalog_view.invalidate();
        self.tags = lib.all_tags()?;
        self.n8n_profiles = lib.n8n_profiles()?;
        self.imported_sources = lib.imported_sources()?;
        self.refresh_desk();
        self.board.dirty = true;
        if let Some(active_tag) = &self.tag_filter {
            if !self
                .tags
                .iter()
                .any(|(t, _)| t.eq_ignore_ascii_case(active_tag))
            {
                self.tag_filter = None;
            }
        }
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
        self.import_paths(paths, false, ctx)
    }
    fn import_paths(
        &mut self,
        paths: Vec<PathBuf>,
        notebook: bool,
        ctx: &egui::Context,
    ) -> Result<()> {
        self.try_flush_draft()?;
        if paths.is_empty() {
            return Ok(());
        }
        ensure!(self.import_job.is_none(), msg("error.import_busy"));
        let lib = self.library.as_ref().context(msg("error.open_library"))?;
        self.status.clear();
        self.import_job = Some(ImportJob::launch(
            lib.source.clone(),
            self.scope.section().unwrap_or(1),
            paths,
            notebook,
            ctx.clone(),
        ));
        Ok(())
    }

    pub fn switch_scope(&mut self, scope: Scope) {
        if !self.flush_draft_now() {
            return;
        }
        self.desk.home = false;
        self.scope = scope;
        self.palette = None;
        self.selected = None;
        self.selected_detail = None;
        self.rendered_markdown.clear();
        self.preview_truncated = false;
        self.linked_workflows.clear();
        self.nav_history.clear();
        self.draft = None;
        self.kind_filter = None;
        self.tag_filter = None;
        self.selecting = false;
        self.marked.clear();
        self.access = Default::default();
        self.secret = Zeroizing::new(String::new());
    }

    pub fn select_entry(&mut self, id: i64, push_history: bool) {
        if !self.flush_draft_now() {
            return;
        }
        if push_history {
            if let Some(prev) = self.selected {
                if prev != id {
                    self.nav_history.push(NavEntry {
                        id: prev,
                        scope: self.scope,
                        kind_filter: self.kind_filter,
                    });
                }
            }
        } else {
            self.nav_history.clear();
        }
        self.draft = None;
        self.desk.home = false;
        self.desk.hide_right = false;
        self.selected = Some(id);
        self.access = Default::default();
        self.secret = Zeroizing::new(String::new());
        self.load_selected_detail(id);
        if self.selected == Some(id) {
            self.record_use(id);
        }
    }

    pub fn navigate_to(&mut self, id: i64, scope: Scope, kind_filter: Option<EntryKind>) {
        if !self.flush_draft_now() {
            return;
        }
        if let Some(prev) = self.selected {
            if prev != id {
                self.nav_history.push(NavEntry {
                    id: prev,
                    scope: self.scope,
                    kind_filter: self.kind_filter,
                });
            }
        }
        self.scope = scope;
        self.kind_filter = kind_filter;
        self.tag_filter = None;
        self.query.clear();
        self.selecting = false;
        self.marked.clear();
        self.draft = None;
        self.desk.home = false;
        self.desk.hide_right = false;
        self.selected = Some(id);
        self.access = Default::default();
        self.secret = Zeroizing::new(String::new());
        self.load_selected_detail(id);
        if self.selected == Some(id) {
            self.record_use(id);
        }
    }

    pub fn navigate_back(&mut self) {
        if !self.flush_draft_now() {
            return;
        }
        while let Some(prev) = self.nav_history.pop() {
            if self.entries.iter().any(|e| e.id == prev.id) {
                self.scope = prev.scope;
                self.kind_filter = prev.kind_filter;
                self.query.clear();
                self.selecting = false;
                self.marked.clear();
                self.draft = None;
                self.selected = Some(prev.id);
                self.access = Default::default();
                self.secret = Zeroizing::new(String::new());
                self.load_selected_detail(prev.id);
                if self.selected == Some(prev.id) {
                    self.record_use(prev.id);
                }
                return;
            }
        }
        self.clear_selection();
    }

    pub fn clear_selection(&mut self) {
        if !self.flush_draft_now() {
            return;
        }
        self.draft = None;
        self.selected = None;
        self.selected_detail = None;
        self.rendered_markdown.clear();
        self.preview_truncated = false;
        self.linked_workflows.clear();
        self.nav_history.clear();
        self.access = Default::default();
        self.secret = Zeroizing::new(String::new());
    }

    pub fn load_selected_detail(&mut self, id: i64) {
        self.equipment = Default::default();
        let Some(lib) = self.library.as_ref() else {
            return;
        };
        match lib.entry_detail(id) {
            Ok(Some(detail)) => {
                self.linked_workflows = if self
                    .unique_credential(&detail.summary.title)
                    .is_some_and(|e| e.id == id)
                {
                    lib.workflows_for_credential(&detail.summary.title)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                self.rendered_markdown = if detail.summary.kind == EntryKind::Joplin {
                    joplin::rewrite_links_for_markdown(&detail.body)
                } else {
                    String::new()
                };
                self.preview_truncated = lib.is_preview_truncated(&detail.summary);
                self.selected_detail = Some(detail);
            }
            result => {
                if let Err(err) = result {
                    self.status = format!("{err:#}");
                }
                self.table = None;
                self.access = Default::default();
                self.secret = Zeroizing::default();
                self.selected = None;
                self.selected_detail = None;
                self.rendered_markdown.clear();
                self.preview_truncated = false;
                self.linked_workflows.clear();
            }
        }
    }

    pub fn copy_entry_text(&mut self, id: i64, ctx: &egui::Context) {
        let Some(lib) = self.library.as_ref() else {
            return;
        };
        match lib.full_entry_text(id) {
            Ok(Some(text)) => {
                ctx.copy_text(text);
                self.status = i18n::tr(self.lang(), "status.text_copied").into();
                self.record_use(id);
            }
            Ok(None) => {}
            Err(err) => self.status = format!("{err:#}"),
        }
    }

    fn record_use(&mut self, id: i64) {
        if let (Some(lib), Some(index)) = (&self.library, self.entry_index(id)) {
            match lib.record_use(id) {
                Ok(order) => {
                    *self.desk.layout.use_count.entry(id).or_default() += 1;
                    self.entries[index].last_used = order;
                    self.desk.featured = None;
                    self.catalog_view.invalidate();
                }
                Err(err) => self.status = format!("{err:#}"),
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
                self.desk.featured = None;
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
        if !self.flush_draft_now() {
            return;
        }
        self.open_draft(Draft {
            origin: None,
            lock: None,
            conflict: false,
            fields: Default::default(),
            id: None,
            section: self.scope.section().unwrap_or(1),
            kind,
            title: String::new(),
            body: String::new(),
            tags: String::new(),
            restored: false,
            dirty_since: None,
        });
    }

    pub fn open_draft(&mut self, mut draft: Draft) {
        let slot = library::draft_slot(draft.id, draft.kind);
        if self
            .draft
            .as_ref()
            .is_some_and(|d| library::draft_slot(d.id, d.kind) == slot)
        {
            self.desk.home = false;
            self.desk.hide_right = false;
            self.panel = None;
            return;
        }
        let lib = self.library.as_ref().unwrap();
        match lib.lock_draft(&slot).and_then(|lock| {
            draft.lock = Some(lock);
            lib.draft(&slot)
        }) {
            Ok(Some(saved)) => {
                draft.conflict = draft.origin != saved.origin;
                draft.origin = saved.origin;
                draft.section = saved.section;
                draft.kind = saved.kind;
                draft.title = saved.title;
                draft.body = saved.body;
                draft.tags = saved.tags;
                draft.fields = saved.fields;
                draft.restored = true;
            }
            Ok(None) => {}
            Err(err) => {
                self.status = format!("{err:#}");
                return;
            }
        }
        self.access = Default::default();
        self.secret = Zeroizing::default();
        let html = self.selected_detail.as_ref().is_some_and(|e| {
            Some(e.summary.id) == draft.id && e.joplin.as_ref().is_some_and(|j| j.is_html)
        });
        self.editor.start(html);
        self.desk.home = false;
        self.desk.hide_right = false;
        self.draft = Some(draft);
        self.panel = None;
    }

    fn try_flush_draft(&mut self) -> Result<()> {
        let Some(d) = self.draft.as_mut().filter(|d| d.dirty_since.is_some()) else {
            return Ok(());
        };
        let lib = self.library.as_ref().context(msg("error.open_library"))?;
        lib.keep_draft(d).context(msg("error.draft_save"))?;
        d.dirty_since = None;
        Ok(())
    }

    pub fn flush_draft_now(&mut self) -> bool {
        let result = self.try_flush_draft();
        let saved = result.is_ok();
        self.report(result);
        saved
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
                match crate::smart::search(lib, &self.entries, &self.sections, trimmed) {
                    Ok(hits) => self.search_hits = Some(hits),
                    Err(err) => {
                        self.status = msg_fmt("error.search", &[("error", &format!("{err:#}"))]);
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
            self.tag_filter.as_deref(),
            &self.query,
            self.search_hits.as_ref(),
        ) {
            return;
        }
        if self.sort == Sort::Manual && self.scope != Scope::Recent {
            let rank: std::collections::HashMap<_, _> = self
                .desk
                .layout
                .rows
                .iter()
                .enumerate()
                .map(|(i, id)| (*id, i))
                .collect();
            self.catalog_view.rows.sort_by_key(|i| {
                rank.get(&self.entries[*i].id)
                    .copied()
                    .unwrap_or(usize::MAX)
            });
        } else if self.scope != Scope::Recent && !self.workspace.pinned.is_empty() {
            self.catalog_view
                .rows
                .sort_by_key(|&i| !self.workspace.pinned.contains(&self.entries[i].id));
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
                self.rendered_markdown.clear();
                self.preview_truncated = false;
                self.linked_workflows.clear();
                self.access = Default::default();
                self.secret = Zeroizing::new(String::new());
            }
        }
    }

    pub fn has_credential_secret_job(&self) -> bool {
        self.secret_jobs.iter().any(|t| {
            matches!(
                t,
                SecretTask::SaveCredential(_) | SecretTask::CopyCredential(..)
            )
        })
    }

    pub fn unique_credential(&self, name: &str) -> Option<&EntrySummary> {
        let mut matching = self
            .entries
            .iter()
            .filter(|e| e.kind == EntryKind::Credential && e.title == name);
        let first = matching.next()?;
        matching.next().is_none().then_some(first)
    }

    pub fn server_busy(&self) -> bool {
        self.schedule.busy()
            || self.flow.as_ref().is_some_and(|f| f.busy())
            || self.server.as_ref().is_some_and(|s| s.job.is_some())
            || self.bulk_refresh_job.is_some()
            || self.secret_jobs.iter().any(|task| {
                matches!(
                    task,
                    SecretTask::LoadN8nProfile { .. }
                        | SecretTask::SaveN8nProfile(_)
                        | SecretTask::QuickRefresh { .. }
                        | SecretTask::BulkRefresh { .. }
                )
            })
    }

    pub fn queue_deletion(&mut self, tokens: Vec<String>, ctx: &egui::Context) {
        if !tokens.is_empty() {
            self.pending_cleanup = true;
            let rx = desktop::delete_secrets_async(tokens.clone(), ctx.clone());
            self.secret_jobs.push(SecretTask::Delete(tokens, rx));
        }
    }

    pub fn has_pending_quick_refresh(&self) -> bool {
        self.secret_jobs
            .iter()
            .any(|t| matches!(t, SecretTask::QuickRefresh { .. }))
    }

    pub fn delete_selected_entries(&mut self, ids: Vec<i64>, ctx: &egui::Context) {
        if ids.is_empty() || self.has_credential_secret_job() {
            return;
        }
        let count = ids.len();
        let permanent = self.scope == Scope::Trash;
        if !self.flush_draft_now() {
            return;
        }
        let result = self
            .library
            .as_mut()
            .context(msg("error.open_library"))
            .and_then(|lib| {
                if permanent {
                    lib.purge_trash(&ids)
                } else {
                    lib.trash_entries(&ids)?;
                    Ok(Vec::new())
                }
            });
        match result {
            Ok(tokens) => {
                self.queue_deletion(tokens, ctx);
                if self.selected.is_some_and(|id| ids.contains(&id)) {
                    self.access = Default::default();
                    self.secret = Zeroizing::default();
                    self.selected = None;
                    self.selected_detail = None;
                    self.rendered_markdown.clear();
                    self.preview_truncated = false;
                    self.linked_workflows.clear();
                }
                if self
                    .draft
                    .as_ref()
                    .is_some_and(|d| d.id.is_some_and(|did| ids.contains(&did)))
                {
                    self.draft = None;
                }
                self.marked.retain(|id| !ids.contains(id));
                self.deleting.clear();
                self.selecting = false;
                self.panel = None;
                self.status = msg_fmt(
                    if permanent {
                        "status.deleted"
                    } else {
                        "trash.moved"
                    },
                    &[("count", &count.to_string())],
                );
                let r = self.reload();
                self.report(r);
            }
            Err(err) => self.status = format!("{err:#}"),
        }
    }

    pub fn start_quick_n8n_refresh(
        &mut self,
        source: &str,
        section: i64,
        ctx: &egui::Context,
    ) -> bool {
        let Some((base, kind, remote_id)) = remote::parse_source_url(source) else {
            self.status = msg("error.n8n_parse").into();
            return false;
        };
        let profile = self
            .n8n_profiles
            .iter()
            .find(|p| {
                remote::normalize_base_url(&p.base_url)
                    .ok()
                    .is_some_and(|norm| norm == base)
            })
            .cloned();
        if let Some(profile) = profile {
            if let Some(token) = profile.credential_token {
                let Some(entry) = self
                    .entries
                    .iter()
                    .find(|e| e.source.as_deref() == Some(source))
                else {
                    self.status = msg("error.snapshot_changed").into();
                    return false;
                };
                let refresh = QuickRefresh {
                    token: entry.token.clone(),
                    base,
                    kind,
                    remote_id,
                    section,
                };
                self.secret_jobs.push(SecretTask::QuickRefresh {
                    refresh,
                    rx: desktop::read_secret_async(
                        self.library.as_ref().unwrap().source.clone(),
                        token,
                        ctx.clone(),
                    ),
                });
                self.status = msg("status.loading_key").into();
                return true;
            }
        }
        // No saved profile with key: open n8n panel pre-filled with server URL.
        let panel = self.server.insert(ServerPanel::default());
        panel.base = base;
        panel.kind = kind;
        panel.destination = section;
        self.status = msg("status.enter_key").into();
        false
    }

    pub fn start_bulk_n8n_refresh(
        &mut self,
        base: &str,
        key: Option<Zeroizing<String>>,
        ctx: &egui::Context,
    ) {
        if self.bulk_refresh_job.is_some() {
            self.status = msg("error.bulk_busy").into();
            return;
        }
        let Ok(norm_base) = remote::normalize_base_url(base) else {
            self.status = msg("error.n8n_url").into();
            return;
        };
        let targets: Vec<BulkTarget> = self
            .entries
            .iter()
            .filter_map(|e| {
                let source = e.source.as_deref()?;
                let (b, kind, remote_id) = remote::parse_source_url(source)?;
                (b == norm_base).then(|| BulkTarget {
                    token: e.token.clone(),
                    section: e.section,
                    kind,
                    remote_id,
                    title: e.title.clone(),
                })
            })
            .collect();
        if targets.is_empty() {
            self.status = msg("error.no_snapshots").into();
            return;
        }
        if let Some(key) = key {
            self.launch_bulk_refresh(norm_base, key, targets, ctx);
            return;
        }
        let token = self
            .n8n_profiles
            .iter()
            .find(|p| {
                remote::normalize_base_url(&p.base_url)
                    .ok()
                    .is_some_and(|n| n == norm_base)
            })
            .and_then(|p| p.credential_token.clone());
        if let Some(token) = token {
            self.secret_jobs.push(SecretTask::BulkRefresh {
                base: norm_base,
                targets,
                rx: desktop::read_secret_async(
                    self.library.as_ref().unwrap().source.clone(),
                    token,
                    ctx.clone(),
                ),
            });
            self.status = msg("status.loading_key").into();
        } else {
            self.status = msg("status.save_key").into();
        }
    }

    fn launch_bulk_refresh(
        &mut self,
        base: String,
        key: Zeroizing<String>,
        targets: Vec<BulkTarget>,
        ctx: &egui::Context,
    ) {
        let remote = match Remote::new(&base, &key) {
            Ok(r) => r,
            Err(err) => {
                self.status = format!("{err:#}");
                return;
            }
        };
        let total = targets.len();
        let (tx, rx) = mpsc::channel();
        let ctx_clone = ctx.clone();
        thread::spawn(move || {
            for target in targets {
                let res = remote.download(target.kind, &target.remote_id);
                let _ = tx.send(BulkUpdate::Item {
                    token: target.token,
                    section: target.section,
                    title: target.title,
                    result: res,
                });
                ctx_clone.request_repaint();
            }
            let _ = tx.send(BulkUpdate::Finished);
            ctx_clone.request_repaint();
        });
        self.bulk_refresh_job = Some(BulkRefreshJob {
            updates: rx,
            done: 0,
            total,
            updated: 0,
            failed: 0,
            errors: Vec::new(),
        });
        self.status.clear();
    }

    fn poll_picker(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.picker_job else {
            return;
        };
        match job.rx.try_recv() {
            Ok(Some(path)) => {
                let kind = job.kind.clone();
                self.picker_job = None;
                let res = match kind {
                    Picker::Passwords => crate::vault::import(self, &path),
                    Picker::Schedule => {
                        if let Some(lib) = &self.library {
                            if path.starts_with(&lib.root) {
                                Err(anyhow::anyhow!(msg("error.backup_location")))
                            } else {
                                let folder =
                                    path.join(format!("WorkStash-{:016x}", rand::random::<u64>()));
                                fs::create_dir(&folder)
                                    .map(|()| {
                                        self.desk.settings.backups.insert(lib.root.clone(), folder);
                                        self.manager.checked = None;
                                        self.manager.retry_at = None;
                                    })
                                    .map_err(Into::into)
                            }
                        } else {
                            Ok(())
                        }
                    }
                    Picker::Library => self.apply_library_path(path),
                    Picker::File | Picker::Folder => self.import(vec![path], ctx),
                    Picker::Joplin | Picker::NotebookFolder => {
                        self.import_paths(vec![path], true, ctx)
                    }
                    Picker::ExportSkill(entry_id) => self.start_export_skill(entry_id, path, ctx),
                    Picker::BackupLibrary => self.start_backup_library(path, ctx),
                    Picker::VerifyBackup => self.start_verify_backup(path, ctx),
                    Picker::ExportEntry { id, .. } => self.start_export_entry(id, path, ctx, false),
                    Picker::Html(id) => self.start_export_entry(id, path, ctx, true),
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
        if self.secret_jobs.is_empty() {
            return;
        }
        let mut remaining = Vec::with_capacity(self.secret_jobs.len());
        let jobs = std::mem::take(&mut self.secret_jobs);
        for task in jobs {
            match task {
                SecretTask::SaveCredential(rx) => match rx.try_recv() {
                    Ok(Ok(())) => {
                        self.secret = Zeroizing::new(String::new());
                        self.status = msg("status.secret_saved").into();
                    }
                    Ok(Err(err)) => self.status = format!("{err:#}"),
                    Err(mpsc::TryRecvError::Empty) => {
                        remaining.push(SecretTask::SaveCredential(rx));
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.status = msg("error.keyring_interrupted").into();
                    }
                },
                SecretTask::CopyCredential(token, rx) => match rx.try_recv() {
                    Ok(Ok(value)) => {
                        if !self.selected_detail.as_ref().is_some_and(|entry| {
                            self.access
                                .selected
                                .as_ref()
                                .unwrap_or(&entry.summary.token)
                                == &token
                        }) || self.draft.is_some()
                        {
                            continue;
                        }
                        let (hash, used_wayland) = desktop::copy_secret(&value, ctx);
                        self.secret_clipboard =
                            Some((hash, used_wayland, Instant::now() + SECRET_CLIPBOARD_TTL));
                        ctx.request_repaint_after(SECRET_CLIPBOARD_TTL);
                        self.status = if used_wayland {
                            msg("status.secret_wayland").into()
                        } else {
                            msg("status.secret_fallback").into()
                        };
                    }
                    Ok(Err(err)) => self.status = format!("{err:#}"),
                    Err(mpsc::TryRecvError::Empty) => {
                        remaining.push(SecretTask::CopyCredential(token, rx));
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.status = msg("error.keyring_interrupted").into();
                    }
                },
                SecretTask::SaveN8nProfile(rx) => match rx.try_recv() {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => self.status = format!("{err:#}"),
                    Err(mpsc::TryRecvError::Empty) => {
                        remaining.push(SecretTask::SaveN8nProfile(rx));
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.status = msg("error.n8n_save").into();
                    }
                },
                SecretTask::LoadN8nProfile { profile_id, rx } => match rx.try_recv() {
                    Ok(Ok(value)) => {
                        if let Some(panel) = &mut self.server {
                            if panel.active_profile_id == Some(profile_id) {
                                panel.key = value;
                                self.status = msg("status.key_loaded").into();
                            }
                        }
                    }
                    Ok(Err(err)) => {
                        if self
                            .server
                            .as_ref()
                            .is_some_and(|p| p.active_profile_id == Some(profile_id))
                        {
                            self.status = format!("{err:#}");
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        remaining.push(SecretTask::LoadN8nProfile { profile_id, rx });
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.status = msg("error.keyring_interrupted").into();
                    }
                },
                SecretTask::QuickRefresh { refresh, rx } => match rx.try_recv() {
                    Ok(Ok(value)) => {
                        let panel = self.server.insert(ServerPanel::default());
                        panel.expected = Some(refresh.token);
                        panel.base = refresh.base;
                        panel.key = value;
                        panel.kind = refresh.kind;
                        panel.destination = refresh.section;
                        if let Err(err) = panel.start(Some(refresh.remote_id), ctx.clone()) {
                            self.status = format!("{err:#}");
                        } else {
                            self.status = msg("status.refreshing").into();
                        }
                    }
                    Ok(Err(err)) => self.status = format!("{err:#}"),
                    Err(mpsc::TryRecvError::Empty) => {
                        remaining.push(SecretTask::QuickRefresh { refresh, rx });
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.status = msg("error.keyring_interrupted").into();
                    }
                },
                SecretTask::BulkRefresh { base, targets, rx } => match rx.try_recv() {
                    Ok(Ok(value)) => self.launch_bulk_refresh(base, value, targets, ctx),
                    Ok(Err(err)) => self.status = format!("{err:#}"),
                    Err(mpsc::TryRecvError::Empty) => {
                        remaining.push(SecretTask::BulkRefresh { base, targets, rx });
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.status = msg("error.keyring_interrupted").into();
                    }
                },
                SecretTask::Delete(tokens, rx) => match rx.try_recv() {
                    Ok(Ok(())) => {
                        if let Some(lib) = self.library.as_mut() {
                            match lib
                                .confirm_deletions(&tokens)
                                .and_then(|_| lib.pending_deletions())
                            {
                                Ok(left) => self.pending_cleanup = !left.is_empty(),
                                Err(err) => self.status = format!("{err:#}"),
                            }
                        }
                    }
                    Ok(Err(err)) => self.status = format!("{err:#}"),
                    Err(mpsc::TryRecvError::Empty) => {
                        remaining.push(SecretTask::Delete(tokens, rx));
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.status = msg("error.delete_secret").into();
                    }
                },
            }
        }
        self.secret_jobs = remaining;
    }

    fn poll_secret_clipboard(&mut self, ctx: &egui::Context) {
        let Some((hash, used_wayland, deadline)) = self.secret_clipboard else {
            return;
        };
        let now = Instant::now();
        if now >= deadline {
            desktop::clear_secret_clipboard(hash, used_wayland);
            self.secret_clipboard = None;
        } else {
            ctx.request_repaint_after(deadline - now);
        }
    }

    fn start_export_skill(
        &mut self,
        entry_id: i64,
        target_parent: PathBuf,
        ctx: &egui::Context,
    ) -> Result<()> {
        ensure!(self.export_job.is_none(), msg("error.export_busy"));
        let lib = self.library.as_ref().context(msg("error.open_library"))?;
        let source = lib.source.clone();
        let (tx, rx) = mpsc::channel();
        let ctx_clone = ctx.clone();
        thread::spawn(move || {
            let res = source
                .reopen()
                .and_then(|lib| lib.export_skill(entry_id, &target_parent))
                .map(|dest| {
                    msg_fmt(
                        "status.skill_exported",
                        &[("path", &dest.display().to_string())],
                    )
                });
            let _ = tx.send(res);
            ctx_clone.request_repaint();
        });
        self.export_job = Some(rx);
        self.status = msg("status.skill_export").into();
        Ok(())
    }

    fn start_verify_backup(&mut self, path: PathBuf, ctx: &egui::Context) -> Result<()> {
        ensure!(self.export_job.is_none(), msg("error.busy"));
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(crate::backups::check_manual(&path).context(msg("bk.error")));
            ctx.request_repaint();
        });
        self.export_job = Some(rx);
        self.status = msg("bk.checking").into();
        Ok(())
    }

    pub fn start_backup_library(&mut self, dest: PathBuf, ctx: &egui::Context) -> Result<()> {
        self.try_flush_draft()?;
        ensure!(self.export_job.is_none(), msg("error.busy"));
        let lib = self.library.as_ref().context(msg("error.open_library"))?;
        let source = lib.source.clone();
        let (tx, rx) = mpsc::channel();
        let ctx_clone = ctx.clone();
        thread::spawn(move || {
            let res = source
                .reopen()
                .and_then(|lib| lib.backup_to_archive(&dest))
                .map(|()| {
                    msg_fmt(
                        "status.backup_saved",
                        &[("path", &dest.display().to_string())],
                    )
                });
            let _ = tx.send(res);
            ctx_clone.request_repaint();
        });
        self.export_job = Some(rx);
        self.status = msg("status.backup").into();
        Ok(())
    }

    fn start_export_entry(
        &mut self,
        entry_id: i64,
        dest: PathBuf,
        ctx: &egui::Context,
        html: bool,
    ) -> Result<()> {
        ensure!(self.export_job.is_none(), msg("error.busy"));
        let lib = self.library.as_ref().context(msg("error.open_library"))?;
        let source = lib.source.clone();
        let (tx, rx) = mpsc::channel();
        let ctx_clone = ctx.clone();
        thread::spawn(move || {
            let res = source
                .reopen()
                .and_then(|lib| {
                    if html {
                        crate::notebook::export(&lib, entry_id, &dest)
                    } else {
                        lib.export_entry_file(entry_id, &dest)
                    }
                })
                .map(|()| msg_fmt("status.exported", &[("path", &dest.display().to_string())]));
            let _ = tx.send(res);
            ctx_clone.request_repaint();
        });
        self.export_job = Some(rx);
        self.status = msg("status.export_entry").into();
        Ok(())
    }

    fn poll_bulk_refresh(&mut self) {
        let Some(mut job) = self.bulk_refresh_job.take() else {
            return;
        };
        let mut finished = false;
        let mut any_saved = false;
        loop {
            match job.updates.try_recv() {
                Ok(BulkUpdate::Item {
                    token,
                    section,
                    title,
                    result,
                }) => {
                    job.done += 1;
                    match result {
                        Ok(s) => {
                            if let Some(lib) = self.library.as_mut() {
                                match lib.apply_download(section, &s, Some(&token)) {
                                    Ok((_, crate::library::SnapshotChange::Same)) => {}
                                    Ok(_) => {
                                        job.updated += 1;
                                        any_saved = true;
                                    }
                                    Err(err) => {
                                        job.failed += 1;
                                        if job.errors.len() < 3 {
                                            job.errors.push(format!("{title}: {err:#}"));
                                        }
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            job.failed += 1;
                            if job.errors.len() < 3 {
                                job.errors.push(format!("{title}: {err:#}"));
                            }
                        }
                    }
                }
                Ok(BulkUpdate::Finished) => {
                    finished = true;
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    finished = true;
                    break;
                }
            }
        }
        if any_saved {
            let r = self.reload();
            self.report(r);
        }
        if finished {
            if self.desk.settings.notifications && job.updated > 0 {
                desktop::notify(msg("flow.synced"));
            }
            let mut summary = msg_fmt(
                "status.bulk_result",
                &[
                    ("updated", &job.updated.to_string()),
                    ("failed", &job.failed.to_string()),
                ],
            );
            if !job.errors.is_empty() {
                summary.push(' ');
                summary.push_str(&job.errors.join("; "));
            }
            self.status = summary;
        } else {
            self.bulk_refresh_job = Some(job);
        }
    }

    fn poll_export(&mut self) {
        let Some(rx) = &self.export_job else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!(msg("error.export_interrupted")))
            }
        };
        self.export_job = None;
        if self.manager.backup.is_some() {
            self.manager.finish_backup(result.is_ok());
            self.board.dirty = true;
        }
        self.status = result.unwrap_or_else(|err| format!("{err:#}"));
    }

    fn poll_import(&mut self) {
        let Some(job) = &mut self.import_job else {
            return;
        };
        let result = loop {
            match job.updates.try_recv() {
                Ok(import::Update::Preview(preview)) => {
                    self.preview = Some(preview);
                    return;
                }
                Ok(import::Update::Progress(done)) => job.done = done,
                Ok(import::Update::Finished(result)) => break result,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    break Err(anyhow::anyhow!(msg("error.import_interrupted")));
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
                    self.status = msg("error.download_interrupted").into();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        match received {
            Some(Ok(ServerReply::List(rows))) => {
                self.status = msg_fmt("status.found", &[("count", &rows.len().to_string())]);
                p.choices = rows;
                if p.save_profile {
                    let base = p.base.clone();
                    let name = p.profile_name.clone();
                    let key = Zeroizing::new(p.key.trim().to_owned());
                    if let Some(lib) = self.library.as_ref() {
                        match lib.save_n8n_profile(&name, &base) {
                            Ok((profile_id, token)) => {
                                p.active_profile_id = Some(profile_id);
                                self.n8n_profiles = lib.n8n_profiles().unwrap_or_default();
                                if !key.is_empty() {
                                    self.secret_jobs.push(SecretTask::SaveN8nProfile(
                                        desktop::store_secret_async(
                                            Some(lib.source.clone()),
                                            token,
                                            key,
                                            ctx.clone(),
                                        ),
                                    ));
                                }
                            }
                            Err(err) => self.status = format!("{err:#}"),
                        }
                    }
                }
            }
            Some(Ok(ServerReply::Downloaded(s))) => {
                let dest = p.destination;
                let res = self.library.as_mut().unwrap().apply_download(
                    dest,
                    &s,
                    p.expected.take().as_deref(),
                );
                match res {
                    Ok((_, crate::library::SnapshotChange::Same)) => {
                        self.status = msg("snapshot.same").into()
                    }
                    Ok((_, diff)) => {
                        if self.desk.settings.notifications
                            && matches!(diff, crate::library::SnapshotChange::Updated(_))
                        {
                            desktop::notify(msg("flow.synced"));
                        }
                        let r = self.reload();
                        if r.is_ok() {
                            self.status = match diff {
                                crate::library::SnapshotChange::Updated(d) => {
                                    msg_fmt("status.updated", &[("title", &s.title), ("diff", &d)])
                                }
                                _ => msg_fmt("status.saved", &[("title", &s.title)]),
                            };
                        }
                        self.report(r);
                    }
                    Err(e) => self.status = format!("{e:#}"),
                }
            }
            Some(Err(e)) => self.status = format!("{e:#}"),
            None => {}
        }
        if !self.panel.is_some_and(|p| p.kind == Panel::Server)
            && self.server.as_ref().is_some_and(|s| s.job.is_none())
            && !self.has_pending_quick_refresh()
        {
            self.server = None;
        }
    }

    fn save_settings(&mut self) -> Result<()> {
        self.desk.layout.manual = self.sort == Sort::Manual;
        self.desk
            .save(self.library.as_ref().map(|lib| &lib.root), &self.workspace)
    }

    fn poll_github_write(&mut self) {
        if !self.board.github.writing() {
            return;
        }
        let Some(lib) = self.library.as_ref() else {
            return;
        };
        let account = self
            .desk
            .settings
            .github
            .entry(lib.root.clone())
            .or_default();
        let result = self.board.github.finish_write(account).and_then(|done| {
            if done {
                self.save_settings()?;
            }
            Ok(())
        });
        self.report(result);
    }

    pub fn can_close(&mut self) -> bool {
        if self.capture.pending() {
            self.status = msg("kde.pending").into();
            return false;
        }
        if self.skill.is_some()
            || self.board.github.writing()
            || self.manager.transfer.is_some()
            || self.import_job.is_some()
            || self.export_job.is_some()
            || self.server_busy()
            || !self.secret_jobs.is_empty()
        {
            self.status = msg("desktop.busy").into();
            return false;
        }
        if !self.flush_draft_now() {
            return false;
        }
        if let Err(e) = self.save_settings() {
            self.status = format!("{e:#}");
            return false;
        }
        true
    }

    pub fn show(&mut self, root: &mut egui::Ui) {
        let ctx = &root.ctx().clone();
        self.poll_github_write();
        if let Some(appearance) = &mut self.appearance {
            appearance.apply(ctx);
        }
        self.desk.appearance(ctx);
        if self.vault.locked() {
            self.poll_picker(ctx);
        }
        if crate::vault::gate(self, root) {
            crate::schedule::finish(self);
            self.poll_secret_clipboard(ctx);
            self.poll_secret(ctx);
            self.poll_import();
            self.poll_export();
            self.poll_bulk_refresh();
            self.poll_server(ctx);
            if ctx.input(|i| i.viewport().close_requested()) && !self.can_close() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
            return;
        }
        if self.manage(root) {
            if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
            return;
        }
        if self.panel.is_some_and(|p| p.should_close(ctx)) {
            self.panel = None;
        }
        self.poll_picker(ctx);
        if self.vault.locked() {
            ctx.request_repaint();
            return;
        }
        self.poll_secret(ctx);
        self.poll_secret_clipboard(ctx);
        self.poll_server(ctx);
        self.poll_import();
        self.poll_export();
        self.poll_bulk_refresh();
        if ctx.input(|i| i.viewport().close_requested()) && !self.can_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        crate::schedule::poll(self, ctx);
        crate::kde::show(self, ctx);
        let refresh_runner = self.board.dirty;
        crate::projects::show(self, ctx);
        crate::runner::update(self, ctx, refresh_runner);
        crate::flow::window(self, ctx);
        crate::skills::window(self, ctx);
        crate::notebook::changes(self, ctx);
        self.poll_draft_autosave(ctx);
        if !self.panel.is_some_and(|p| p.kind == Panel::PromptFill) {
            self.prompt_fill = None;
        }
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

        let lang = self.lang();
        if self.manager.transfer.is_some()
            || self.import_job.is_some()
            || self.export_job.is_some()
            || self.bulk_refresh_job.is_some()
            || !self.secret_jobs.is_empty()
            || self.pending_cleanup
            || !self.status.is_empty()
        {
            egui::Panel::bottom("status").show(root, |ui| {
                if let Some(job) = &self.import_job {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(i18n::tr_fmt(
                            lang,
                            "status.import_progress",
                            &[
                                ("done", &job.done.to_string()),
                                ("total", &job.total.to_string()),
                            ],
                        ));
                        ui.add(
                            egui::ProgressBar::new(job.done as f32 / job.total.max(1) as f32)
                                .desired_width(130.),
                        );
                    });
                }
                if let Some(job) = &self.bulk_refresh_job {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(i18n::tr_fmt(
                            lang,
                            "status.n8n_progress",
                            &[
                                ("done", &job.done.to_string()),
                                ("total", &job.total.to_string()),
                            ],
                        ));
                        ui.add(
                            egui::ProgressBar::new(job.done as f32 / job.total.max(1) as f32)
                                .desired_width(130.),
                        );
                    });
                }
                if self.export_job.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(i18n::tr(lang, "status.exporting"));
                    });
                }
                if !self.secret_jobs.is_empty() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(i18n::tr(lang, "status.secret_busy"));
                    });
                }
                if self.pending_cleanup
                    && self.secret_jobs.is_empty()
                    && ui.button(i18n::tr(lang, "status.retry_cleanup")).clicked()
                {
                    if let Some(lib) = self.library.as_ref() {
                        match lib.pending_deletions() {
                            Ok(tokens) => {
                                self.pending_cleanup = !tokens.is_empty();
                                self.queue_deletion(tokens, ctx);
                            }
                            Err(err) => self.status = format!("{err:#}"),
                        }
                    }
                }
                if !self.status.is_empty() {
                    ui.horizontal(|ui| {
                        if ui
                            .small_button("×")
                            .on_hover_text(i18n::tr(lang, "status.close_tip"))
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
            egui::CentralPanel::default().show(root, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.25).min(178.));
                    ui.label(egui::RichText::new("WorkStash").size(34.).strong());
                    ui.add_space(16.);
                    ui.label(i18n::tr(lang, "welcome.subtitle"));
                    ui.add_space(8.);
                    if ui
                        .add(appearance::primary_button(
                            ui,
                            i18n::tr(lang, "welcome.choose_folder"),
                        ))
                        .clicked()
                    {
                        self.start_picker(Picker::Library, ctx);
                    }
                    let button = ui.button(i18n::tr(lang, "nav.settings"));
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
                .map(|f| f.path().to_owned())
                .collect()
        });
        let mut paths = paths;
        if let Some(d) = self
            .draft
            .as_mut()
            .filter(|d| crate::workspace::versioned(d.kind))
        {
            paths.retain(|p| {
                if !p.extension().and_then(|v| v.to_str()).is_some_and(|s| {
                    matches!(s.to_ascii_lowercase().as_str(), "png" | "jpeg" | "jpg")
                }) {
                    return true;
                }
                if let Err(e) = self.editor.drop_image(self.library.as_ref().unwrap(), d, p) {
                    self.status = e.to_string();
                }
                false
            });
        }
        if !paths.is_empty() {
            let r = self.import(paths, ctx);
            self.report(r);
        }

        if self.preview.is_some() {
            ui::import_preview::show(self, root);
            return;
        }
        let wide = ctx.content_rect().width() >= 920.;
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F1)) {
            self.desk.hide_left = !self.desk.hide_left;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F2)) {
            self.desk.hide_right = !self.desk.hide_right;
        }

        let key = match self.desk.settings.jump_key.as_str() {
            "J" => egui::Key::J,
            "G" => egui::Key::G,
            _ => egui::Key::K,
        };
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, key)) {
            if self.palette.is_some() {
                self.palette = None;
            } else {
                self.panel = None;
                self.palette = Some(ui::palette::PaletteState::open());
            }
        }
        if self.panel.is_none()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F))
        {
            self.palette = None;
            if self.scope == Scope::Trash {
                self.switch_scope(Scope::All);
            }
            self.desk.home = false;
            self.focus_search = true;
            if !wide {
                self.clear_selection();
            }
        }

        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F11)) {
            self.workspace.focus = !self.workspace.focus;
        }
        if self.selected.is_none() && self.draft.is_none() {
            self.workspace.focus = false;
        }
        if self.workspace.focus
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.workspace.focus = false;
        }
        if self.palette.is_some() || self.focus_search {
            self.workspace.focus = false;
        }
        if self.workspace.focus != self.workspace.fullscreen {
            self.workspace.fullscreen = self.workspace.focus;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.workspace.focus));
        }
        if self.workspace.focus {
            egui::CentralPanel::default().show(root, |ui| {
                let pad = ((ui.available_width() - 1100.) / 2.).max(0.);
                let mut rect = ui.available_rect_before_wrap();
                rect.min.x += pad;
                rect.max.x -= pad;
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui::details::show(self, ui, ctx)
                });
            });
            ui::popups::show(self, ctx);
            return;
        }
        let sidebar_fill = ctx.global_style().visuals.window_fill;
        let panel_fill = ctx.global_style().visuals.panel_fill;
        let reserve = if wide { 640. } else { 420. };
        let maximum = (root.available_width() - reserve).clamp(200., 460.);
        let sections = (!self.desk.hide_left).then(|| {
            egui::Panel::left("sections")
                .resizable(true)
                .default_size(self.sidebar_width)
                .size_range(200.0..=maximum)
                .frame(
                    egui::Frame::new()
                        .fill(sidebar_fill)
                        .inner_margin(egui::Margin::symmetric(13, 16)),
                )
                .show(root, |ui| ui::sidebar::show(self, ui, ctx))
        });
        if let Some(s) = &sections {
            self.sidebar_width = s.response.rect.width();
        }

        if wide && !self.desk.hide_right && !self.desk.home {
            let remaining = root.available_width();
            let max_width = (remaining * 0.6).min(remaining - 320.).max(310.);
            egui::Panel::right("details")
                .default_size(430.)
                .size_range(310.0..=max_width)
                .frame(
                    egui::Frame::new()
                        .fill(sidebar_fill)
                        .inner_margin(egui::Margin::symmetric(18, 17)),
                )
                .show(root, |ui| ui::details::show(self, ui, ctx));
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(panel_fill)
                    .inner_margin(egui::Margin::symmetric(18, 16)),
            )
            .show(root, |ui| {
                if self.desk.hide_left && ui.button(i18n::tr(lang, "desk.left")).clicked() {
                    self.desk.hide_left = false;
                }
                if self.desk.home {
                    crate::desk::home(self, ui);
                } else if !wide
                    && self.palette.is_none()
                    && (self.selected.is_some() || self.draft.is_some())
                {
                    if ui.button(i18n::tr(lang, "nav.back_to_list")).clicked() {
                        self.clear_selection();
                    }
                    ui::details::show(self, ui, ctx);
                } else {
                    ui::catalog::show(self, ui);
                }
            });

        if let Some(sections) = sections {
            let edge = sections.response.rect.right_center();
            let grip = egui::Rect::from_center_size(edge, egui::vec2(4., 38.));
            let grip_color = if ctx
                .pointer_hover_pos()
                .is_some_and(|p| (p.x - edge.x).abs() <= 5.)
            {
                ctx.global_style().visuals.selection.stroke.color
            } else {
                ctx.global_style()
                    .visuals
                    .weak_text_color()
                    .gamma_multiply(0.6)
            };
            ctx.layer_painter(egui::LayerId::background())
                .rect_filled(grip, 2., grip_color);
        }
        ui::popups::show(self, ctx);
    }
}

impl eframe::App for App {
    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = &root.ctx().clone();
        use crate::launcher::Action;
        if let Some(service) = self.launcher.clone() {
            let mut launcher = service.borrow_mut();
            let action = self.launch_action.take().or_else(|| launcher.next(false));
            if let Some(error) = launcher.error.take() {
                self.status = error;
            }
            match action {
                Some(Action::Quit) => {
                    if self.can_close() {
                        launcher.quit = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                Some(action @ (Action::Open | Action::Search(_))) => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    if let Action::Search(token) = action {
                        if self.library.is_some() {
                            self.panel = None;
                            self.palette = Some(ui::palette::PaletteState::open());
                        }
                        if let Some(token) = token {
                            self.report(crate::launcher::activate(frame, token));
                        }
                    }
                    ctx.request_repaint();
                }
                _ => {}
            }
        }
        self.show(root);
        if let Some(token) = self.runner_token.take() {
            self.report(crate::launcher::activate(frame, token));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.flush_draft_now();
        if let Err(e) = self.save_settings() {
            eprintln!("{e:#}");
        }
        if let Some(path) = config_file() {
            let _ = write_atomic(
                &path.with_file_name("sidebar-width"),
                self.sidebar_width.to_string().as_bytes(),
            );
        }
        if let Some((hash, used_wayland, _)) = self.secret_clipboard.take() {
            desktop::clear_secret_clipboard_on_exit(hash, used_wayland);
        }
        if let Some(lib) = self.library.as_ref() {
            joplin::cleanup_html_previews(&lib.root);
        }
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;

    fn frame_shapes(
        ctx: &egui::Context,
        input: egui::RawInput,
        draw: impl FnMut(&mut egui::Ui),
    ) -> Vec<egui::epaint::ClippedShape> {
        let mut frame = ctx.run_ui(input, draw);
        frame.textures_delta.clear();
        frame.shapes
    }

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
        frame_shapes(ctx, input, |ui| app.show(ui))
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
        let settings = point("Настройки");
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
        let id = library.save_text(None, 1, EntryKind::Note, "Рабочая запись", "Текст", &[])?;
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

    #[test]
    fn navigation_restores_scope_clears_secret_and_skips_deleted_entries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let sec_a = lib.add_section("A")?;
        let sec_b = lib.add_section("B")?;
        let e1 = lib.save_text(None, sec_a, EntryKind::Note, "Первая", "текст", &[])?;
        let e2 = lib.save_text(
            None,
            sec_b,
            EntryKind::Credential,
            "Доступ",
            "описание",
            &[],
        )?;
        let e3 = lib.save_text(None, sec_b, EntryKind::Note, "Третья", "текст", &[])?;
        drop(lib);

        let mut app = App::default();
        app.load(dir.path())?;
        app.scope = Scope::Section(sec_a);
        app.kind_filter = Some(EntryKind::Note);
        app.query = "фильтр".into();
        app.select_entry(e1, false);
        app.navigate_to(e2, Scope::Section(sec_b), Some(EntryKind::Credential));
        assert!(app.query.is_empty());
        assert_eq!(app.selected, Some(e2));
        app.secret = Zeroizing::new("partial-pass".into());

        app.navigate_to(e3, Scope::All, None);
        assert!(app.secret.is_empty());
        // Delete e2 so navigating back skips it and lands on e1 with original scope & kind_filter.
        app.library.as_mut().unwrap().trash_entries(&[e2])?;
        app.reload()?;
        app.navigate_back();
        assert_eq!(app.selected, Some(e1));
        assert_eq!(app.scope, Scope::Section(sec_a));
        assert_eq!(app.kind_filter, Some(EntryKind::Note));
        Ok(())
    }

    #[test]
    fn command_palette_opens_with_ctrl_k_and_navigates_across_sections() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let sec = lib.add_section("Секретный")?;
        let target = lib.save_text(
            None,
            sec,
            EntryKind::Prompt,
            "УникальныйПромпт",
            "Содержимое",
            &["быстрый".into()],
        )?;
        drop(lib);

        let mut app = App::default();
        app.load(dir.path())?;
        let ctx = egui::Context::default();
        catalog_frame(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::K,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            }],
        );
        assert!(app.palette.is_some());
        app.palette.as_mut().unwrap().query = "быстрый".into();
        catalog_frame(&mut app, &ctx, vec![]);
        assert_eq!(app.palette.as_ref().unwrap().results.len(), 1);
        catalog_frame(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(app.palette.is_none());
        assert_eq!(app.selected, Some(target));
        Ok(())
    }

    #[test]
    fn switching_language_updates_ui_labels_live() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut app = App::default();
        app.load(dir.path())?;
        let ctx = egui::Context::default();
        let ru_labels = catalog_frame(&mut app, &ctx, vec![]);
        assert!(ru_labels.iter().any(|(s, _)| s == "+ Добавить"));
        app.lang_pref = LangPreference::En;
        let en_labels = catalog_frame(&mut app, &ctx, vec![]);
        assert!(en_labels.iter().any(|(s, _)| s == "+ Add"));
        assert!(en_labels.iter().any(|(s, _)| s == "All materials"));
        assert!(en_labels.iter().any(|(s, _)| s == "Inbox"));
        Ok(())
    }

    fn test_app() -> Result<(tempfile::TempDir, App)> {
        let d = tempfile::tempdir()?;
        let mut app = App::default();
        app.load(d.path())?;
        Ok((d, app))
    }

    #[test]
    fn home_shortcuts_and_capture_preserve_a_draft() -> Result<()> {
        let (_d, mut app) = test_app()?;
        app.desk.home = true;
        app.desk.settings.jump_key = "J".into();
        let ctx = egui::Context::default();
        catalog_frame(&mut app, &ctx, vec![]);
        assert!(app.desk.featured.is_some());
        catalog_frame(&mut app, &ctx, press(egui::Key::J, egui::Modifiers::CTRL));
        assert!(app.palette.is_some());
        app.palette = None;
        app.new_draft(EntryKind::Note);
        app.draft.as_mut().unwrap().body = "keep".into();
        catalog_frame(&mut app, &ctx, press(egui::Key::N, egui::Modifiers::CTRL));
        assert!(matches!(app.capture, crate::kde::Capture::Note { .. }));
        assert_eq!(app.draft.as_ref().unwrap().body, "keep");
        Ok(())
    }

    #[test]
    fn navigation_preserves_unsaved_draft_on_write_failure() -> Result<()> {
        let (_d, mut app) = test_app()?;
        app.new_draft(EntryKind::Note);
        let draft = app.draft.as_mut().unwrap();
        draft.body = "some unsaved text".into();
        draft.dirty_since = Some(Instant::now());
        app.library
            .as_ref()
            .unwrap()
            .db
            .execute_batch("PRAGMA query_only=ON;")?;
        app.switch_scope(Scope::Favorites);
        assert_eq!(app.scope, Scope::All);
        assert!(app.draft.as_ref().unwrap().dirty_since.is_some());
        assert!(!app.status.is_empty());
        app.library
            .as_ref()
            .unwrap()
            .db
            .execute_batch("PRAGMA query_only=OFF;")?;
        app.switch_scope(Scope::Favorites);
        assert!(app.draft.is_none());
        app.new_draft(EntryKind::Note);
        assert_eq!(app.draft.unwrap().body, "some unsaved text");
        Ok(())
    }

    #[test]
    fn palette_recomputes_results_after_background_insert() -> Result<()> {
        let (_d, mut app) = test_app()?;
        let ctx = egui::Context::default();
        let id =
            app.library
                .as_mut()
                .unwrap()
                .save_text(None, 1, EntryKind::Note, "target", "", &[])?;
        app.reload()?;
        app.palette = Some(ui::palette::PaletteState::open());
        app.palette.as_mut().unwrap().query = "target".into();
        ctx.run_ui(Default::default(), |c| app.show(c))
            .drop_without_applying_deltas();
        app.library
            .as_mut()
            .unwrap()
            .save_text(None, 1, EntryKind::Note, "unrelated", "", &[])?;
        app.reload()?;
        ctx.run_ui(Default::default(), |c| app.show(c))
            .drop_without_applying_deltas();
        assert_eq!(app.entries[app.palette.unwrap().results[0]].id, id);
        Ok(())
    }

    #[test]
    fn switching_profile_clears_previous_key() -> Result<()> {
        let (_d, mut app) = test_app()?;
        let ctx = egui::Context::default();
        app.server = Some(ServerPanel {
            base: "https://first.example".into(),
            key: Zeroizing::new("dummy".into()),
            ..Default::default()
        });
        app.n8n_profiles.push(N8nProfile {
            id: 2,
            name: "second".into(),
            base_url: "https://second.example".into(),
            credential_token: None,
        });
        let mut frame = |events| {
            frame_shapes(
                &ctx,
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |c| {
                    egui::CentralPanel::default().show(c, |u| ui::server::show(&mut app, u));
                },
            )
        };
        let pos = frame(vec![])
            .into_iter()
            .find_map(|s| {
                if let egui::Shape::Text(t) = s.shape {
                    (t.galley.job.text == "second").then(|| t.visual_bounding_rect().center())
                } else {
                    None
                }
            })
            .unwrap();
        for pressed in [true, false] {
            let _ = frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
        }
        let p = app.server.unwrap();
        assert_eq!(p.base, "https://second.example");
        assert!(p.key.is_empty());
        Ok(())
    }

    #[test]
    fn new_access_card_drops_unsaved_secret() -> Result<()> {
        let d = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let mut app = App::default();
        app.load(d.path())?;
        let first = app.library.as_mut().unwrap().save_text(
            None,
            1,
            EntryKind::Credential,
            "first",
            "",
            &[],
        )?;
        app.reload()?;
        app.select_entry(first, false);
        app.secret = Zeroizing::new("unsaved".into());
        app.new_draft(EntryKind::Credential);
        app.draft.as_mut().unwrap().title = "second".into();
        let labels = catalog_frame(&mut app, &ctx, vec![]);
        let pos = labels.iter().find(|(t, _)| t == "Сохранить").unwrap().1;
        click(&mut app, &ctx, pos);
        assert_eq!(app.selected_detail.unwrap().summary.title, "second");
        assert!(app.secret.is_empty());
        Ok(())
    }

    #[test]
    fn pending_copy_does_not_replace_clipboard_after_navigation() -> Result<()> {
        let (_dir, mut app) = test_app()?;
        let id = app.library.as_mut().unwrap().save_text(
            None,
            1,
            EntryKind::Credential,
            "Test",
            "",
            &[],
        )?;
        app.reload()?;
        app.select_entry(id, false);
        let token = app.selected_detail.as_ref().unwrap().summary.token.clone();
        let (tx, rx) = mpsc::channel();
        app.secret_jobs.push(SecretTask::CopyCredential(token, rx));
        app.clear_selection();
        tx.send(Ok(Zeroizing::new("example".to_owned()))).unwrap();
        app.poll_secret(&egui::Context::default());
        assert!(app.secret_clipboard.is_none());
        Ok(())
    }

    #[test]
    fn ambiguous_card_names_do_not_link_to_arbitrary_workflows() -> Result<()> {
        let (_dir, mut app) = test_app()?;
        let lib = app.library.as_mut().unwrap();
        let first = lib.save_text(None, 1, EntryKind::Credential, "Demo", "", &[])?;
        let second = lib.save_text(None, 1, EntryKind::Credential, "Demo", "", &[])?;
        app.reload()?;
        assert!(app.unique_credential("Demo").is_none());
        app.library.as_mut().unwrap().trash_entries(&[first])?;
        app.reload()?;
        assert_eq!(app.unique_credential("Demo").unwrap().id, second);
        Ok(())
    }

    fn press(key: egui::Key, modifiers: egui::Modifiers) -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]
    }

    #[test]
    fn quick_jump_reuses_search_row_and_escape_preserves_catalog() -> Result<()> {
        let (_dir, mut app) = test_app()?;
        let ctx = egui::Context::default();
        appearance::configure(&ctx);
        let lang = app.lang();
        let position = |labels: Vec<(String, egui::Pos2)>, key| {
            labels
                .iter()
                .find(|(text, _)| text == i18n::tr(lang, key))
                .unwrap()
                .1
        };
        let search = position(catalog_frame(&mut app, &ctx, vec![]), "catalog.search_hint");
        app.query = "existing".into();
        app.switch_scope(Scope::Favorites);
        let quick = position(
            catalog_frame(&mut app, &ctx, press(egui::Key::K, egui::Modifiers::CTRL)),
            "palette.hint",
        );
        assert!((quick.y - search.y).abs() < 1.);
        assert!((215.0..600.0).contains(&quick.x));
        catalog_frame(&mut app, &ctx, vec![egui::Event::Text("new".into())]);
        assert_eq!(app.palette.as_ref().unwrap().query, "new");
        catalog_frame(
            &mut app,
            &ctx,
            press(egui::Key::Escape, egui::Modifiers::NONE),
        );
        assert!(app.palette.is_none());
        assert_eq!(app.query, "existing");
        assert_eq!(app.scope, Scope::Favorites);
        Ok(())
    }

    #[test]
    fn recent_tracks_open_and_quick_copy_without_editing() -> Result<()> {
        let (_dir, mut app) = test_app()?;
        let ctx = egui::Context::default();
        let lib = app.library.as_mut().unwrap();
        let first = lib.save_text(None, 1, EntryKind::Note, "One", "first", &[])?;
        let second = lib.save_text(None, 1, EntryKind::Note, "Two", "second", &[])?;
        lib.save_text(None, 1, EntryKind::Note, "Three", "unseen", &[])?;
        app.reload()?;
        app.select_entry(first, false);
        catalog_frame(&mut app, &ctx, press(egui::Key::K, egui::Modifiers::CTRL));
        app.palette.as_mut().unwrap().query = "Two".into();
        catalog_frame(
            &mut app,
            &ctx,
            press(egui::Key::Enter, egui::Modifiers::SHIFT),
        );
        assert!(app.palette.is_none());
        assert_eq!(app.selected, Some(first));
        app.reload()?;
        app.switch_scope(Scope::Recent);
        app.refresh_catalog();
        let ids = app
            .catalog_view
            .rows
            .iter()
            .map(|&i| app.entries[i].id)
            .collect::<Vec<_>>();
        assert_eq!(ids, [second, first]);
        Ok(())
    }

    #[test]
    fn quick_jump_in_compact_mode_returns_to_unsaved_editor() -> Result<()> {
        let (_dir, mut app) = test_app()?;
        let ctx = egui::Context::default();
        appearance::configure(&ctx);
        app.new_draft(EntryKind::Note);
        app.draft.as_mut().unwrap().body = "unsaved".into();
        let frame = |app: &mut App, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(740., 500.),
                )),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ctx| app.show(ctx))
                .drop_without_applying_deltas();
        };
        frame(&mut app, vec![]);
        frame(&mut app, press(egui::Key::K, egui::Modifiers::CTRL));
        frame(&mut app, vec![egui::Event::Text("find".into())]);
        assert_eq!(app.palette.as_ref().unwrap().query, "find");
        frame(&mut app, press(egui::Key::Escape, egui::Modifiers::NONE));
        assert!(app.palette.is_none());
        assert_eq!(app.draft.as_ref().unwrap().body, "unsaved");
        Ok(())
    }

    #[test]
    fn closing_waits_for_a_pending_keyring_write() -> Result<()> {
        let (_dir, mut app) = test_app()?;
        let (sender, receiver) = mpsc::channel();
        app.secret_jobs.push(SecretTask::SaveCredential(receiver));
        assert!(!app.can_close());
        sender.send(Ok(())).unwrap();
        app.poll_secret(&egui::Context::default());
        assert!(app.can_close());
        Ok(())
    }

    #[test]
    fn credential_panel_keeps_catalog_width_across_frames() -> Result<()> {
        let (_dir, mut app) = test_app()?;
        let ctx = egui::Context::default();
        appearance::configure(&ctx);
        let id = app.library.as_mut().unwrap().save_text(
            None,
            1,
            EntryKind::Credential,
            "Test",
            "",
            &[],
        )?;
        app.reload()?;
        app.select_entry(id, false);
        for lang in [LangPreference::Ru, LangPreference::En] {
            app.lang_pref = lang;
            let edit = i18n::tr(app.lang(), "details.edit");
            let mut edit_x = || {
                catalog_frame(&mut app, &ctx, vec![])
                    .into_iter()
                    .find(|(text, _)| text == edit)
                    .unwrap()
                    .1
                    .x
            };
            let first = edit_x();
            for _ in 0..6 {
                assert!((first - edit_x()).abs() < 1.);
            }
        }
        Ok(())
    }
    #[test]
    fn visual_editor_changes_selection_saves_and_switches_modes() -> Result<()> {
        let (_dir, mut app) = test_app()?;
        let ctx = egui::Context::default();
        appearance::configure(&ctx);
        app.new_draft(EntryKind::Note);
        let draft = app.draft.as_mut().unwrap();
        draft.title = "Doc".into();
        draft.body = "Пример текста".into();
        app.workspace.focus = true;
        let locate = |app: &mut App, key: &str| {
            let labels = catalog_frame(app, &ctx, vec![]);
            labels
                .iter()
                .find(|(t, _)| t == key)
                .unwrap_or_else(|| panic!("{key} {labels:?}"))
                .1
        };
        let pos = locate(&mut app, "Пример текста");
        click(&mut app, &ctx, pos);
        catalog_frame(
            &mut app,
            &ctx,
            press(egui::Key::A, egui::Modifiers::COMMAND),
        );
        let button = locate(&mut app, "B");
        click(&mut app, &ctx, button);
        assert!(
            app.draft
                .as_ref()
                .unwrap()
                .body
                .contains("<strong>Пример текста</strong>"),
            "{:?}",
            app.draft.as_ref().unwrap().body
        );
        let button = locate(&mut app, "Markdown");
        click(&mut app, &ctx, button);
        locate(&mut app, "<strong>Пример текста</strong>");
        catalog_frame(&mut app, &ctx, press(egui::Key::S, egui::Modifiers::CTRL));
        assert!(app.draft.is_none());
        let target = app.selected.unwrap();
        assert_eq!(
            app.library
                .as_ref()
                .unwrap()
                .full_entry_text(target)?
                .unwrap(),
            "<strong>Пример текста</strong>"
        );
        locate(&mut app, "Пример текста");
        Ok(())
    }

    #[test]
    fn section_palette_applies_a_swatch_and_keeps_the_save_button_visible() -> Result<()> {
        let (_dir, mut app) = test_app()?;
        app.lang_pref = LangPreference::Ru;
        let ctx = egui::Context::default();
        appearance::configure(&ctx);
        let id = app
            .library
            .as_mut()
            .unwrap()
            .add_section("Сетевое оборудование")?;
        app.reload()?;
        app.switch_scope(Scope::Section(id));
        let labels = catalog_frame(&mut app, &ctx, vec![]);
        let rename = labels
            .iter()
            .find(|(t, _)| t == "Переименовать раздел")
            .unwrap()
            .1;
        click(&mut app, &ctx, rename);
        let frame = frame_shapes(&ctx, egui::RawInput::default(), |ctx| app.show(ctx));
        let swatches = frame
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Circle(c)
                    if c.radius == 10. && c.fill != egui::Color32::TRANSPARENT =>
                {
                    Some(c.center)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(swatches.len(), 10);
        let save = frame
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == "Переименовать" => {
                    let rect = t.visual_bounding_rect();
                    assert!(s.clip_rect.contains_rect(rect));
                    Some(rect.center())
                }
                _ => None,
            })
            .unwrap();
        click(&mut app, &ctx, swatches[4]);
        assert_eq!(app.workspace.edit.color, 4);
        click(&mut app, &ctx, save);
        assert!(app.panel.is_none());
        assert_eq!(app.workspace.sections[&id].color, 4);
        Ok(())
    }

    #[test]
    fn sidebar_wraps_and_can_be_widened_with_the_pointer() -> Result<()> {
        let (_dir, mut app) = test_app()?;
        let ctx = egui::Context::default();
        appearance::configure(&ctx);
        app.sidebar_width = 200.;
        let name = "Искусственный интеллект";
        let lib = app.library.as_mut().unwrap();
        let id = lib.add_section(name)?;
        lib.add_section("Docker")?;
        app.reload()?;
        let positions = |app: &mut App| {
            let frame = frame_shapes(
                &ctx,
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1020., 680.),
                    )),
                    ..Default::default()
                },
                |ctx| app.show(ctx),
            );
            let bounds = |title: &str| {
                frame
                    .iter()
                    .find_map(|s| {
                        let egui::Shape::Text(t) = &s.shape else {
                            return None;
                        };
                        if t.galley.job.text != title || t.pos.x > app.sidebar_width {
                            return None;
                        }
                        assert!(!t.galley.elided);
                        Some((t.galley.rows.len(), t.visual_bounding_rect()))
                    })
                    .unwrap()
            };
            let (lines, long) = bounds(name);
            let (_, short) = bounds("Docker");
            assert!((long.left() - short.left()).abs() < 2.);
            assert!(long.bottom() < short.top());
            (lines, long.center())
        };
        let (lines, pos) = positions(&mut app);
        assert!(lines >= 2);
        click(&mut app, &ctx, pos);
        assert_eq!(app.scope, Scope::Section(id));
        let from = egui::pos2(app.sidebar_width, 340.);
        let to = egui::pos2(360., 340.);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        catalog_frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(from), press(from, true)],
        );
        for p in [from.lerp(to, 0.5), to] {
            catalog_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(p)]);
        }
        catalog_frame(&mut app, &ctx, vec![press(to, false)]);
        assert!(
            (app.sidebar_width - to.x).abs() < 2.,
            "{}",
            app.sidebar_width
        );
        assert_eq!(positions(&mut app).0, 1);
        Ok(())
    }

    #[test]
    fn drag_catalog_row_to_section() -> Result<()> {
        let (_dir, mut app) = test_app()?;
        let ctx = egui::Context::default();
        appearance::configure(&ctx);
        let lib = app.library.as_mut().unwrap();
        let section = lib.add_section("Destination")?;
        let entry = lib.save_text(None, 1, EntryKind::Note, "Drag me", "content", &[])?;
        app.reload()?;
        let labels = catalog_frame(&mut app, &ctx, vec![]);
        let point = |name: &str| labels.iter().find(|(s, _)| s == name).unwrap().1;
        let (from, to) = (point("Drag me"), point("Destination"));
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        catalog_frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(from), button(from, true)],
        );
        for pos in [from.lerp(to, 0.5), to] {
            catalog_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        }
        catalog_frame(&mut app, &ctx, vec![button(to, false)]);
        assert_eq!(app.scope, Scope::Section(section));
        assert_eq!(
            app.entries[app.entry_index(entry).unwrap()].section,
            section
        );
        Ok(())
    }

    #[test]
    fn mixed_blocks_render_in_theme_and_focus_modes() -> Result<()> {
        let (_dir, mut app) = test_app()?;
        let ctx = egui::Context::default();
        appearance::configure(&ctx);
        app.new_draft(EntryKind::Note);
        let d = app.draft.as_mut().unwrap();
        d.title = "Mix".into();
        d.body="# Title\n**bold** and <u>underline</u>\n- [x] check\n| a | b |\n|---|---|\n|1|2|\n```rs\nfn main() {}\n```".into();
        for focus in [false, true] {
            app.workspace.focus = focus;
            for lang in [LangPreference::En, LangPreference::Ru] {
                app.lang_pref = lang;
                let labels = catalog_frame(&mut app, &ctx, vec![]);
                assert!(labels.iter().any(|(t, _)| t == "Markdown"));
            }
        }
        catalog_frame(&mut app, &ctx, press(egui::Key::S, egui::Modifiers::CTRL));
        let labels = catalog_frame(&mut app, &ctx, vec![]);
        assert!(
            labels.iter().any(|(t, _)| t == "Копировать код"),
            "{labels:?}"
        );
        Ok(())
    }

    #[test]
    fn only_one_editor_can_own_a_draft_and_its_images() -> Result<()> {
        let (dir, mut a) = test_app()?;
        let mut b = App::default();
        b.load(dir.path())?;
        a.new_draft(EntryKind::Note);
        let draft = a.draft.as_mut().unwrap();
        draft.body = "in progress".into();
        draft.dirty_since = Some(Instant::now());
        assert!(a.flush_draft_now());
        let lib = a.library.as_ref().unwrap();
        lib.db.execute(
            "INSERT INTO note_images(slot,data) VALUES('new/text',x'01')",
            [],
        )?;
        b.new_draft(EntryKind::Prompt);
        assert!(b.draft.is_none());
        assert!(b
            .library
            .as_mut()
            .unwrap()
            .save_text(None, 1, EntryKind::Prompt, "other", "", &[])
            .is_err());
        assert_eq!(lib.draft("new/text")?.unwrap().body, "in progress");
        assert!(lib
            .db
            .prepare("SELECT 1 FROM note_images WHERE slot='new/text'")?
            .exists([])?);
        drop(a);
        b.new_draft(EntryKind::Prompt);
        assert_eq!(b.draft.unwrap().body, "in progress");
        Ok(())
    }

    #[test]
    fn unreadable_entry_clears_previous_details_and_actions() -> Result<()> {
        let (_d, mut app) = test_app()?;
        let lib = app.library.as_mut().unwrap();
        let x = lib.save_text(None, 1, EntryKind::Note, "saved", "one", &[])?;
        let y = lib.save_text(None, 1, EntryKind::Note, "broken", "two", &[])?;
        lib.db
            .execute("UPDATE entries SET fields='{' WHERE id=?", [y])?;
        app.reload()?;
        app.select_entry(x, false);
        assert_eq!(app.selected_detail.as_ref().unwrap().summary.id, x);
        app.rendered_markdown = "stale".into();
        app.select_entry(y, false);
        assert!(app.selected.is_none() && app.selected_detail.is_none());
        assert!(app.rendered_markdown.is_empty() && !app.status.is_empty());
        Ok(())
    }

    #[test]
    fn daily_backup_retries_failed_jobs_and_ignores_manual_checks() -> Result<()> {
        let (_d, mut app) = test_app()?;
        use crate::collections::BackupJob;
        let mut finish = |day: Option<i64>, success| {
            let (tx, rx) = mpsc::channel();
            app.export_job = Some(rx);
            app.manager.backup = Some(day.map_or(BackupJob::Check, BackupJob::Daily));
            tx.send(if success {
                Ok("ok".into())
            } else {
                Err(anyhow::anyhow!("offline"))
            })
            .unwrap();
            app.poll_export();
            (app.manager.checked, app.manager.retry_at)
        };
        let (checked, retry) = finish(Some(20), false);
        assert_eq!(checked, None);
        assert!(retry.is_some_and(|t| t > Instant::now()));
        assert_eq!(finish(None, true), (None, retry));
        assert_eq!(finish(Some(20), true), (Some(20), None));
        Ok(())
    }

    #[test]
    fn delayed_bulk_refresh_cannot_recreate_or_overwrite_a_replacement() -> Result<()> {
        let (_d, mut app) = test_app()?;
        let lib = app.library.as_mut().unwrap();
        let source = "https://example.test/api/v1/workflows/abc";
        let value = serde_json::json!({"nodes":[]});
        let (id, _) = lib.snapshot(1, EntryKind::Workflow, source, "test", &value)?;
        let token = lib.entry_detail(id)?.unwrap().summary.token;
        lib.trash_entries(&[id])?;
        lib.purge_trash(&[id])?;
        let reply = || Snapshot {
            kind: Resource::Workflow,
            source: source.into(),
            title: "late".into(),
            value: value.clone(),
        };
        let (tx, rx) = mpsc::channel();
        app.bulk_refresh_job = Some(BulkRefreshJob {
            updates: rx,
            done: 0,
            total: 1,
            updated: 0,
            failed: 0,
            errors: vec![],
        });
        tx.send(BulkUpdate::Item {
            token: token.clone(),
            section: 1,
            title: "test".into(),
            result: Ok(reply()),
        })
        .unwrap();
        app.poll_bulk_refresh();
        let lib = app.library.as_mut().unwrap();
        assert!(lib.entry_summaries()?.is_empty());
        let (replacement, _) =
            lib.snapshot(1, EntryKind::Workflow, source, "replacement", &value)?;
        assert!(lib.apply_download(1, &reply(), Some(&token)).is_err());
        assert_eq!(
            lib.entry_detail(replacement)?.unwrap().summary.title,
            "replacement"
        );
        Ok(())
    }
}
