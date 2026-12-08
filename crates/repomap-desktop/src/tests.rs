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
    harness.press(View::History.shortcut());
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
    let root = repomap_core::paths::canonical_root(project_dir.path()).unwrap();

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

    harness.press(View::History.shortcut());
    assert_eq!(harness.app.view(), View::History);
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
        // Keyboard zoom belongs to egui.
        for zoom in [
            egui::gui_zoom::kb_shortcuts::ZOOM_IN,
            egui::gui_zoom::kb_shortcuts::ZOOM_IN_SECONDARY,
            egui::gui_zoom::kb_shortcuts::ZOOM_OUT,
            egui::gui_zoom::kb_shortcuts::ZOOM_RESET,
        ] {
            assert_ne!(*shortcut, zoom);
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

fn git(root: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn select_symbol(harness: &mut Harness, path: &str, name: &str) {
    let outline = harness
        .app
        .engine
        .outline(&harness.app.project().unwrap().root)
        .unwrap();
    let (file, entry) = outline
        .files
        .iter()
        .filter(|file| file.path == path)
        .find_map(|file| {
            file.symbols
                .iter()
                .find(|entry| entry.name == name)
                .map(|entry| (file, entry))
        })
        .expect("symbol in outline");
    harness.app.selection = Some(app::Selection {
        kind: entry.symbol_kind.clone(),
        label: entry.name.clone(),
        path: Some(file.path.clone()),
        line: entry.line,
        end_line: entry.end_line,
        qualified_name: Some(entry.qualified_name.clone()),
        entity: Some(entry.entity),
    });
}

#[test]
fn history_changes_flow_impact_and_context_views() {
    let mut harness = Harness::new();
    let project = tempfile::tempdir().unwrap();
    let root = repomap_core::paths::canonical_root(project.path()).unwrap();
    sample_project(&root);
    git(&root, &["init", "-q"]);
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "first"]);
    harness.app.open_project(root.clone());
    harness.settle();
    harness.app.index_project();
    harness.settle();

    // History lists the commit, analyzed by the snapshot just made.
    harness.app.set_view(View::History);
    harness.settle();
    let commits = harness.app.history.commits.clone().expect("commits loaded");
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].summary, "first");
    assert_eq!(harness.app.history.rows.len(), 1);

    // Change the working tree: a new function called from `load`.
    fs::write(
        root.join("pkg/core.py"),
        "def load(path):\n    return parse(clean(path))\n\n\ndef clean(path):\n    return path\n\n\ndef parse(path):\n    return path.strip()\n",
    )
    .unwrap();

    // Compare HEAD with the working tree; the working tree is analyzed.
    harness.app.compare.base = "HEAD".to_owned();
    harness.app.compare.target = "WORKTREE".to_owned();
    harness.app.run_diff();
    assert_eq!(harness.app.view(), View::Changes);
    harness.settle();
    let report = harness.app.changes.report.clone().expect("diff report");
    let diff = &report.diffs[0].diff;
    assert!(report.diffs[0].to.analyzed_now);
    assert!(
        diff.symbols
            .iter()
            .any(|s| s.qualified_name.ends_with("clean")
                && s.change == repomap_engine::Change::Added)
    );
    // The new snapshot shows up in History after the background refresh.
    harness.settle();
    assert_eq!(harness.app.project().unwrap().snapshots.len(), 2);

    // Changes can be marked on the graph.
    harness.app.changes.on_graph = true;
    harness.app.update_graph_marks();
    assert_eq!(
        harness.app.architecture.canvas.marks.get("pkg/core.py"),
        Some(&crate::graph::ChangeMark::Changed)
    );
    harness.app.set_view(View::Architecture);
    harness.settle();

    // Flow of `load` shows the new callee; comparing marks it as added.
    select_symbol(&mut harness, "pkg/core.py", "load");
    harness.app.set_view(View::Flow);
    harness.app.flow.compare = true;
    harness.settle();
    let flow = harness.app.flow.report.clone().expect("flow report");
    assert!(flow.edges.iter().any(|e| e.target_name.ends_with("clean")));
    let flow_diff = harness.app.flow.diff.clone().expect("flow diff");
    assert!(
        flow_diff
            .added_edges
            .iter()
            .any(|e| e.target_name.ends_with("clean"))
    );
    let marks = crate::views::flow::FlowMarks::of(&flow_diff);
    assert!(
        marks
            .edges
            .values()
            .any(|m| *m == crate::graph::ChangeMark::Added)
    );

    // Impact of `parse` reaches `load` directly and `main` indirectly.
    select_symbol(&mut harness, "pkg/core.py", "parse");
    harness.app.set_view(View::Impact);
    harness.settle();
    let impact = harness.app.impact.report.clone().expect("impact report");
    let names: Vec<&str> = impact
        .direct
        .iter()
        .chain(&impact.indirect)
        .map(|entry| entry.entity.name.as_str())
        .collect();
    assert!(names.contains(&"load"), "{names:?}");
    assert!(names.contains(&"main"), "{names:?}");

    // The context view previews first, then builds and renders on request.
    harness.app.set_view(View::Context);
    harness.settle();
    let preview = harness.app.context.bundle.clone().expect("preview");
    assert!(preview.preview);
    assert!(!preview.sections.is_empty());
    let full = crate::views::context::ContextKey {
        preview: false,
        ..harness.app.context.key.clone().unwrap()
    };
    harness.app.request_context(full);
    harness.settle();
    let bundle = harness.app.context.bundle.clone().expect("bundle");
    assert!(!bundle.preview);
    // Rendering happened on the frame after the bundle arrived.
    assert!(harness.app.context.rendered.contains("parse"));
    // The built bundle stays until the settings change.
    harness.frame(Vec::new());
    assert!(!harness.app.context.bundle.as_ref().unwrap().preview);

    // Lineage of the selected symbol loads in History.
    let entity = harness.app.selection.as_ref().unwrap().symbol().unwrap();
    harness.app.show_history(entity);
    harness.settle();
    let lineage = harness.app.history.lineage.clone().expect("lineage");
    assert_eq!(lineage.entity, entity);
    assert!(!lineage.entries.is_empty());

    // Every new view renders without a selection, too.
    harness.app.selection = None;
    for view in [
        View::Changes,
        View::History,
        View::Flow,
        View::Impact,
        View::Context,
    ] {
        harness.app.set_view(view);
        harness.frame(Vec::new());
    }
}

