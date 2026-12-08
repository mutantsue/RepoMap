//! Application shell: layout, project management, and keyboard handling.
//!
//! The window is split into a menu bar, a navigator on the left, the main
//! view in the centre, an inspector on the right, and a task bar at the
//! bottom. All engine work runs on the [`TaskQueue`]; the interface thread
//! only renders results.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};
use repomap_engine::project::ProjectInfo;
use repomap_engine::{
    CommitEntry, ContextBundle, DiffReport, Engine, ErrorKind, FlowDiffReport, FlowReport,
    HistoryReport, ImpactReport, IndexReport, MetricsReport, OutlineReport, Progress,
    SnapshotEntry, SourceFile, Target,
};

use crate::display;
use crate::export::ExportState;
use crate::graph::GraphModel;
use crate::settings::{SCALE_RANGE, Settings, Theme};
use crate::tasks::{Outcome, TaskContext, TaskId, TaskQueue, TaskState, Waker};
use crate::views::architecture::{ArchitectureState, GraphKey};
use crate::views::changes::ChangesState;
use crate::views::code::CodeState;
use crate::views::context::{ContextKey, ContextState};
use crate::views::flow::{FlowKey, FlowState};
use crate::views::git::GitState;
use crate::views::health::HealthState;
use crate::views::history::{CompareState, HistoryState};
use crate::views::impact::ImpactState;
use crate::views::search::{SearchResults, SearchState};
use crate::views::symbols::{DirTree, SymbolsState};

/// Opens the folder picker.
pub const OPEN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
/// Indexes or updates the open project.
pub const INDEX: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F5);
/// Closes the open project.
pub const CLOSE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::W);
/// Shows or hides the inspector.
pub const INSPECTOR: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::I);
/// Opens the settings window.
pub const SETTINGS: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Comma);
/// Lists keyboard shortcuts.
pub const HELP: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F1);
/// Focuses the search field.
pub const FIND: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::F);
/// Opens the export window.
pub const EXPORT: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::E);
/// Opens the selection in the external editor.
pub const EDITOR: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::E);
/// Cancels running tasks when no text field has focus.
pub const CANCEL: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::Escape);

/// Main views reachable from the navigator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// Project summary and index status.
    Overview,
    /// Name, path, and code search.
    Search,
    /// Project tree down to declarations.
    Symbols,
    /// Hierarchical dependency graph.
    Architecture,
    /// Source of one file.
    Code,
    /// Differences between two revisions.
    Changes,
    /// Git commits, local snapshots, and symbol lineage.
    History,
    /// Callees and callers of a symbol.
    Flow,
    /// What depends on a file or symbol.
    Impact,
    /// Size, complexity, nesting, and fan-in/out.
    Health,
    /// Change frequency, hotspots, and comparison with other revisions.
    Git,
    /// Context bundles for AI assistants.
    Context,
}

impl View {
    /// Every view, in navigator order.
    pub const ALL: [Self; 12] = [
        Self::Overview,
        Self::Search,
        Self::Symbols,
        Self::Architecture,
        Self::Code,
        Self::Changes,
        Self::History,
        Self::Flow,
        Self::Impact,
        Self::Health,
        Self::Git,
        Self::Context,
    ];

    /// Navigator label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Search => "Search",
            Self::Symbols => "Symbols",
            Self::Architecture => "Architecture",
            Self::Code => "Code",
            Self::Changes => "Changes",
            Self::History => "History",
            Self::Flow => "Flow",
            Self::Impact => "Impact",
            Self::Health => "Code Health",
            Self::Git => "Git",
            Self::Context => "AI Context",
        }
    }

    /// Shortcut that selects the view: Ctrl+1 ... Ctrl+9 for the first
    /// nine, then Ctrl+Shift with a letter (Ctrl+0 resets the zoom).
    pub fn shortcut(self) -> KeyboardShortcut {
        const KEYS: [Key; 9] = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        let index = Self::ALL.iter().position(|view| *view == self).unwrap_or(0);
        if let Some(key) = KEYS.get(index) {
            return KeyboardShortcut::new(Modifiers::COMMAND, *key);
        }
        let letter = match self {
            Self::Health => Key::H,
            Self::Git => Key::G,
            _ => Key::A,
        };
        KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, letter)
    }
}

/// An open project and what the engine knows about it.
#[derive(Debug, Clone)]
pub struct Project {
    /// Canonical project root.
    pub root: PathBuf,
    /// Index status.
    pub info: ProjectInfo,
    /// Complete snapshots, newest first.
    pub snapshots: Vec<SnapshotEntry>,
    /// Report of the last index run in this session.
    pub last_report: Option<IndexReport>,
}

impl Project {
    fn load(engine: &Engine, root: &Path) -> repomap_engine::Result<Self> {
        let info = engine.info(root)?;
        let mut snapshots = if info.indexed {
            engine.snapshots(&info.root, false)?
        } else {
            Vec::new()
        };
        snapshots.sort_by_key(|snapshot| std::cmp::Reverse(snapshot.id));
        Ok(Self {
            root: info.root.clone(),
            info,
            snapshots,
            last_report: None,
        })
    }

    /// Display name: the root's last component.
    pub fn name(&self) -> String {
        display::project_name(&self.root)
    }
}

/// Result of a background task.
pub enum Job {
    /// A project was opened, indexed, or changed.
    Project {
        /// The reloaded project.
        project: Box<Project>,
        /// Message for the notice bar.
        message: Option<String>,
    },
    /// Search results.
    Search(SearchResults),
    /// Symbol outline.
    Outline(Arc<OutlineReport>),
    /// A laid-out graph.
    Graph(GraphKey, Arc<GraphModel>),
    /// A file's text.
    Source(SourceFile),
    /// A project reloaded in the background, keeping the current view.
    Refreshed(Box<Project>),
    /// Git commits.
    Commits(Arc<Vec<CommitEntry>>),
    /// The lineage of an entity.
    Lineage(i64, Arc<HistoryReport>),
    /// A comparison of two revisions.
    Diff(Arc<DiffReport>),
    /// A traced flow.
    Flow(FlowKey, Arc<FlowReport>),
    /// A flow comparison.
    FlowDiff((FlowKey, CompareState), Arc<FlowDiffReport>),
    /// An impact report.
    Impact((Target, u32, bool), Arc<ImpactReport>),
    /// A context bundle or preview.
    Context(ContextKey, Arc<ContextBundle>),
    /// Metrics of the current snapshot for a scope.
    Metrics(String, Arc<MetricsReport>),
    /// Metrics compared with another revision.
    MetricsCompare(Arc<MetricsReport>),
    /// A document was written.
    Exported(PathBuf),
    /// The watcher stopped.
    Watched,
}

