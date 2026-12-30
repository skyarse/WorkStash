//! Optional Linux desktop services live longer than any one eframe window.
use crate::{
    app::{config_file, write_atomic},
    i18n::msg,
};
use anyhow::{ensure, Context, Result};
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use eframe::egui;
use futures_lite::{future, StreamExt};
use ksni::blocking::TrayMethods;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    thread,
};

const QUICK: &str = "quick-search";

pub enum Action {
    Open,
    Search(Option<String>),
    Quit,
    Offline,
    Bound(u64, String),
    Failed(u64, String),
}

#[derive(Clone)]
struct Wake {
    sender: mpsc::Sender<Action>,
    window: Arc<Mutex<Option<egui::Context>>>,
}

impl Wake {
    fn send(&self, event: Action) {
        let _ = self.sender.send(event);
        let ctx = self.window.lock().unwrap().clone();
        if let Some(ctx) = ctx {
            ctx.request_repaint();
        }
    }
}

struct Tray(Wake);

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "io.github.skyarse.WorkStash".into()
    }
    fn title(&self) -> String {
        "WorkStash".into()
    }
    fn icon_name(&self) -> String {
        "folder-documents".into()
    }
    fn activate(&mut self, _: i32, _: i32) {
        self.0.send(Action::Open);
    }
    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        self.0.send(Action::Offline);
        false
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: msg("desktop.open").into(),
                activate: Box::new(|tray: &mut Self| tray.0.send(Action::Open)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: msg("palette.hint").into(),
                activate: Box::new(|tray: &mut Self| tray.0.send(Action::Search(None))),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: msg("desktop.quit").into(),
                activate: Box::new(|tray: &mut Self| tray.0.send(Action::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Preferences {
    tray: bool,
    shortcut: bool,
}

pub struct Launcher {
    wake: Wake,
    inbox: mpsc::Receiver<Action>,
    tray: Option<ksni::blocking::Handle<Tray>>,
    stop: Option<async_channel::Sender<()>>,
    generation: u64,
    binding: String,
    pub quit: bool,
    pub error: Option<String>,
    autostart: bool,
}

fn prefs_path() -> Result<PathBuf> {
    Ok(config_file()
        .context(msg("error.config"))?
        .with_file_name("desktop.json"))
}

pub(crate) fn is_valid_flatpak_id(id: &str) -> bool {
    !id.is_empty()
        && id.contains('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

pub(crate) fn flatpak_app_id() -> Option<String> {
    if !Path::new("/.flatpak-info").is_file() {
        return None;
    }
    std::env::var("FLATPAK_ID")
        .ok()
        .filter(|id| is_valid_flatpak_id(id))
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

pub(crate) fn host_xdg_config_home() -> Option<PathBuf> {
    if flatpak_app_id().is_some() {
        if let Some(home) = home_dir() {
            return Some(home.join(".config"));
        }
    }
    config_file().and_then(|file| file.parent().and_then(Path::parent).map(Path::to_path_buf))
}

pub(crate) fn host_xdg_data_home() -> Option<PathBuf> {
    if flatpak_app_id().is_some() {
        if let Some(home) = home_dir() {
            return Some(home.join(".local/share"));
        }
    }
    crate::collections::default_dir()
        .ok()
        .and_then(|dir| dir.parent().map(Path::to_path_buf))
}

fn startup_path() -> Result<PathBuf> {
    Ok(host_xdg_config_home()
        .context(msg("error.config"))?
        .join("autostart/io.github.skyarse.WorkStash.desktop"))
}

pub(crate) fn flatpak_desktop_entry(app_id: &str) -> Result<String> {
    ensure!(is_valid_flatpak_id(app_id), msg("error.path_encoding"));
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=WorkStash\nIcon={app_id}\nExec=flatpak run {app_id}\nTerminal=false\nX-WorkStash-Autostart=true\n"
    ))
}

pub fn desktop_entry(path: &Path) -> Result<String> {
    ensure!(path.is_absolute(), msg("error.path_encoding"));
    let path = path.to_str().context(msg("error.path_encoding"))?;
    ensure!(
        !path.chars().any(char::is_control),
        msg("error.path_encoding")
    );
    // Desktop Entry string escaping is applied before Exec argument quoting.
    let mut quoted = String::new();
    for c in path.chars() {
        match c {
            '%' => quoted.push_str("%%"),
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '$' | '`' => {
                quoted.push_str(r"\\");
                quoted.push(c);
            }
            _ => quoted.push(c),
        }
    }
    // GIO checks the executable name before expanding doubled percent signs.
    let prefix = if path.contains('%') { "env -- " } else { "" };
    Ok(format!("[Desktop Entry]\nType=Application\nName=WorkStash\nExec={prefix}\"{quoted}\"\nTerminal=false\nX-WorkStash-Autostart=true\n"))
}

fn set_autostart(enabled: bool) -> Result<()> {
    let path = startup_path()?;
    if enabled {
        ensure!(!path.try_exists()?, msg("desktop.external"));
        let entry = if let Some(app_id) = flatpak_app_id() {
            flatpak_desktop_entry(&app_id)?
        } else {
            let exe = match std::env::var_os("APPIMAGE") {
                Some(path) => PathBuf::from(path),
                None => std::env::current_exe()?,
            };
            ensure!(exe.is_file(), msg("error.file"));
            desktop_entry(&exe)?
        };
        write_atomic(&path, entry.as_bytes())?;
    } else if path.exists() {
        ensure!(
            fs::read_to_string(&path)?
                .lines()
                .any(|line| line == "X-WorkStash-Autostart=true"),
            msg("desktop.external")
        );
        fs::remove_file(path)?;
    }
    Ok(())
}

impl Launcher {
    pub fn new() -> Self {
        let (sender, inbox) = mpsc::channel();
        let wake = Wake {
            sender,
            window: Default::default(),
        };
        let mut this = Self {
            wake,
            inbox,
            tray: None,
            stop: None,
            generation: 0,
            binding: String::new(),
            quit: false,
            error: None,
            autostart: startup_path().is_ok_and(|p| p.is_file()),
        };
        if let Some(prefs) = prefs_path()
            .ok()
            .and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice::<Preferences>(&bytes).ok())
        {
            if prefs.tray {
                this.set_tray(true);
            }
            if prefs.shortcut {
                this.set_shortcut(true);
            }
        }
        this
    }

    fn save(&mut self) {
        let prefs = Preferences {
            tray: self.tray.is_some(),
            shortcut: self.stop.is_some(),
        };
        if let Err(e) =
            prefs_path().and_then(|path| write_atomic(&path, &serde_json::to_vec(&prefs)?))
        {
            self.error = Some(e.to_string());
        }
    }

    fn set_tray(&mut self, enabled: bool) {
        if enabled {
            match Tray(self.wake.clone()).spawn() {
                Ok(handle) => self.tray = Some(handle),
                Err(err) => self.error = Some(format!("{} {err}", msg("desktop.no_tray"))),
            }
        } else if let Some(handle) = self.tray.take() {
            handle.shutdown().wait();
        }
    }

    fn set_shortcut(&mut self, enabled: bool) {
        self.generation += 1;
        self.stop.take();
        self.binding.clear();
        if !enabled {
            return;
        }
        let (stop, rx) = async_channel::bounded(1);
        self.stop = Some(stop);
        let wake = self.wake.clone();
        let generation = self.generation;
        thread::spawn(move || {
            if let Err(e) = pollster::block_on(shortcuts(&wake, generation, rx)) {
                wake.send(Action::Failed(
                    generation,
                    format!("{} {e}", msg("desktop.no_shortcut")),
                ));
            }
        });
    }

    pub fn settings(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        let mut tray = self.tray.is_some();
        if ui.checkbox(&mut tray, msg("desktop.tray")).changed() {
            self.set_tray(tray);
            self.save();
        }
        let mut shortcut = self.stop.is_some();
        if ui
            .checkbox(&mut shortcut, msg("desktop.shortcut"))
            .changed()
        {
            self.set_shortcut(shortcut);
            self.save();
        }
        if shortcut {
            ui.weak(if self.binding.is_empty() {
                msg("desktop.pending")
            } else {
                &self.binding
            });
        }
        let mut startup = self.autostart;
        if ui.checkbox(&mut startup, msg("desktop.startup")).changed() {
            match set_autostart(startup) {
                Ok(()) => self.autostart = startup,
                Err(err) => self.error = Some(err.to_string()),
            }
        }
    }

    pub fn attach(&self, ctx: &egui::Context) {
        *self.wake.window.lock().unwrap() = Some(ctx.clone());
    }

    pub fn next(&mut self, wait: bool) -> Option<Action> {
        let mut background = wait.then(crate::schedule::Tray::load).flatten();
        loop {
            if wait && (self.quit || self.tray.as_ref().is_none_or(|t| t.is_closed())) {
                return None;
            }
            let command = if wait {
                *self.wake.window.lock().unwrap() = None;
                if let Some(bg) = &mut background {
                    match self.inbox.recv_timeout(std::time::Duration::from_secs(60)) {
                        Ok(a) => a,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
                        Err(_) => {
                            bg.tick();
                            continue;
                        }
                    }
                } else {
                    self.inbox.recv().ok()?
                }
            } else {
                self.inbox.try_recv().ok()?
            };
            match command {
                Action::Bound(g, description) if g == self.generation => {
                    self.binding = description;
                    self.save();
                }
                Action::Failed(g, error) if g == self.generation => {
                    self.stop = None;
                    self.error = Some(error);
                    self.save();
                }
                Action::Bound(..) | Action::Failed(..) => {}
                Action::Offline => {
                    self.tray = None;
                    self.error = Some(msg("desktop.no_tray").into());
                    return Some(Action::Open);
                }
                other => return Some(other),
            }
        }
    }
}

async fn shortcuts(wake: &Wake, generation: u64, stop: async_channel::Receiver<()>) -> Result<()> {
    let portal = GlobalShortcuts::new().await?;
    let session = portal.create_session().await?;
    let run = async {
        let session_id = serde_json::to_value(&session)?;
        let mut activated = portal.receive_activated().await?;
        let mut closed = session.receive_closed().await?;
        let list = portal.list_shortcuts(&session).await?.response()?;
        let existing = list.shortcuts().iter().find(|s| s.id() == QUICK);
        let binding = if let Some(s) = existing {
            s.trigger_description().to_owned()
        } else {
            let shortcut =
                NewShortcut::new(QUICK, msg("desktop.search")).preferred_trigger("CTRL+ALT+space");
            let bound = portal
                .bind_shortcuts(&session, &[shortcut], None)
                .await?
                .response()?;
            bound
                .shortcuts()
                .iter()
                .find(|s| s.id() == QUICK)
                .context(msg("desktop.no_shortcut"))?
                .trigger_description()
                .to_owned()
        };
        ensure!(!binding.is_empty(), msg("desktop.no_shortcut"));
        wake.send(Action::Bound(generation, binding));
        while let Some(event) = future::race(activated.next(), async {
            closed.next().await;
            None
        })
        .await
        {
            if event.shortcut_id() == QUICK
                && session_id.as_str() == Some(event.session_handle().as_str())
            {
                let token = event
                    .options()
                    .get("activation_token")
                    .and_then(|v| <&str>::try_from(v).ok())
                    .map(str::to_owned);
                wake.send(Action::Search(token));
            }
        }
        anyhow::bail!(msg("desktop.no_shortcut"))
    };
    let result = future::race(run, async {
        let _ = stop.recv().await;
        Ok(())
    })
    .await;
    let _ = session.close().await;
    result
}

// Winit's focus_window is a no-op on Wayland. Only the compositor may grant focus.
pub fn activate(frame: &eframe::Frame, token: String) -> Result<()> {
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    use wayland_client::{
        backend::{Backend, ObjectId},
        globals::{registry_queue_init, GlobalListContents},
        protocol::{wl_registry, wl_surface::WlSurface},
        Connection, Dispatch, Proxy, QueueHandle,
    };
    use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
    struct State;
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    wayland_client::delegate_noop!(State: ignore XdgActivationV1);
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(window)) = (
        frame.display_handle()?.as_raw(),
        frame.window_handle()?.as_raw(),
    ) else {
        return Ok(());
    };
    // SAFETY: eframe owns both handles for this frame. No proxy or backend escapes the call.
    let (backend, surface_id) = unsafe {
        (
            Backend::from_foreign_display(display.display.as_ptr().cast()),
            ObjectId::from_ptr(WlSurface::interface(), window.surface.as_ptr().cast())?,
        )
    };
    let conn = Connection::from_backend(backend);
    let surface = WlSurface::from_id(&conn, surface_id)?;
    let (globals, queue) = registry_queue_init::<State>(&conn)?;
    let activation: XdgActivationV1 = globals.bind(&queue.handle(), 1..=1, ())?;
    activation.activate(token, &surface);
    activation.destroy();
    conn.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn startup_exec_is_a_single_absolute_argument() {
        let text =
            super::desktop_entry(std::path::Path::new("/home/test/My 100% AppImage")).unwrap();
        assert!(text.contains("Exec=env -- \"/home/test/My 100%% AppImage\"\n"));
        let plain = super::desktop_entry(std::path::Path::new("/home/test/My AppImage")).unwrap();
        assert!(plain.contains("Exec=\"/home/test/My AppImage\"\n"));
        assert!(super::desktop_entry(std::path::Path::new("/home/test/a\nExec=b")).is_err());
    }

    #[test]
    fn flatpak_startup_entry_uses_flatpak_run() {
        let text = super::flatpak_desktop_entry("io.github.skyarse.WorkStash").unwrap();
        assert!(text.contains("Exec=flatpak run io.github.skyarse.WorkStash\n"));
        assert!(text.contains("Icon=io.github.skyarse.WorkStash\n"));
        assert!(super::flatpak_desktop_entry("bad id").is_err());
    }
}
