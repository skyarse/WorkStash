mod app;
mod appearance;
mod catalog;
mod desktop;
mod i18n;
mod import;
mod joplin;
mod library;
mod model;
mod panel;
mod prompt;
mod remote;
mod table;
mod ui;

use app::App;
use eframe::egui;

fn main() -> eframe::Result {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180., 760.])
            .with_min_inner_size([740., 500.])
            .with_app_id("io.github.skyarse.WorkStash"),
        ..Default::default()
    };
    eframe::run_native(
        "WorkStash",
        options,
        Box::new(|cc| {
            appearance::configure(&cc.egui_ctx);
            Ok(Box::new(App::new(&cc.egui_ctx)))
        }),
    )
}