/// Interactive queries; a new one of a kind supersedes the previous.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Query {
    /// Name or code search.
    Search,
    /// Symbol outline.
    Outline,
    /// Architecture graph.
    Graph,
    /// File text.
    Source,
    /// Project reload after new snapshots appeared.
    Refresh,
    /// Git commit list.
    Commits,
    /// Symbol lineage.
    Lineage,
    /// Revision comparison.
    Diff,
    /// Flow trace.
    Flow,
    /// Flow comparison.
    FlowDiff,
    /// Impact analysis.
    Impact,
    /// AI context bundle.
    Context,
    /// Code health metrics.
    Metrics,
    /// Code health comparison with another revision.
    MetricsCompare,
    /// Export of a table.
    Export,
}

/// The file, symbol, or graph node the user selected last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// `file`, `package`, `module`, or a declaration kind.
    pub kind: String,
    /// Display name.
    pub label: String,
    /// Project-relative file path, when the selection is in a file.
    pub path: Option<String>,
    /// First line.
    pub line: Option<u32>,
    /// Last line.
    pub end_line: Option<u32>,
    /// Qualified name of a declaration.
    pub qualified_name: Option<String>,
    /// Entity id in the current snapshot, when known.
    pub entity: Option<i64>,
}

impl Selection {
    /// The entity id when the selection is a declaration.
    pub fn symbol(&self) -> Option<i64> {
        match self.kind.as_str() {
            "file" | "module" | "package" | "external" => None,
            _ => self.entity,
        }
    }

    /// The selection as a query target: a file by path, a declaration by
    /// entity id. Modules and packages are not targets.
    pub fn target(&self) -> Option<Target> {
        match (self.kind.as_str(), &self.path, self.symbol()) {
            ("file", Some(path), _) => Some(Target::File(path.clone())),
            (_, _, Some(id)) => Some(Target::Symbol(format!("id:{id}"))),
            _ => None,
        }
    }
}

/// A message shown above the main view until dismissed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// True for errors, false for information.
    pub error: bool,
    /// Message text.
    pub text: String,
}

/// Root application state.
pub struct App {
    pub(crate) engine: Engine,
    pub(crate) settings: Settings,
    pub(crate) settings_path: PathBuf,
    pub(crate) settings_dirty: bool,
    pub(crate) tasks: TaskQueue<Job>,
    pub(crate) waker: Waker,
    pub(crate) pending: Option<TaskId>,
    pub(crate) queries: HashMap<Query, TaskId>,
    pub(crate) project: Option<Project>,
    pub(crate) view: View,
    pub(crate) selection: Option<Selection>,
    pub(crate) selected_snapshot: Option<i64>,
    pub(crate) search: SearchState,
    pub(crate) symbols: SymbolsState,
    pub(crate) architecture: ArchitectureState,
    pub(crate) code: CodeState,
    pub(crate) compare: CompareState,
    pub(crate) history: HistoryState,
    pub(crate) changes: ChangesState,
    pub(crate) flow: FlowState,
    pub(crate) impact: ImpactState,
    pub(crate) health: HealthState,
    pub(crate) git: GitState,
    pub(crate) context: ContextState,
    pub(crate) export: ExportState,
    /// Plan editor commands without starting them (tests).
    pub(crate) editor_dry_run: bool,
    /// The last editor command started.
    pub(crate) last_launch: Option<repomap_engine::Launch>,
    pub(crate) path_input: String,
    pub(crate) picker: Option<Receiver<Option<PathBuf>>>,
    pub(crate) notice: Option<Notice>,
    pub(crate) show_settings: bool,
    pub(crate) show_shortcuts: bool,
    pub(crate) show_about: bool,
    pub(crate) applied_theme: Option<Theme>,
    pub(crate) watcher: Option<crate::watching::Watcher>,
}

impl App {
    /// Creates the application, loading settings from `settings_path`.
    pub fn new(ctx: &egui::Context, engine: Engine, settings_path: PathBuf) -> Self {
        let settings = Settings::load(&settings_path);
        let repaint = ctx.clone();
        let waker: Waker = Arc::new(move || repaint.request_repaint());
        ctx.set_zoom_factor(settings.scale);
        Self {
            engine,
            settings,
            settings_path,
            settings_dirty: false,
            tasks: TaskQueue::new(Arc::clone(&waker)),
            waker,
            pending: None,
            queries: HashMap::new(),
            project: None,
            view: View::Overview,
            selection: None,
            selected_snapshot: None,
            search: SearchState::default(),
            symbols: SymbolsState::default(),
            architecture: ArchitectureState::default(),
            code: CodeState::default(),
            compare: CompareState::default(),
            history: HistoryState::default(),
            changes: ChangesState::default(),
            flow: FlowState::default(),
            impact: ImpactState::default(),
            health: HealthState::default(),
            git: GitState::default(),
            context: ContextState::default(),
            export: ExportState::default(),
            editor_dry_run: false,
            last_launch: None,
            path_input: String::new(),
            picker: None,
            notice: None,
            show_settings: false,
            show_shortcuts: false,
            show_about: false,
            applied_theme: None,
            watcher: None,
        }
    }

    /// The open project, if any.
    pub fn project(&self) -> Option<&Project> {
        self.project.as_ref()
    }

    /// Current settings.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The selected view.
    pub fn view(&self) -> View {
        self.view
    }

    /// The message banner, if any.
    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// The current selection.
    pub fn selection(&self) -> Option<&Selection> {
        self.selection.as_ref()
    }

    /// Selects a view.
    pub fn set_view(&mut self, view: View) {
        self.view = view;
    }

    /// Returns true while any background task is running.
    pub fn busy(&self) -> bool {
        self.pending.is_some() || self.tasks.busy_except(self.watch_task())
    }

    /// Returns true while a query of `kind` is running.
    pub(crate) fn querying(&self, kind: Query) -> bool {
        self.queries.contains_key(&kind)
    }

    /// Runs an interactive query against the open project, superseding any
    /// running query of the same kind.
    pub(crate) fn run_query<F>(&mut self, kind: Query, title: impl Into<String>, work: F)
    where
        F: FnOnce(&Engine, &Path, &TaskContext) -> repomap_engine::Result<Job> + Send + 'static,
    {
        self.start_query(kind, title, true, work);
    }

    /// Like [`App::run_query`], for long work that stays visible in the task
    /// bar (and can be cancelled there).
    pub(crate) fn run_task<F>(&mut self, kind: Query, title: impl Into<String>, work: F)
    where
        F: FnOnce(&Engine, &Path, &TaskContext) -> repomap_engine::Result<Job> + Send + 'static,
    {
        self.start_query(kind, title, false, work);
    }

