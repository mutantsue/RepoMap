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

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui;
use repomap_engine::Engine;

fn options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RepoMap")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 500.0]),
        ..Default::default()
    }
}

/// Opens the main window and runs until it closes.
pub fn run(engine: Engine) -> eframe::Result {
    let settings_path = engine.dirs().config_dir().join(settings::FILE_NAME);
    eframe::run_native(
        "RepoMap",
        options(),
        Box::new(move |cc| Ok(Box::new(app::App::new(&cc.egui_ctx, engine, settings_path)))),
    )
}

/// How long a smoke test may take before it counts as failed.
const SMOKE_TIMEOUT: Duration = Duration::from_secs(120);

/// Opens the real window, indexes `project` (when given) and shows its
/// architecture graph, then closes. Returns whether every step finished:
/// release checks use it to verify that the interface starts on a platform.
pub fn smoke_test(engine: Engine, project: Option<PathBuf>) -> eframe::Result<bool> {
    let settings_path = engine.dirs().config_dir().join(settings::FILE_NAME);
    let passed = Arc::new(AtomicBool::new(false));
    let result = Arc::clone(&passed);
    eframe::run_native(
        "RepoMap",
        options(),
        Box::new(move |cc| {
            let mut app = app::App::new(&cc.egui_ctx, engine, settings_path);
            if let Some(root) = project.clone() {
                app.open_project(root);
            }
            Ok(Box::new(Smoke {
                app,
                project: project.is_some(),
                stage: Stage::Opening,
                started: Instant::now(),
                frames: 0,
                passed: result,
            }))
        }),
    )?;
    Ok(passed.load(Ordering::SeqCst))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Opening,
    Indexing,
    Showing,
}

struct Smoke {
    app: app::App,
    project: bool,
    stage: Stage,
    started: Instant,
    frames: u32,
    passed: Arc<AtomicBool>,
}

impl eframe::App for Smoke {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        eframe::App::ui(&mut self.app, ui, frame);
        self.frames += 1;
        let ctx = ui.ctx().clone();
        let idle = !self.app.busy();
        match self.stage {
            Stage::Opening if idle => {
                if self.project {
                    self.app.index_project();
                    self.stage = Stage::Indexing;
                } else {
                    self.stage = Stage::Showing;
                }
            }
            Stage::Indexing if idle => {
                self.app.set_view(app::View::Architecture);
                self.stage = Stage::Showing;
                self.frames = 0;
            }
            Stage::Showing if idle && self.frames > 10 => {
                let indexed =
                    !self.project || self.app.project().is_some_and(|p| !p.snapshots.is_empty());
                self.passed.store(indexed, Ordering::SeqCst);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            _ => {}
        }
        if self.started.elapsed() > SMOKE_TIMEOUT {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(15));
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        eframe::App::on_exit(&mut self.app, gl);
    }
}

#[cfg(test)]
mod tests;
