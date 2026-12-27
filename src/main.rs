mod app;
mod appearance;
mod backups;
mod catalog;
mod collections;
mod desk;
mod desktop;
mod equipment;
mod flow;
mod github;
mod i18n;
mod import;
mod joplin;
mod kde;
mod keyring;
mod launcher;
mod library;
mod model;
mod node_diff;
mod notebook;
mod panel;
mod projects;
mod prompt;
mod remote;
mod runner;
mod schedule;
mod skills;
mod smart;
mod table;
mod ui;
mod vault;
mod workspace;

use app::App;
use eframe::egui;

fn main() -> eframe::Result {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--version")) {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    i18n::set_message_language(i18n::LangPreference::load_default().resolve());
    let launcher = std::rc::Rc::new(std::cell::RefCell::new(launcher::Launcher::new()));
    let mut capture = kde::Capture::from_args();
    let mut launch = launcher::Action::Open;
    loop {
        let service = launcher.clone();
        let initial = std::mem::take(&mut capture);
        let compact = !matches!(initial, kde::Capture::None);
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size(if compact { [760., 540.] } else { [1180., 760.] })
                .with_min_inner_size([740., 500.])
                .with_app_id("io.github.skyarse.WorkStash"),
            ..Default::default()
        };
        eframe::run_native(
            "WorkStash",
            options,
            Box::new(move |cc| {
                appearance::configure(&cc.egui_ctx);
                let mut app = App::new(&cc.egui_ctx);
                service.borrow().attach(&cc.egui_ctx);
                app.launcher = Some(service);
                app.capture = initial;
                app.launch_action = Some(launch);
                Ok(Box::new(app))
            }),
        )?;
        // A closed window consumes no render loop and holds no keyring input in the tray.
        match launcher.borrow_mut().next(true) {
            None | Some(launcher::Action::Quit) => return Ok(()),
            Some(action) => launch = action,
        };
    }
}