    fn start_query<F>(&mut self, kind: Query, title: impl Into<String>, quiet: bool, work: F)
    where
        F: FnOnce(&Engine, &Path, &TaskContext) -> repomap_engine::Result<Job> + Send + 'static,
    {
        let Some(project) = &self.project else {
            return;
        };
        if !project.info.indexed {
            return;
        }
        if let Some(previous) = self.queries.remove(&kind) {
            self.tasks.cancel(previous);
        }
        let engine = self.engine.clone();
        let root = project.root.clone();
        let task = move |context: &TaskContext| finish(work(&engine, &root, context));
        let id = if quiet {
            self.tasks.spawn_quiet(title, task)
        } else {
            self.tasks.spawn(title, task)
        };
        self.queries.insert(kind, id);
    }

    /// Reloads the project's status and snapshot list in the background.
    pub(crate) fn refresh_project(&mut self) {
        self.run_query(Query::Refresh, "Reloading project", |engine, root, _| {
            Ok(Job::Refreshed(Box::new(Project::load(engine, root)?)))
        });
    }

    /// Forgets everything derived from the previous snapshot.
    fn reset_views(&mut self) {
        // A comparison names its revisions explicitly; let it finish.
        let keep = [
            Query::Diff,
            Query::FlowDiff,
            Query::MetricsCompare,
            Query::Export,
        ];
        let running: Vec<(Query, TaskId)> = self.queries.drain().collect();
        for (kind, id) in running {
            if keep.contains(&kind) {
                self.queries.insert(kind, id);
            } else {
                self.tasks.cancel(id);
            }
        }
        let search_text = std::mem::take(&mut self.search.text);
        let architecture = std::mem::take(&mut self.architecture);
        self.search = SearchState {
            text: search_text,
            ..SearchState::default()
        };
        if !self.search.text.trim().is_empty() {
            self.search.due = Some(std::time::Instant::now());
        }
        self.symbols = SymbolsState::default();
        // Keep where the user was in the graph; reload its content.
        let marks = Arc::clone(&architecture.canvas.marks);
        self.architecture = architecture.reloaded();
        self.architecture.canvas.marks = marks;
        self.history = HistoryState::default();
        self.flow = std::mem::take(&mut self.flow).reloaded();
        self.impact = std::mem::take(&mut self.impact).reloaded();
        self.health = std::mem::take(&mut self.health).reloaded();
        self.git = std::mem::take(&mut self.git).reloaded();
        self.context = std::mem::take(&mut self.context).reloaded();
        let code_path = self.code.path.take();
        let (line, end_line) = (self.code.line, self.code.end_line);
        self.code = CodeState::default();
        if let Some(path) = code_path {
            let view = self.view;
            self.open_code(path, line, end_line);
            self.view = view;
        }
    }

    /// Opens the project at `root` in the background.
    pub fn open_project(&mut self, root: PathBuf) {
        if self.pending.is_some() {
            return;
        }
        let engine = self.engine.clone();
        let title = format!("Opening {}", display::project_name(&root));
        let id = self.tasks.spawn(title, move |context| {
            context.progress("Reading index", None);
            finish(Project::load(&engine, &root).map(|project| Job::Project {
                project: Box::new(project),
                message: None,
            }))
        });
        self.pending = Some(id);
    }

    /// Indexes the open project, or updates its index when one exists.
    pub fn index_project(&mut self) {
        let Some(project) = &self.project else {
            return;
        };
        if self.pending.is_some() {
            return;
        }
        let engine = self.engine.clone();
        let root = project.root.clone();
        let incremental = project.info.indexed;
        let title = format!(
            "{} {}",
            if incremental { "Updating" } else { "Indexing" },
            project.name()
        );
        let id = self.tasks.spawn(title, move |context| {
            finish(index_job(&engine, &root, incremental, context))
        });
        self.pending = Some(id);
    }

    /// Pins or unpins a snapshot of the open project.
    pub fn toggle_pin(&mut self, snapshot: i64) {
        let Some(project) = &self.project else {
            return;
        };
        let Some(entry) = project.snapshots.iter().find(|entry| entry.id == snapshot) else {
            return;
        };
        if self.pending.is_some() {
            return;
        }
        let engine = self.engine.clone();
        let root = project.root.clone();
        let pin = !entry.pinned;
        let last_report = project.last_report.clone();
        let verb = if pin { "Pinning" } else { "Unpinning" };
        let id = self
            .tasks
            .spawn(format!("{verb} snapshot #{snapshot}"), move |_| {
                finish(engine.set_pinned(&root, snapshot, pin).and_then(|_| {
                    let mut project = Project::load(&engine, &root)?;
                    project.last_report = last_report;
                    Ok(Job::Project {
                        project: Box::new(project),
                        message: None,
                    })
                }))
            });
        self.pending = Some(id);
    }

    /// Closes the open project.
    pub fn close_project(&mut self) {
        if self.pending.is_some() {
            return;
        }
        self.stop_watching();
        self.project = None;
        self.selected_snapshot = None;
        self.selection = None;
        self.view = View::Overview;
        for (_, id) in self.queries.drain() {
            self.tasks.cancel(id);
        }
        self.search = SearchState::default();
        self.symbols = SymbolsState::default();
        self.architecture = ArchitectureState::default();
        self.code = CodeState::default();
        self.compare = CompareState::default();
        self.history = HistoryState::default();
        self.changes = ChangesState::default();
        self.flow = FlowState::default();
        self.impact = ImpactState::default();
        self.health = HealthState::default();
        self.git = GitState::default();
        self.context = ContextState::default();
    }

    /// Asks for a folder with the system dialog, off the interface thread.
    pub fn pick_folder(&mut self) {
        if self.picker.is_some() || self.pending.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let waker = Arc::clone(&self.waker);
        let spawned = thread::Builder::new()
            .name("repomap-folder-picker".to_owned())
            .spawn(move || {
                let picked = rfd::FileDialog::new()
                    .set_title("Open project folder")
                    .pick_folder();
                let _ = sender.send(picked);
                waker();
            });
        match spawned {
            Ok(_) => self.picker = Some(receiver),
            Err(error) => self.error(format!("could not open the folder dialog: {error}")),
        }
    }

