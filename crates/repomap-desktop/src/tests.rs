//! Headless interface tests: frames are rendered with `egui::Context::run_ui`
//! and no window, and engine work runs against temporary directories.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use repomap_core::AppDirs;
use repomap_engine::Engine;

use crate::app::{self, App, View};
use crate::settings::{self, Settings, Theme};

struct Harness {
    ctx: egui::Context,
    app: App,
    settings_path: PathBuf,
    _dirs: tempfile::TempDir,
}

impl Harness {
    fn new() -> Self {
        let dirs = tempfile::tempdir().unwrap();
        let engine = Engine::with_dirs(AppDirs::new(
            dirs.path().join("data"),
            dirs.path().join("config"),
        ));
        let settings_path = dirs.path().join("config").join(settings::FILE_NAME);
        let ctx = egui::Context::default();
        let app = App::new(&ctx, engine, settings_path.clone());
        Self {
            ctx,
            app,
            settings_path,
            _dirs: dirs,
        }
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let app = &mut self.app;
        self.ctx
            .run_ui(input, |ui| app.show(ui))
            .drop_without_applying_deltas();
    }

    fn press(&mut self, shortcut: egui::KeyboardShortcut) {
        let mut modifiers = shortcut.modifiers;
        if modifiers.command {
            modifiers.ctrl = true;
        }
        self.frame(vec![egui::Event::Key {
            key: shortcut.logical_key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]);
    }

    fn settle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(60);
        self.frame(Vec::new());
        while self.app.busy() {
            assert!(Instant::now() < deadline, "background task did not finish");
            thread::sleep(Duration::from_millis(10));
            self.frame(Vec::new());
        }
        // One more frame renders the result.
        self.frame(Vec::new());
    }
}

fn sample_project(root: &Path) {
    fs::create_dir_all(root.join("pkg")).unwrap();
    fs::write(root.join("pkg/__init__.py"), "").unwrap();
    fs::write(
        root.join("pkg/core.py"),
        "def load(path):\n    return parse(path)\n\n\ndef parse(path):\n    return path.strip()\n",
    )
    .unwrap();
    fs::write(
        root.join("main.py"),
        "from pkg.core import load\n\n\ndef main():\n    return load('x')\n",
    )
    .unwrap();
}

#[test]
fn welcome_screen_renders_and_shortcuts_toggle_state() {
    let mut harness = Harness::new();
    harness.frame(Vec::new());
    assert!(harness.app.project().is_none());
    assert!(harness.app.settings().show_inspector);

    harness.press(app::INSPECTOR);
    assert!(!harness.app.settings().show_inspector);
    // Settings are written once no pointer button is held.
    harness.frame(Vec::new());
    assert!(!Settings::load(&harness.settings_path).show_inspector);

    // View shortcuts need an open project.
    harness.press(View::Snapshots.shortcut());
    assert_eq!(harness.app.view(), View::Overview);

    // Help and settings windows render without a project.
    harness.press(app::HELP);
    harness.press(app::SETTINGS);
    harness.frame(Vec::new());
}

#[test]
fn opens_indexes_and_browses_a_project() {
    let mut harness = Harness::new();
    let project_dir = tempfile::tempdir().unwrap();
    sample_project(project_dir.path());
    let root = project_dir.path().canonicalize().unwrap();

    harness.app.open_project(project_dir.path().to_path_buf());
    assert!(harness.app.busy());
    harness.settle();
    let project = harness.app.project().expect("project opened");
    assert_eq!(project.root, root);
    assert!(!project.info.indexed);
    assert!(project.snapshots.is_empty());

    harness.press(app::INDEX);
    assert!(harness.app.busy(), "F5 starts indexing");
    harness.settle();
    let project = harness.app.project().unwrap();
    assert!(project.info.indexed);
    assert_eq!(project.snapshots.len(), 1);
    let report = project.last_report.as_ref().expect("index report kept");
    assert_eq!(report.files, 3);
    let snapshot = project.snapshots[0].id;
    let notice = harness.app.notice().expect("completion notice");
    assert!(!notice.error);
    assert!(notice.text.contains(&format!("#{snapshot}")));

    harness.press(View::Snapshots.shortcut());
    assert_eq!(harness.app.view(), View::Snapshots);
    harness.app.toggle_pin(snapshot);
    harness.settle();
    let project = harness.app.project().unwrap();
    assert!(project.snapshots[0].pinned);
    assert!(project.last_report.is_some(), "pinning keeps the report");

    // An unchanged project updates incrementally to a new snapshot.
    harness.app.index_project();
    harness.settle();
    let project = harness.app.project().unwrap();
    assert_eq!(project.snapshots.len(), 2);
    assert!(project.snapshots[0].id > project.snapshots[1].id);

    let saved = Settings::load(&harness.settings_path);
    assert_eq!(saved.recent, std::slice::from_ref(&root));

    harness.press(app::CLOSE);
    assert!(harness.app.project().is_none());
    harness.frame(Vec::new());
}

#[test]
fn failures_are_reported_without_touching_recent_projects() {
    let mut harness = Harness::new();
    let missing = harness._dirs.path().join("does-not-exist");
    harness.app.open_project(missing);
    harness.settle();
    assert!(harness.app.project().is_none());
    let notice = harness.app.notice().expect("error notice");
    assert!(notice.error);
    assert!(harness.app.settings().recent.is_empty());
}

#[test]
fn appearance_follows_settings() {
    let dirs = tempfile::tempdir().unwrap();
    let settings_path = dirs.path().join(settings::FILE_NAME);
    Settings {
        theme: Theme::Dark,
        scale: 1.5,
        ..Settings::default()
    }
    .save(&settings_path)
    .unwrap();
    let ctx = egui::Context::default();
    let engine = Engine::with_dirs(AppDirs::new(dirs.path().join("data"), dirs.path()));
    let mut app = App::new(&ctx, engine, settings_path);
    ctx.run_ui(egui::RawInput::default(), |ui| app.show(ui))
        .drop_without_applying_deltas();
    assert_eq!(ctx.zoom_factor(), 1.5);
    assert_eq!(
        ctx.options(|options| options.theme_preference),
        egui::ThemePreference::Dark
    );
    assert_eq!(app.settings().scale, 1.5);
}

#[test]
fn every_shortcut_is_distinct() {
    let shortcuts = app::shortcuts();
    for (index, (_, shortcut)) in shortcuts.iter().enumerate() {
        for (_, other) in &shortcuts[index + 1..] {
            assert_ne!(shortcut, other);
        }
    }
}