#[test]
fn watching_updates_the_project_after_edits() {
    let mut harness = Harness::new();
    let project = tempfile::tempdir().unwrap();
    let root = repomap_core::paths::canonical_root(project.path()).unwrap();
    sample_project(&root);
    fs::write(
        root.join("repomap.toml"),
        "[watch]\ndebounce_ms = 50\nmax_wait_ms = 500\n",
    )
    .unwrap();
    harness.app.open_project(root.clone());
    harness.settle();
    harness.app.index_project();
    harness.settle();
    let before = harness.app.project().unwrap().snapshots.len();

    harness.app.set_watching(true);
    assert!(harness.app.watching());
    assert!(harness.app.settings().watch, "the choice is remembered");
    // The watcher is not busy work: settling returns while it runs.
    harness.settle();
    assert!(harness.app.watching());
    // Edits count once the watcher has subscribed to file events.
    let deadline = Instant::now() + Duration::from_secs(30);
    while !harness.app.watcher.as_ref().unwrap().started {
        assert!(Instant::now() < deadline, "the watcher did not start");
        thread::sleep(Duration::from_millis(20));
        harness.frame(Vec::new());
    }
    assert!(harness.app.watch_status().starts_with("on since"));

    fs::write(
        root.join("pkg/core.py"),
        "def load(path):\n    return parse(path)\n\n\ndef parse(path):\n    return path\n",
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while harness.app.project().unwrap().snapshots.len() == before {
        assert!(Instant::now() < deadline, "no automatic update");
        thread::sleep(Duration::from_millis(20));
        harness.frame(Vec::new());
    }
    harness.settle();
    assert_eq!(harness.app.project().unwrap().snapshots.len(), before + 1);

    // Esc cancels busy work, not the watcher.
    harness.press(app::CANCEL);
    assert!(harness.app.watching());

    harness.app.set_watching(false);
    assert!(!harness.app.watching());
    assert!(!harness.app.settings().watch);
    harness.settle();
}

#[test]
fn code_health_and_git_views() {
    let mut harness = Harness::new();
    let project = tempfile::tempdir().unwrap();
    let root = repomap_core::paths::canonical_root(project.path()).unwrap();
    sample_project(&root);
    git(&root, &["init", "-q"]);
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "first"]);
    fs::write(
        root.join("pkg/core.py"),
        "def load(path):\n    if path and path.strip():\n        for part in path:\n            if part:\n                return parse(part)\n    return parse(path)\n\n\ndef parse(path):\n    return path.strip()\n",
    )
    .unwrap();
    git(&root, &["commit", "-q", "-am", "second"]);
    harness.app.open_project(root.clone());
    harness.settle();
    harness.app.index_project();
    harness.settle();

    harness.press(View::Health.shortcut());
    assert_eq!(harness.app.view(), View::Health);
    harness.settle();
    let report = harness.app.health.report.clone().expect("metrics loaded");
    assert_eq!(report.summary.functions, 3);
    let rows = crate::views::health::visible_functions(&harness.app.health, &report);
    assert_eq!(rows[0].qualified_name, "load");
    assert_eq!(rows[0].complexity, 5);

    // Narrow the scope and filter.
    harness.app.health.scope = "pkg".to_owned();
    harness.settle();
    let report = harness.app.health.report.clone().expect("scoped metrics");
    assert_eq!(report.scope.as_deref(), Some("pkg"));
    assert_eq!(report.summary.functions, 2);
    harness.app.health.filter = "parse".to_owned();
    let rows = crate::views::health::visible_functions(&harness.app.health, &report);
    assert_eq!(rows.len(), 1);

    // The Git view shares the report: core.py changed in both commits.
    harness.press(View::Git.shortcut());
    assert_eq!(harness.app.view(), View::Git);
    harness.settle();
    let report = harness.app.health.report.clone().unwrap();
    assert_eq!(report.history.as_ref().unwrap().commits, 2);
    assert_eq!(report.hotspots[0].path, "pkg/core.py");
    assert_eq!(report.hotspots[0].changes, 2);

    // Compare with the first commit, which is analyzed on demand.
    harness.app.git.compare = "HEAD~1".to_owned();
    harness.app.run_metrics_compare();
    harness.settle();
    let compared = harness.app.git.comparison.clone().expect("comparison");
    let comparison = compared.comparison.as_ref().unwrap();
    assert!(comparison.base.analyzed_now);
    assert_eq!(comparison.functions[0].qualified_name, "load");
    assert_eq!(comparison.functions[0].complexity_change(), 4);
    harness.settle();
    assert_eq!(harness.app.project().unwrap().snapshots.len(), 2);
}