    /// Renders one frame.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.apply_appearance(&ctx);
        self.collect_results();
        self.collect_watch();
        self.collect_picker();
        self.handle_shortcuts(&ctx);

        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        egui::Panel::bottom("tasks").show(ui, |ui| self.task_bar(ui));
        let navigator = egui::Panel::left("navigator")
            .resizable(true)
            .default_size(self.settings.navigator_width)
            .size_range(120.0..=600.0)
            .show(ui, |ui| self.navigator(ui));
        let width = navigator.response.rect.width();
        if (width - self.settings.navigator_width).abs() > 0.5 {
            self.settings.navigator_width = width;
            self.settings_dirty = true;
        }
        if self.project.is_some() && self.settings.show_inspector {
            egui::Panel::right("inspector")
                .resizable(true)
                .default_size(280.0)
                .show(ui, |ui| self.inspector(ui));
        }
        egui::CentralPanel::default().show(ui, |ui| {
            self.notice_bar(ui);
            match &self.project {
                None => self.welcome(ui),
                Some(project) if !project.info.indexed && self.view != View::Overview => {
                    ui.heading(self.view.label());
                    ui.label("Index the project first (F5) to explore it.");
                }
                Some(_) => match self.view {
                    View::Overview => self.overview(ui),
                    View::Search => self.search_view(ui),
                    View::Symbols => self.symbols_view(ui),
                    View::Architecture => self.architecture_view(ui),
                    View::Code => self.code_view(ui),
                    View::Changes => self.changes_view(ui),
                    View::History => self.history_view(ui),
                    View::Flow => self.flow_view(ui),
                    View::Impact => self.impact_view(ui),
                    View::Health => self.health_view(ui),
                    View::Git => self.git_view(ui),
                    View::Context => self.context_view(ui),
                },
            }
        });
        self.windows(&ctx);

        if self.tasks.busy_except(self.watch_task()) {
            // Keep spinners moving even when no progress arrives.
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if self.settings_dirty && !ctx.input(|input| input.pointer.any_down()) {
            self.save_settings();
        }
    }

    fn apply_appearance(&mut self, ctx: &egui::Context) {
        if self.applied_theme != Some(self.settings.theme) {
            ctx.set_theme(self.settings.theme.preference());
            self.applied_theme = Some(self.settings.theme);
        }
        // Keyboard zoom (Ctrl + plus / minus / zero) changes the zoom factor
        // directly; remember it.
        let zoom = ctx.zoom_factor();
        if (zoom - self.settings.scale).abs() > f32::EPSILON {
            self.settings.scale = zoom.clamp(SCALE_RANGE.0, SCALE_RANGE.1);
            self.settings_dirty = true;
        }
    }

    fn collect_results(&mut self) {
        for (id, result) in self.tasks.poll() {
            if Some(id) == self.pending {
                self.pending = None;
                match result {
                    Ok(Job::Project { project, message }) => self.apply_project(*project, message),
                    Ok(_) => {}
                    Err(TaskState::Cancelled) => self.info("Cancelled."),
                    Err(TaskState::Failed(message)) => self.error(message),
                    Err(_) => {}
                }
                continue;
            }
            if Some(id) == self.watch_task() {
                self.watcher = None;
                if let Err(TaskState::Failed(message)) = result {
                    self.error(format!("Watching stopped: {message}"));
                }
                continue;
            }
            let Some(kind) = self
                .queries
                .iter()
                .find_map(|(kind, task)| (*task == id).then_some(*kind))
            else {
                continue;
            };
            self.queries.remove(&kind);
            match result {
                Ok(Job::Search(results)) => {
                    self.search.results = Some(results);
                    self.search.cursor = None;
                }
                Ok(Job::Outline(outline)) => {
                    self.symbols.tree = Some(DirTree::build(&outline));
                    self.symbols.outline = Some(outline);
                }
                Ok(Job::Graph(key, model)) => {
                    self.architecture.requested = None;
                    self.show_graph(key, model);
                }
                Ok(Job::Source(file)) => {
                    if self.code.path.as_deref() == Some(file.path.as_str()) {
                        self.code.set(file);
                    }
                }
                Ok(Job::Refreshed(project)) => {
                    let mut project = *project;
                    if let Some(current) = &self.project {
                        project.last_report = current.last_report.clone();
                    }
                    let notice = self.notice.take();
                    self.apply_project(project, None);
                    self.notice = notice;
                }
                Ok(Job::Commits(commits)) => self.history.set_commits(commits),
                Ok(Job::Lineage(entity, report)) => {
                    if self.history.lineage_for == Some(entity) {
                        self.history.lineage = Some(report);
                    }
                }
                Ok(Job::Diff(report)) => self.apply_diff(report),
                Ok(Job::Flow(key, report)) => {
                    if self.flow.key.as_ref() == Some(&key) {
                        self.flow.report = Some(report);
                    }
                }
                Ok(Job::FlowDiff(key, report)) => {
                    if self.flow.diff_key.as_ref() == Some(&key) {
                        self.flow.diff = Some(report);
                    }
                }
                Ok(Job::Impact(key, report)) => {
                    if self.impact.key.as_ref() == Some(&key) {
                        self.impact.report = Some(report);
                    }
                }
                Ok(Job::Context(key, bundle)) => {
                    if self.context.key.as_ref() == Some(&key) {
                        self.context.bundle = Some(bundle);
                    }
                }
                Ok(Job::Metrics(key, report)) => {
                    if self.health.key.as_ref() == Some(&key) {
                        self.health.report = Some(report);
                    }
                }
                Ok(Job::MetricsCompare(report)) => self.apply_metrics_compare(report),
                Ok(Job::Exported(path)) => self.info(format!("Exported to {}", path.display())),
                Ok(Job::Project { .. } | Job::Watched) | Err(TaskState::Cancelled) => {}
                Err(TaskState::Failed(message)) => {
                    match kind {
                        Query::Graph => self.architecture.requested = None,
                        Query::Source => self.code.path = None,
                        Query::Commits => self.history.set_commits(Arc::new(Vec::new())),
                        _ => {}
                    }
                    self.error(message);
                }
                Err(_) => {}
            }
        }
    }

    fn apply_project(&mut self, project: Project, message: Option<String>) {
        let root = project.root.clone();
        let latest = |project: &Project| project.info.latest_snapshot.as_ref().map(|s| s.id);
        let same_root = self
            .project
            .as_ref()
            .is_some_and(|current| current.root == root);
        let changed = self
            .project
            .as_ref()
            .is_none_or(|current| latest(current) != latest(&project));
        if !same_root {
            self.selected_snapshot = None;
            self.selection = None;
            self.view = View::Overview;
        }
        self.project = Some(project);
        if !same_root || changed {
            self.reset_views();
        }
        if self.settings.watch {
            self.start_watching();
        } else if !same_root {
            self.stop_watching();
        }
        self.settings.remember(&root);
        self.settings_dirty = true;
        self.notice = message.map(|text| Notice { error: false, text });
    }

