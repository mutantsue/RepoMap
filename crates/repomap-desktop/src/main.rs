//! The `repomap-desktop` native application.
//!
//! The desktop app renders results from `repomap-engine` and runs engine tasks
//! in the background. It contains presentation logic only. This initial shell
//! verifies that the native toolchain (windowing and OpenGL) builds on every
//! supported platform; the full interface arrives in milestone v0.5.

// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RepoMap")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 500.0]),
        ..Default::default()
    };
    eframe::run_native("RepoMap", options, Box::new(|_cc| Ok(Box::new(RepoMapApp))))
}

/// Root application state.
struct RepoMapApp;

impl eframe::App for RepoMapApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() / 3.0);
                ui.heading("RepoMap");
                ui.label(format!("Version {}", repomap_core::VERSION));
                ui.add_space(8.0);
                ui.label("The desktop interface is under development. Use the `repomap` CLI.");
            });
        });
    }
}
