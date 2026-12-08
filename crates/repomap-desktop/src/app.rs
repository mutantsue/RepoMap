//! Application shell: layout, project management, and keyboard handling.
//!
//! The window is split into a menu bar, a navigator on the left, the main
//! view in the centre, an inspector on the right, and a task bar at the
//! bottom. All engine work runs on the [`TaskQueue`]; the interface thread
//! only renders results.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};
use repomap_engine::project::ProjectInfo;
use repomap_engine::{Engine, ErrorKind, IndexReport, Progress, SnapshotEntry};

use crate::display;
use crate::settings::{SCALE_RANGE, Settings, Theme};
use crate::tasks::{Outcome, TaskContext, TaskId, TaskQueue, TaskState, Waker};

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
/// Cancels running tasks when no text field has focus.
pub const CANCEL: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::Escape);

/// Main views reachable from the navigator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// Project summary and index status.
    Overview,
    /// Published snapshots.
    Snapshots,
}

impl View {
    /// Every view, in navigator order.
    pub const ALL: [Self; 2] = [Self::Overview, Self::Snapshots];

    /// Navigator label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Snapshots => "Snapshots",
        }
    }

    /// Shortcut that selects the view (Ctrl+1, Ctrl+2, ...).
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
        KeyboardShortcut::new(Modifiers::COMMAND, KEYS[index])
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

/// Result of a project task.
pub struct Job {
    project: Project,
    message: Option<String>,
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
    engine: Engine,
    settings: Settings,
    settings_path: PathBuf,
    settings_dirty: bool,
    tasks: TaskQueue<Job>,
    waker: Waker,
    pending: Option<TaskId>,
    project: Option<Project>,
    view: View,
    selected_snapshot: Option<i64>,
    path_input: String,
    picker: Option<Receiver<Option<PathBuf>>>,
    notice: Option<Notice>,
    show_settings: bool,
    show_shortcuts: bool,
    show_about: bool,
    applied_theme: Option<Theme>,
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
            project: None,
            view: View::Overview,
            selected_snapshot: None,
            path_input: String::new(),
            picker: None,
            notice: None,
            show_settings: false,
            show_shortcuts: false,
            show_about: false,
            applied_theme: None,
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

    /// Returns true while a project task is running.
    pub fn busy(&self) -> bool {
        self.pending.is_some()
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
            finish(Project::load(&engine, &root).map(|project| Job {
                project,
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
                    Ok(Job {
                        project,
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
        self.project = None;
        self.selected_snapshot = None;
        self.view = View::Overview;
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
                Some(_) => match self.view {
                    View::Overview => self.overview(ui),
                    View::Snapshots => self.snapshots(ui),
                },
            }
        });
        self.windows(&ctx);

        if self.tasks.busy() {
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
            if Some(id) != self.pending {
                continue;
            }
            self.pending = None;
            match result {
                Ok(job) => {
                    let root = job.project.root.clone();
                    if self
                        .project
                        .as_ref()
                        .is_none_or(|project| project.root != root)
                    {
                        self.selected_snapshot = None;
                        self.view = View::Overview;
                    }
                    self.project = Some(job.project);
                    self.settings.remember(&root);
                    self.settings_dirty = true;
                    self.notice = job.message.map(|text| Notice { error: false, text });
                }
                Err(TaskState::Cancelled) => self.info("Cancelled."),
                Err(TaskState::Failed(message)) => self.error(message),
                Err(_) => {}
            }
        }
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
        if !typing && pressed(&CANCEL) {
            if self.tasks.busy() {
                self.tasks.cancel_all();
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
                if ui
                    .add_enabled(self.tasks.busy(), egui::Button::new("Cancel tasks"))
                    .clicked()
                {
                    self.tasks.cancel_all();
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
        let Some(project) = &self.project else {
            return;
        };
        let selected = self
            .selected_snapshot
            .filter(|_| self.view == View::Snapshots)
            .and_then(|id| project.snapshots.iter().find(|entry| entry.id == id));
        let Some(entry) = selected else {
            egui::Grid::new("inspector-project")
                .num_columns(2)
                .show(ui, |ui| {
                    row(ui, "Project", project.name());
                    row(ui, "Root", project.root.display().to_string());
                    row(ui, "Git", yes_no(project.info.git));
                    row(ui, "Snapshots", project.info.snapshots.to_string());
                });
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
    }

    fn snapshots(&mut self, ui: &mut egui::Ui) {
        let Some(project) = &self.project else {
            return;
        };
        ui.heading("Snapshots");
        ui.add_space(4.0);
        if project.snapshots.is_empty() {
            ui.label("No snapshots yet. Index the project to create one.");
            return;
        }
        let now = display::now_ms();
        let mut selected = self.selected_snapshot;
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("snapshot-list")
                .num_columns(5)
                .striped(true)
                .show(ui, |ui| {
                    ui.strong("Id");
                    ui.strong("Kind");
                    ui.strong("Commit");
                    ui.strong("Created");
                    ui.strong("Flags");
                    ui.end_row();
                    for entry in &project.snapshots {
                        let response = ui
                            .selectable_label(selected == Some(entry.id), format!("#{}", entry.id));
                        if response.clicked() {
                            selected = Some(entry.id);
                        }
                        ui.label(&entry.kind);
                        ui.monospace(
                            entry
                                .git_commit
                                .as_deref()
                                .map_or("", display::short_commit),
                        );
                        ui.label(display::age(entry.created_at, now));
                        ui.label(flags(entry));
                        ui.end_row();
                    }
                });
        });
        self.selected_snapshot = selected;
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

    fn info(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice {
            error: false,
            text: text.into(),
        });
    }

    fn error(&mut self, text: impl Into<String>) {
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
    let views = [
        ("Overview view", View::Overview),
        ("Snapshots view", View::Snapshots),
    ];
    list.extend(views.iter().map(|(label, view)| (*label, view.shortcut())));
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
    Ok(Job {
        project,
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

fn flags(entry: &SnapshotEntry) -> String {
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