    fn collect_picker(&mut self) {
        let Some(receiver) = &self.picker else {
            return;
        };
        match receiver.try_recv() {
            Ok(picked) => {
                self.picker = None;
                if let Some(root) = picked {
                    self.open_project(root);
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.picker = None;
                self.error("The folder dialog closed unexpectedly. Type a path instead.");
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let typing = ctx.memory(|memory| memory.focused().is_some());
        let pressed =
            |shortcut: &KeyboardShortcut| ctx.input_mut(|input| input.consume_shortcut(shortcut));
        if pressed(&OPEN) {
            self.pick_folder();
        }
        if pressed(&INDEX) {
            self.index_project();
        }
        if pressed(&CLOSE) {
            self.close_project();
        }
        if pressed(&INSPECTOR) {
            self.settings.show_inspector = !self.settings.show_inspector;
            self.settings_dirty = true;
        }
        if pressed(&SETTINGS) {
            self.show_settings = !self.show_settings;
        }
        if pressed(&HELP) {
            self.show_shortcuts = !self.show_shortcuts;
        }
        if self.project.is_some() && pressed(&FIND) {
            self.focus_search();
        }
        if self.project.is_some() && pressed(&EXPORT) {
            self.show_export();
        }
        if !typing && self.project.is_some() && pressed(&EDITOR) {
            let target = self
                .selection
                .as_ref()
                .and_then(|s| Some((s.path.clone()?, s.line)))
                .or_else(|| Some((self.code.path.clone()?, self.code.line)));
            if let Some((path, line)) = target {
                self.open_in_editor(&path, line);
            }
        }
        if !typing && pressed(&CANCEL) {
            if self.tasks.busy_except(self.watch_task()) {
                self.tasks.cancel_all_except(self.watch_task());
            } else {
                self.show_settings = false;
                self.show_shortcuts = false;
                self.show_about = false;
            }
        }
        if self.project.is_some() {
            for view in View::ALL {
                if pressed(&view.shortcut()) {
                    self.view = view;
                }
            }
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let idle = self.pending.is_none();
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui
                    .add_enabled(idle, shortcut_button("Open folder…", &ctx, &OPEN))
                    .clicked()
                {
                    self.pick_folder();
                }
                ui.add_enabled_ui(idle && !self.settings.recent.is_empty(), |ui| {
                    ui.menu_button("Open recent", |ui| {
                        let mut chosen = None;
                        for root in &self.settings.recent {
                            if ui.button(root.display().to_string()).clicked() {
                                chosen = Some(root.clone());
                            }
                        }
                        if let Some(root) = chosen {
                            self.open_project(root);
                        }
                    });
                });
                if ui
                    .add_enabled(
                        idle && self.project.is_some(),
                        shortcut_button("Close project", &ctx, &CLOSE),
                    )
                    .clicked()
                {
                    self.close_project();
                }
                ui.separator();
                if ui
                    .add(shortcut_button("Settings…", &ctx, &SETTINGS))
                    .clicked()
                {
                    self.show_settings = true;
                }
                ui.separator();
                if ui.button("Quit").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Project", |ui| {
                let label = match &self.project {
                    Some(project) if project.info.indexed => "Update index",
                    _ => "Index project",
                };
                if ui
                    .add_enabled(
                        idle && self.project.is_some(),
                        shortcut_button(label, &ctx, &INDEX),
                    )
                    .clicked()
                {
                    self.index_project();
                }
                let mut watch = self.watching();
                if ui
                    .add_enabled(
                        self.project.is_some(),
                        egui::Checkbox::new(&mut watch, "Watch for changes"),
                    )
                    .on_hover_text("Update the index automatically after files change")
                    .changed()
                {
                    self.set_watching(watch);
                }
                if ui
                    .add_enabled(
                        self.project.as_ref().is_some_and(|p| p.info.indexed),
                        shortcut_button("Export…", &ctx, &EXPORT),
                    )
                    .clicked()
                {
                    self.show_export();
                }
                let busy = self.tasks.busy_except(self.watch_task());
                if ui
                    .add_enabled(busy, egui::Button::new("Cancel tasks"))
                    .clicked()
                {
                    self.tasks.cancel_all_except(self.watch_task());
                }
            });
            ui.menu_button("View", |ui| {
                ui.add_enabled_ui(self.project.is_some(), |ui| {
                    for view in View::ALL {
                        let button = egui::Button::selectable(self.view == view, view.label())
                            .shortcut_text(ctx.format_shortcut(&view.shortcut()));
                        if ui.add(button).clicked() {
                            self.view = view;
                        }
                    }
                });
                ui.separator();
                let inspector = egui::Button::selectable(self.settings.show_inspector, "Inspector")
                    .shortcut_text(ctx.format_shortcut(&INSPECTOR));
                if ui.add(inspector).clicked() {
                    self.settings.show_inspector = !self.settings.show_inspector;
                    self.settings_dirty = true;
                }
                ui.menu_button("Theme", |ui| {
                    for theme in Theme::ALL {
                        if ui
                            .radio_value(&mut self.settings.theme, theme, theme.label())
                            .changed()
                        {
                            self.settings_dirty = true;
                        }
                    }
                });
                ui.separator();
                egui::gui_zoom::zoom_menu_buttons(ui);
            });
            ui.menu_button("Help", |ui| {
                if ui
                    .add(shortcut_button("Keyboard shortcuts", &ctx, &HELP))
                    .clicked()
                {
                    self.show_shortcuts = true;
                }
                if ui.button("About RepoMap").clicked() {
                    self.show_about = true;
                }
            });
        });
    }

    fn navigator(&mut self, ui: &mut egui::Ui) {
        // Panels shrink to their content; fill the remembered width instead.
        ui.set_min_width(ui.available_width());
        ui.add_space(4.0);
        match &self.project {
            Some(project) => {
                ui.heading(project.name())
                    .on_hover_text(project.root.display().to_string());
                ui.add_space(4.0);
                for view in View::ALL {
                    let response = ui
                        .selectable_label(self.view == view, view.label())
                        .on_hover_text(ui.ctx().format_shortcut(&view.shortcut()));
                    if response.clicked() {
                        self.view = view;
                    }
                }
            }
            None => {
                ui.strong("No project open");
                ui.add_space(4.0);
                ui.weak(format!(
                    "Press {} to open a folder.",
                    ui.ctx().format_shortcut(&OPEN)
                ));
            }
        }
    }

