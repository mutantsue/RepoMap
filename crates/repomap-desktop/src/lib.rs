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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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

/// Views captured by [`screenshots`], with their file names.
const SHOTS: [(app::View, &str); 5] = [
    (app::View::Overview, "overview"),
    (app::View::Flow, "flow"),
    (app::View::Impact, "impact"),
    (app::View::Health, "health"),
    (app::View::Context, "context"),
];

/// Frames to draw after a view goes idle before it is captured, so that
/// queries started by the view finish and layouts settle.
const SETTLE_FRAMES: u32 = 30;

/// Opens the real window, indexes `project` (when given) and shows its
/// architecture graph, then closes. Returns whether every step finished:
/// release checks use it to verify that the interface starts on a platform.
pub fn smoke_test(engine: Engine, project: Option<PathBuf>) -> eframe::Result<bool> {
    run_scripted(engine, project, None)
}

/// Like [`smoke_test`], then selects `focus` (a qualified name; the first
/// function or method when omitted) and saves a PNG of each main view into
/// `dir`. Used to regenerate the screenshots in the documentation.
pub fn screenshots(
    engine: Engine,
    project: PathBuf,
    dir: PathBuf,
    focus: Option<String>,
) -> eframe::Result<bool> {
    run_scripted(engine, Some(project), Some(Shots { dir, focus }))
}

struct Shots {
    dir: PathBuf,
    focus: Option<String>,
}

fn run_scripted(
    engine: Engine,
    project: Option<PathBuf>,
    shots: Option<Shots>,
) -> eframe::Result<bool> {
    let settings_path = engine.dirs().config_dir().join(settings::FILE_NAME);
    let queries = Engine::with_dirs(engine.dirs().clone());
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
                engine: queries,
                project: project.is_some(),
                shots,
                stage: Stage::Opening,
                started: Instant::now(),
                frames: 0,
                pending: Arc::new(Mutex::new(None)),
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
    /// Waiting for view `n` of [`SHOTS`] to settle.
    Shooting(usize),
    /// A screenshot of view `n` was requested.
    Capturing(usize),
}

type Capture = Arc<Mutex<Option<Arc<egui::ColorImage>>>>;

struct Smoke {
    app: app::App,
    engine: Engine,
    project: bool,
    shots: Option<Shots>,
    stage: Stage,
    started: Instant,
    frames: u32,
    pending: Capture,
    passed: Arc<AtomicBool>,
}

impl Smoke {
    fn finish(&mut self, ctx: &egui::Context, passed: bool) {
        self.passed.store(passed, Ordering::SeqCst);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Selects the focus symbol for the views that need a selection.
    fn select_focus(&mut self) -> bool {
        let Some(root) = self.app.project().map(|p| p.root.clone()) else {
            return false;
        };
        let focus = self.shots.as_ref().and_then(|s| s.focus.clone());
        let Ok(outline) = self.engine.outline(&root) else {
            return false;
        };
        let found = outline.files.iter().find_map(|file| {
            file.symbols
                .iter()
                .find(|entry| match &focus {
                    Some(name) => &entry.qualified_name == name,
                    None => matches!(entry.symbol_kind.as_str(), "function" | "method"),
                })
                .map(|entry| (file, entry))
        });
        let Some((file, entry)) = found else {
            return false;
        };
        self.app.selection = Some(app::Selection {
            kind: entry.symbol_kind.clone(),
            label: entry.name.clone(),
            path: Some(file.path.clone()),
            line: entry.line,
            end_line: entry.end_line,
            qualified_name: Some(entry.qualified_name.clone()),
            entity: Some(entry.entity),
        });
        true
    }

    fn save_shot(&self, index: usize, image: &egui::ColorImage) -> bool {
        let Some(shots) = &self.shots else {
            return false;
        };
        let [width, height] = image.resolution();
        let bytes: Vec<u8> = image
            .pixels()
            .iter()
            .flat_map(|c| c.to_srgba_unmultiplied())
            .collect();
        let Some(buffer) = image::RgbaImage::from_raw(width as u32, height as u32, bytes) else {
            return false;
        };
        let path = shots.dir.join(format!("{}.png", SHOTS[index].1));
        std::fs::create_dir_all(&shots.dir).is_ok() && buffer.save(path).is_ok()
    }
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
                if !indexed {
                    self.finish(&ctx, false);
                } else if self.shots.is_none() {
                    self.finish(&ctx, true);
                } else if self.select_focus() {
                    self.app.set_view(SHOTS[0].0);
                    self.stage = Stage::Shooting(0);
                    self.frames = 0;
                } else {
                    self.finish(&ctx, false);
                }
            }
            Stage::Shooting(n) if idle && self.frames > SETTLE_FRAMES => {
                let pending = Arc::clone(&self.pending);
                let waker = ctx.clone();
                ctx.request_screenshot(move |image| {
                    *pending.lock().expect("not poisoned") = Some(image);
                    waker.request_repaint();
                });
                self.stage = Stage::Capturing(n);
            }
            Stage::Capturing(n) => {
                let image = self.pending.lock().expect("not poisoned").take();
                if let Some(image) = image {
                    if !self.save_shot(n, &image) {
                        self.finish(&ctx, false);
                    } else if n + 1 < SHOTS.len() {
                        self.app.set_view(SHOTS[n + 1].0);
                        self.stage = Stage::Shooting(n + 1);
                        self.frames = 0;
                    } else {
                        self.finish(&ctx, true);
                    }
                }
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
