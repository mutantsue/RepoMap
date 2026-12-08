//! Native desktop application for RepoMap.
//!
//! The desktop app renders results from `repomap-engine` and runs engine work
//! on background threads. It contains presentation logic only: every
//! analysis goes through the same engine API as the CLI.

pub mod app;
pub mod display;
pub mod export;
pub mod graph;
pub mod settings;
pub mod tasks;
pub mod views;
pub mod watching;

use eframe::egui;
use repomap_engine::Engine;

/// Opens the main window and runs until it closes.
pub fn run(engine: Engine) -> eframe::Result {
    let settings_path = engine.dirs().config_dir().join(settings::FILE_NAME);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RepoMap")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 500.0]),
        ..Default::default()
    };
    eframe::run_native(
        "RepoMap",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(&cc.egui_ctx, engine, settings_path)))),
    )
}

#[cfg(test)]
mod tests;