    fn recent_list(&mut self, ui: &mut egui::Ui) {
        if self.settings.recent.is_empty() {
            ui.weak("No recent projects.");
            return;
        }
        ui.label("Recent projects");
        let mut open = None;
        let mut forget = None;
        for root in &self.settings.recent {
            ui.horizontal(|ui| {
                if ui
                    .small_button("×")
                    .on_hover_text("Remove from the list")
                    .clicked()
                {
                    forget = Some(root.clone());
                }
                let name = display::project_name(root);
                if ui
                    .add_enabled(self.pending.is_none(), egui::Link::new(name))
                    .on_hover_text(root.display().to_string())
                    .clicked()
                {
                    open = Some(root.clone());
                }
            });
        }
        if let Some(root) = forget {
            self.settings.forget(&root);
            self.settings_dirty = true;
        }
        if let Some(root) = open {
            self.open_project(root);
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(ui.available_width());
        ui.add_space(4.0);
        ui.heading("Inspector");
        ui.separator();
        if self.project.is_none() {
            return;
        }
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                if self.view == View::History && self.selected_snapshot.is_some() {
                    self.snapshot_inspector(ui);
                } else if self.view == View::Architecture
                    && self.architecture.canvas.selected.is_some()
                    && self.architecture.model.is_some()
                {
                    self.node_inspector(ui);
                } else if self.selection.is_some() {
                    self.selection_inspector(ui);
                } else {
                    self.project_inspector(ui);
                }
            });
    }

    fn project_inspector(&mut self, ui: &mut egui::Ui) {
        let Some(project) = &self.project else {
            return;
        };
        egui::Grid::new("inspector-project")
            .num_columns(2)
            .show(ui, |ui| {
                row(ui, "Project", project.name());
                row(ui, "Root", project.root.display().to_string());
                row(ui, "Git", yes_no(project.info.git));
                row(ui, "Snapshots", project.info.snapshots.to_string());
            });
        ui.add_space(8.0);
        ui.weak("Select a file, symbol, or graph node to see its details here.");
    }

    fn selection_inspector(&mut self, ui: &mut egui::Ui) {
        let Some(selection) = self.selection.clone() else {
            return;
        };
        egui::Grid::new("inspector-selection")
            .num_columns(2)
            .show(ui, |ui| {
                row(ui, "Name", selection.label.clone());
                row(ui, "Kind", selection.kind.clone());
                if let Some(name) = &selection.qualified_name {
                    row(ui, "Qualified", name.clone());
                }
                if let Some(path) = &selection.path {
                    row(ui, "File", path.clone());
                }
                if let Some(line) = selection.line {
                    let lines = match selection.end_line {
                        Some(end) if end != line => format!("{line}–{end}"),
                        _ => line.to_string(),
                    };
                    row(ui, "Lines", lines);
                }
            });
        ui.add_space(8.0);
        if let Some(path) = &selection.path {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Open source").clicked() {
                    self.open_code(path.clone(), selection.line, selection.end_line);
                }
                if ui.button("Show in graph").clicked() {
                    self.reveal_in_graph(&selection);
                }
                if ui
                    .button("Open in editor")
                    .on_hover_text(ui.ctx().format_shortcut(&EDITOR))
                    .clicked()
                {
                    self.open_in_editor(path, selection.line);
                }
                if ui.button("Copy location").clicked() {
                    let location = match selection.line {
                        Some(line) => format!("{path}:{line}"),
                        None => path.clone(),
                    };
                    ui.ctx().copy_text(location);
                }
            });
        }
        let mut go = None;
        ui.horizontal_wrapped(|ui| {
            if selection.symbol().is_some() {
                if ui.button("Flow").clicked() {
                    go = Some(View::Flow);
                }
                if ui.button("History").clicked() {
                    go = Some(View::History);
                }
            }
            if selection.target().is_some() {
                if ui.button("Impact").clicked() {
                    go = Some(View::Impact);
                }
                if ui.button("AI context").clicked() {
                    go = Some(View::Context);
                }
            }
        });
        match (go, selection.symbol()) {
            (Some(View::History), Some(entity)) => self.show_history(entity),
            (Some(view), _) => self.view = view,
            (None, _) => {}
        }
    }

    fn node_inspector(&mut self, ui: &mut egui::Ui) {
        let (Some(model), Some(index)) = (
            self.architecture.model.clone(),
            self.architecture.canvas.selected,
        ) else {
            return;
        };
        let Some(node) = model.view.nodes.get(index) else {
            return;
        };
        egui::Grid::new("inspector-node")
            .num_columns(2)
            .show(ui, |ui| {
                row(ui, "Node", node.id.clone());
                row(ui, "Kind", node.symbol_kind.unwrap_or(node.kind));
                if node.kind != "symbol" {
                    row(ui, "Files", node.files.to_string());
                    row(ui, "Symbols", node.symbols.to_string());
                }
                if let Some(line) = node.line {
                    row(ui, "Line", line.to_string());
                }
            });
        ui.add_space(6.0);
        let mut drill = false;
        let mut open = None;
        ui.horizontal_wrapped(|ui| {
            if node.kind != "external" && ui.button("Drill in").on_hover_text("Enter").clicked() {
                drill = true;
            }
            let selection = crate::views::architecture::node_selection(node);
            if let Some(path) = selection.path.clone()
                && ui.button("Open source").clicked()
            {
                open = Some((path, selection.line));
            }
        });
        let (incoming, outgoing) = model.edges_of(index);
        for (title, edges, other) in [
            ("Used by", &incoming, true),
            ("Depends on", &outgoing, false),
        ] {
            ui.add_space(8.0);
            ui.strong(format!("{title} ({})", edges.len()));
            for edge in edges.iter().take(30) {
                let peer = if other { &edge.source } else { &edge.target };
                let kinds = edge
                    .kinds
                    .iter()
                    .map(|(kind, count)| format!("{} {count}", kind.to_lowercase()))
                    .collect::<Vec<_>>()
                    .join(", ");
                let candidates = if edge.candidates > 0 {
                    format!(", {} candidate", edge.candidates)
                } else {
                    String::new()
                };
                ui.label(peer).on_hover_text(format!("{kinds}{candidates}"));
            }
            if edges.len() > 30 {
                ui.weak(format!("and {} more", edges.len() - 30));
            }
        }
        if drill {
            self.drill(index);
        }
        if let Some((path, line)) = open {
            self.open_code(path, line, None);
        }
    }

    fn snapshot_inspector(&mut self, ui: &mut egui::Ui) {
        let Some(project) = &self.project else {
            return;
        };
        let Some(entry) = self
            .selected_snapshot
            .and_then(|id| project.snapshots.iter().find(|entry| entry.id == id))
        else {
            return;
        };
        let now = display::now_ms();
        egui::Grid::new("inspector-snapshot")
            .num_columns(2)
            .show(ui, |ui| {
                row(ui, "Snapshot", format!("#{}", entry.id));
                row(ui, "Kind", entry.kind.clone());
                row(ui, "Status", entry.status.clone());
                row(ui, "Generation", entry.generation.to_string());
                let parents = if entry.parents.is_empty() {
                    "none".to_owned()
                } else {
                    entry
                        .parents
                        .iter()
                        .map(|parent| format!("#{parent}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                row(ui, "Parents", parents);
                row(
                    ui,
                    "Commit",
                    entry
                        .git_commit
                        .clone()
                        .unwrap_or_else(|| "none".to_owned()),
                );
                row(ui, "Created", display::age(entry.created_at, now));
                row(ui, "Pinned", yes_no(entry.pinned));
                row(ui, "Checkpoint", yes_no(entry.checkpoint));
                row(ui, "From Git objects", yes_no(entry.on_demand));
                if let Some(label) = &entry.label {
                    row(ui, "Label", label.clone());
                }
            });
        ui.add_space(8.0);
        let id = entry.id;
        let text = if entry.pinned { "Unpin" } else { "Pin" };
        if ui
            .add_enabled(self.pending.is_none(), egui::Button::new(text))
            .on_hover_text("Pinned snapshots are kept by retention and garbage collection")
            .clicked()
        {
            self.toggle_pin(id);
        }
    }

    fn notice_bar(&mut self, ui: &mut egui::Ui) {
        let Some(notice) = &self.notice else {
            return;
        };
        let mut dismiss = false;
        let color = if notice.error {
            ui.visuals().error_fg_color
        } else {
            ui.visuals().text_color()
        };
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(color, &notice.text);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    dismiss = ui.small_button("Dismiss").clicked();
                });
            });
        });
        ui.add_space(6.0);
        if dismiss {
            self.notice = None;
        }
    }

    fn welcome(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() / 5.0);
            ui.heading("RepoMap");
            ui.label(format!("Version {}", repomap_core::VERSION));
            ui.add_space(12.0);
            ui.label("Open a project folder to map its structure.");
            ui.add_space(12.0);
            let idle = self.pending.is_none() && self.picker.is_none();
            if ui
                .add_enabled(idle, shortcut_button("Open folder…", &ctx, &OPEN))
                .clicked()
            {
                self.pick_folder();
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let field_width = 360.0_f32.min(ui.available_width() - 80.0).max(120.0);
                ui.add_space(((ui.available_width() - field_width - 70.0) / 2.0).max(0.0));
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.path_input)
                        .hint_text("or type a folder path")
                        .desired_width(field_width),
                );
                let submitted =
                    field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                let typed = !self.path_input.trim().is_empty();
                if (ui
                    .add_enabled(idle && typed, egui::Button::new("Open"))
                    .clicked()
                    || submitted)
                    && typed
                {
                    let root = PathBuf::from(self.path_input.trim());
                    self.open_project(root);
                }
            });
            if self.pending.is_some() {
                ui.add_space(8.0);
                ui.spinner();
            }
            ui.add_space(24.0);
        });
        ui.separator();
        self.recent_list(ui);
    }

    fn overview(&mut self, ui: &mut egui::Ui) {
        let Some(project) = &self.project else {
            return;
        };
        let ctx = ui.ctx().clone();
        let now = display::now_ms();
        ui.heading(project.name());
        ui.weak(project.root.display().to_string());
        ui.add_space(8.0);
        let mut index = false;
        egui::Grid::new("overview-status")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                row(ui, "Git repository", yes_no(project.info.git));
                row(
                    ui,
                    "Index",
                    if project.info.indexed {
                        format!("{} on disk", display::bytes(project.info.index_bytes))
                    } else {
                        "not indexed".to_owned()
                    },
                );
                row(ui, "Snapshots", project.info.snapshots.to_string());
                row(ui, "Watching", self.watch_status());
                if let Some(latest) = &project.info.latest_snapshot {
                    let commit = latest
                        .git_commit
                        .as_deref()
                        .map(|commit| format!(", {}", display::short_commit(commit)))
                        .unwrap_or_default();
                    row(
                        ui,
                        "Latest snapshot",
                        format!(
                            "#{} ({}{commit}), {}",
                            latest.id,
                            latest.kind,
                            display::age(latest.created_at, now)
                        ),
                    );
                }
            });
        ui.add_space(12.0);
        let label = if project.info.indexed {
            "Update index"
        } else {
            "Index project"
        };
        if ui
            .add_enabled(self.pending.is_none(), shortcut_button(label, &ctx, &INDEX))
            .clicked()
        {
            index = true;
        }
        let mut watch = self.watcher.is_some();
        let toggled = ui
            .checkbox(&mut watch, "Watch for changes")
            .on_hover_text("Update the index automatically after files change")
            .changed();
        if let Some(report) = &project.last_report {
            ui.add_space(16.0);
            ui.strong("Last run");
            egui::Grid::new("overview-report")
                .num_columns(2)
                .striped(true)
                .show(ui, |ui| report_rows(ui, report));
        }
        if index {
            self.index_project();
        }
        if toggled {
            self.set_watching(watch);
        }
    }

    fn task_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if self.tasks.tasks().is_empty() {
                ui.weak("Ready");
            }
            let mut cancel = None;
            for task in self.tasks.tasks() {
                match &task.state {
                    TaskState::Running(progress) => {
                        let seconds = task.started.elapsed().as_secs();
                        let text = format!("{}: {} ({seconds} s)", task.title, progress.stage);
                        match progress.fraction {
                            Some(fraction) => {
                                ui.add(
                                    egui::ProgressBar::new(fraction)
                                        .desired_width(260.0)
                                        .text(text),
                                );
                            }
                            None => {
                                ui.spinner();
                                ui.label(text);
                            }
                        }
                        let requested = task.cancel_requested();
                        let label = if requested { "Cancelling…" } else { "Cancel" };
                        if ui
                            .add_enabled(!requested, egui::Button::new(label).small())
                            .clicked()
                        {
                            cancel = Some(task.id);
                        }
                    }
                    TaskState::Done => {
                        ui.weak(format!("Done: {}", task.title));
                    }
                    TaskState::Failed(_) => {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            format!("Failed: {}", task.title),
                        );
                    }
                    TaskState::Cancelled => {
                        ui.weak(format!("{} cancelled", task.title));
                    }
                }
                ui.separator();
            }
            if let Some(id) = cancel {
                self.tasks.cancel(id);
            }
        });
    }

    fn windows(&mut self, ctx: &egui::Context) {
        self.export_window(ctx);
        let mut open = self.show_settings;
        egui::Window::new("Settings")
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.strong("Theme");
                ui.horizontal(|ui| {
                    for theme in Theme::ALL {
                        if ui
                            .radio_value(&mut self.settings.theme, theme, theme.label())
                            .changed()
                        {
                            self.settings_dirty = true;
                        }
                    }
                });
                ui.add_space(8.0);
                ui.strong("Interface scale");
                let mut scale = self.settings.scale;
                ui.horizontal(|ui| {
                    let slider = ui.add(
                        egui::Slider::new(&mut scale, SCALE_RANGE.0..=SCALE_RANGE.1)
                            .step_by(0.05)
                            .fixed_decimals(2),
                    );
                    if ui.button("Reset").clicked() {
                        scale = 1.0;
                    }
                    // Apply on release so the slider does not move under
                    // the pointer while dragging.
                    if (scale - self.settings.scale).abs() > f32::EPSILON && !slider.dragged() {
                        self.settings.scale = scale;
                        ui.ctx().set_zoom_factor(scale);
                        self.settings_dirty = true;
                    }
                });
                ui.weak("Ctrl + plus, minus, and zero also change the scale.");
                ui.add_space(8.0);
                ui.strong("External editor");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.settings.editor)
                            .hint_text("code, idea, subl, or a command with {file} and {line}")
                            .desired_width(300.0),
                    )
                    .changed()
                {
                    self.settings_dirty = true;
                }
                ui.weak("Empty: editor.command in repomap.toml, then $VISUAL or $EDITOR, then the system default.");
                ui.add_space(8.0);
                if ui
                    .add_enabled(
                        !self.settings.recent.is_empty(),
                        egui::Button::new("Clear recent projects"),
                    )
                    .clicked()
                {
                    self.settings.recent.clear();
                    self.settings_dirty = true;
                }
                ui.add_space(8.0);
                ui.weak(format!("Saved to {}", self.settings_path.display()));
            });
        self.show_settings = open;

        let mut open = self.show_shortcuts;
        egui::Window::new("Keyboard shortcuts")
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                egui::Grid::new("shortcuts")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        for (action, shortcut) in shortcuts() {
                            ui.label(action);
                            ui.monospace(ctx.format_shortcut(&shortcut));
                            ui.end_row();
                        }
                        ui.label("Move focus");
                        ui.monospace("Tab / Shift+Tab");
                        ui.end_row();
                        ui.label("Zoom in / out / reset");
                        ui.monospace("Ctrl + plus / minus / 0");
                        ui.end_row();
                    });
            });
        self.show_shortcuts = open;

        let mut open = self.show_about;
        egui::Window::new("About RepoMap")
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.label(format!("RepoMap {}", repomap_core::VERSION));
                ui.label("Local-first code structure and change analysis.");
                ui.weak("RepoMap reads your files locally and never uses the network.");
            });
        self.show_about = open;
    }

    pub(crate) fn info(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice {
            error: false,
            text: text.into(),
        });
    }

    pub(crate) fn error(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice {
            error: true,
            text: text.into(),
        });
    }

    fn save_settings(&mut self) {
        self.settings_dirty = false;
        if let Err(error) = self.settings.save(&self.settings_path) {
            self.error(format!(
                "could not save settings to {}: {error}",
                self.settings_path.display()
            ));
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.tasks.cancel_all();
        if self.settings_dirty {
            self.save_settings();
        }
    }
}