#[test]
fn exports_and_opens_in_editor() {
    let (mut harness, project) = indexed_harness();
    let out = tempfile::tempdir().unwrap();
    harness.press(View::Architecture.shortcut());
    harness.settle();
    assert!(harness.app.architecture.model.is_some());

    // The export window opens on the graph.
    harness.press(app::EXPORT);
    assert!(harness.app.export.open);
    assert_eq!(harness.app.export.kind, crate::export::ExportKind::Graph);

    // Graph documents match the engine's exporter.
    harness.app.export.target =
        crate::export::ExportTarget::Document(repomap_engine::ExportFormat::Mermaid);
    let mermaid = out.path().join("graph.mmd");
    harness.app.export_to(mermaid.clone());
    let text = fs::read_to_string(&mermaid).unwrap();
    let model = harness.app.architecture.model.clone().unwrap();
    assert_eq!(
        text,
        repomap_engine::export::graph(&model.view, repomap_engine::ExportFormat::Mermaid)
    );
    harness.app.export.target = crate::export::ExportTarget::Svg;
    let svg = out.path().join("graph.svg");
    harness.app.export_to(svg.clone());
    assert!(fs::read_to_string(&svg).unwrap().contains("<svg"));

    // Tables are written by a background task.
    harness.app.export.kind = crate::export::ExportKind::Functions;
    harness.app.export.target =
        crate::export::ExportTarget::Document(repomap_engine::ExportFormat::Csv);
    let csv = out.path().join("functions.csv");
    harness.app.export_to(csv.clone());
    harness.settle();
    let table = fs::read_to_string(&csv).unwrap();
    assert!(table.starts_with("path,line,function,"), "{table}");
    assert!(table.contains("pkg/core.py,1,load,function"), "{table}");
    assert!(
        harness
            .app
            .notice
            .as_ref()
            .unwrap()
            .text
            .contains("Exported")
    );

    // Opening in the editor uses the editor from Settings.
    harness.app.editor_dry_run = true;
    harness.app.settings.editor = "code".to_owned();
    harness.app.open_in_editor("pkg/core.py", Some(5));
    let launch = harness.app.last_launch.clone().expect("planned launch");
    assert_eq!(launch.program, "code");
    assert_eq!(launch.args[0], "--goto");
    assert!(launch.args[1].ends_with(":5:1"), "{:?}", launch.args);
    harness.app.open_in_editor("../outside.py", None);
    assert!(harness.app.notice.as_ref().unwrap().error);
    drop(project);
}
