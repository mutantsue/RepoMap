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
use crate::views::search::SearchResults;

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

fn indexed_harness() -> (Harness, tempfile::TempDir) {
    let mut harness = Harness::new();
    let project_dir = tempfile::tempdir().unwrap();
    sample_project(project_dir.path());
    harness.app.open_project(project_dir.path().to_path_buf());
    harness.settle();
    harness.app.index_project();
    harness.settle();
    assert!(harness.app.project().unwrap().info.indexed);
    (harness, project_dir)
}

#[test]
fn search_symbols_and_code_views() {
    let (mut harness, _project) = indexed_harness();

    harness.press(app::FIND);
    assert_eq!(harness.app.view(), View::Search);
    harness.app.search.text = "parse".to_owned();
    harness.app.search_now();
    harness.settle();
    let Some(SearchResults::Names(report)) = &harness.app.search.results else {
        panic!("name results expected");
    };
    assert!(report.results.iter().any(|result| result.name == "parse"));
    // Keyboard: Down selects the first row, Enter opens it in the code view.
    harness.frame(vec![key(egui::Key::ArrowDown)]);
    assert!(harness.app.selection().is_some());

    harness.app.search.code = true;
    harness.app.search.text = "strip".to_owned();
    harness.app.search_now();
    harness.settle();
    let Some(SearchResults::Code(report)) = &harness.app.search.results else {
        panic!("code results expected");
    };
    assert_eq!(report.matches.len(), 1);
    assert_eq!(report.matches[0].path, "pkg/core.py");

    harness.press(View::Symbols.shortcut());
    harness.settle();
    let outline = harness.app.symbols.outline.clone().expect("outline loaded");
    assert_eq!(outline.files.len(), 3);
    harness.app.symbols.filter = "load".to_owned();
    harness.frame(Vec::new());

    harness
        .app
        .open_code("pkg/core.py".to_owned(), Some(4), Some(5));
    assert_eq!(harness.app.view(), View::Code);
    harness.settle();
    assert_eq!(harness.app.code.lines.len(), 6);
    assert_eq!(harness.app.code.line, Some(4));
}

#[test]
fn architecture_drills_down_to_symbols() {
    let (mut harness, _project) = indexed_harness();
    harness.press(View::Architecture.shortcut());
    harness.settle();
    let model = harness
        .app
        .architecture
        .model
        .clone()
        .expect("package graph");
    assert_eq!(model.view.level, repomap_engine::GraphLevel::Package);
    let ids: Vec<_> = model
        .view
        .nodes
        .iter()
        .map(|node| node.id.as_str())
        .collect();
    assert_eq!(ids, [".", "pkg"]);
    assert!(
        model
            .view
            .edges
            .iter()
            .any(|edge| edge.source == "." && edge.target == "pkg")
    );

    // Drill into `pkg`: its modules, then its files, then a file's symbols.
    harness.app.drill(model.find("pkg").unwrap());
    harness.settle();
    let modules = harness.app.architecture.model.clone().unwrap();
    assert_eq!(modules.view.level, repomap_engine::GraphLevel::Module);
    harness.app.drill(modules.find("pkg").unwrap());
    harness.settle();
    let files = harness.app.architecture.model.clone().unwrap();
    assert_eq!(files.view.level, repomap_engine::GraphLevel::File);
    harness.app.drill(files.find("pkg/core.py").unwrap());
    harness.settle();
    let symbols = harness.app.architecture.model.clone().unwrap();
    assert_eq!(symbols.view.level, repomap_engine::GraphLevel::Symbol);
    let load = symbols.find("pkg/core.py#load").expect("symbol node");
    assert!(
        symbols
            .view
            .edges
            .iter()
            .any(|edge| edge.source == "pkg/core.py#load" && edge.target == "pkg/core.py#parse")
    );

    // Drilling into a symbol opens its source.
    harness.app.drill(load);
    assert_eq!(harness.app.view(), View::Code);
    harness.settle();
    assert_eq!(harness.app.code.line, Some(1));

    // Back returns to the file level, served from the cache.
    harness.app.set_view(View::Architecture);
    assert!(harness.app.architecture.back());
    harness.frame(Vec::new());
    assert!(!harness.app.busy(), "cached level needs no query");
    assert_eq!(
        harness.app.architecture.model.as_ref().unwrap().view.level,
        repomap_engine::GraphLevel::File
    );

    // A new snapshot reloads the graph where the user was.
    harness.app.index_project();
    harness.settle();
    let reloaded = harness.app.architecture.model.clone().unwrap();
    assert_eq!(reloaded.view.level, repomap_engine::GraphLevel::File);
    assert_ne!(reloaded.view.snapshot, files.view.snapshot);
}

fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}