/// Every global shortcut with its action, for the help window.
pub fn shortcuts() -> Vec<(&'static str, KeyboardShortcut)> {
    let mut list = vec![
        ("Open folder", OPEN),
        ("Index or update project", INDEX),
        ("Close project", CLOSE),
        ("Show or hide inspector", INSPECTOR),
        ("Settings", SETTINGS),
        ("Keyboard shortcuts", HELP),
        ("Cancel running tasks", CANCEL),
    ];
    list.push(("Search", FIND));
    list.push(("Export", EXPORT));
    list.push(("Open selection in editor", EDITOR));
    list.extend(View::ALL.iter().map(|view| (view.label(), view.shortcut())));
    list
}

fn index_job(
    engine: &Engine,
    root: &Path,
    incremental: bool,
    context: &TaskContext,
) -> repomap_engine::Result<Job> {
    context.progress("Loading configuration", None);
    let (config, _) = engine.load_config(Some(root), None)?;
    let progress = |stage: Progress| match stage {
        Progress::Scanning => context.progress("Scanning files", None),
        Progress::Parsing { done, total } => context.progress(
            format!("Parsing {done} of {total} files"),
            Some(if total == 0 {
                1.0
            } else {
                done as f32 / total as f32
            }),
        ),
        Progress::Resolving => context.progress("Resolving references", None),
        Progress::Writing => context.progress("Writing snapshot", None),
    };
    let cancel = context.cancel_token();
    let report = if incremental {
        engine.update(root, &config, cancel, &progress)?
    } else {
        engine.index(root, &config, cancel, &progress)?
    };
    let mut project = Project::load(engine, root)?;
    let message = format!(
        "Published snapshot #{} with {} files in {} ms.",
        report.snapshot, report.files, report.elapsed_ms
    );
    project.last_report = Some(report);
    Ok(Job::Project {
        project: Box::new(project),
        message: Some(message),
    })
}

fn finish(result: repomap_engine::Result<Job>) -> Outcome<Job> {
    match result {
        Ok(job) => Outcome::Done(job),
        Err(error) if error.kind() == ErrorKind::Cancelled => Outcome::Cancelled,
        Err(error) => Outcome::Failed(error.to_string()),
    }
}

fn report_rows(ui: &mut egui::Ui, report: &IndexReport) {
    row(
        ui,
        "Snapshot",
        format!("#{} ({})", report.snapshot, report.kind),
    );
    row(
        ui,
        "Files",
        format!("{} ({} parsed)", report.files, report.parsed),
    );
    if !report.languages.is_empty() {
        let languages = report
            .languages
            .iter()
            .map(|(language, count)| format!("{language} {count}"))
            .collect::<Vec<_>>()
            .join(", ");
        row(ui, "Languages", languages);
    }
    row(
        ui,
        "Entities",
        format!(
            "+{} -{} ={}",
            report.entities.added, report.entities.removed, report.entities.unchanged
        ),
    );
    row(
        ui,
        "Edges",
        format!(
            "+{} -{} ={}",
            report.edges.added, report.edges.removed, report.edges.unchanged
        ),
    );
    let resolution = report.resolution;
    row(
        ui,
        "References",
        format!(
            "{} resolved, {} candidates, {} unresolved, {} external",
            resolution.resolved, resolution.candidates, resolution.unresolved, resolution.external
        ),
    );
    row(ui, "Elapsed", format!("{} ms", report.elapsed_ms));
}

fn row(ui: &mut egui::Ui, label: &str, value: impl Into<egui::WidgetText>) {
    ui.label(label);
    ui.label(value);
    ui.end_row();
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

pub(crate) fn flags(entry: &SnapshotEntry) -> String {
    let mut flags = Vec::new();
    if entry.pinned {
        flags.push("pinned");
    }
    if entry.checkpoint {
        flags.push("checkpoint");
    }
    if entry.on_demand {
        flags.push("from Git");
    }
    flags.join(", ")
}

fn shortcut_button<'a>(
    label: &'a str,
    ctx: &egui::Context,
    shortcut: &KeyboardShortcut,
) -> egui::Button<'a> {
    egui::Button::new(label).shortcut_text(ctx.format_shortcut(shortcut))
}
