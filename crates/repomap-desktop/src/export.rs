//! Exporting the current graph or code health tables, and opening files in
//! the external editor.
//!
//! Documents come from the engine's exporters, so the files match `repomap
//! export` byte for byte. SVG is drawn from the graph layout on screen; PNG
//! is a screenshot of the graph canvas as it is shown. The save dialog runs
//! off the interface thread, like the folder picker.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui;
use repomap_engine::{ExportFormat, ExportSubject, MetricsRequest};

use crate::app::{App, Job, Query, View};
use crate::graph::svg;

/// What to export.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ExportKind {
    /// The architecture graph at the level on screen.
    #[default]
    Graph,
    /// The code health table of functions.
    Functions,
    /// The code health table of files.
    Files,
}

impl ExportKind {
    fn label(self) -> &'static str {
        match self {
            Self::Graph => "Architecture graph (current level)",
            Self::Functions => "Code health: functions",
            Self::Files => "Code health: files",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Graph => "graph",
            Self::Functions => "functions",
            Self::Files => "files",
        }
    }
}

/// The file type to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportTarget {
    /// A document from the engine's exporters.
    Document(ExportFormat),
    /// An SVG drawing of the graph.
    Svg,
    /// A PNG screenshot of the graph canvas.
    Png,
}

impl Default for ExportTarget {
    fn default() -> Self {
        Self::Document(ExportFormat::Markdown)
    }
}

impl ExportTarget {
    fn label(self) -> &'static str {
        match self {
            Self::Document(ExportFormat::Markdown) => "Markdown",
            Self::Document(ExportFormat::Json) => "JSON",
            Self::Document(ExportFormat::Mermaid) => "Mermaid",
            Self::Document(ExportFormat::Csv) => "CSV",
            Self::Document(ExportFormat::Dot) => "DOT (Graphviz)",
            Self::Document(ExportFormat::GraphMl) => "GraphML",
            Self::Svg => "SVG drawing",
            Self::Png => "PNG screenshot",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Document(format) => format.extension(),
            Self::Svg => "svg",
            Self::Png => "png",
        }
    }

    fn fits(self, kind: ExportKind) -> bool {
        match (self, kind) {
            (Self::Document(_) | Self::Svg | Self::Png, ExportKind::Graph) => true,
            (Self::Document(format), _) => format.tabular(),
            _ => false,
        }
    }

    fn all() -> impl Iterator<Item = Self> {
        ExportFormat::ALL
            .into_iter()
            .map(Self::Document)
            .chain([Self::Svg, Self::Png])
    }
}

/// State of the export window.
#[derive(Debug, Default)]
pub struct ExportState {
    /// The window is shown.
    pub open: bool,
    /// What to export.
    pub kind: ExportKind,
    /// File type.
    pub target: ExportTarget,
    /// A save dialog is open.
    pub dialog: Option<Receiver<Option<PathBuf>>>,
    /// A PNG waiting for its screenshot: destination and canvas area.
    pub screenshot: Option<(PathBuf, egui::Rect)>,
    /// The screenshot was requested.
    pub requested: bool,
    /// Pixels delivered by the screenshot callback.
    pub pixels: Arc<Mutex<Option<Arc<egui::ColorImage>>>>,
}

impl App {
    /// Shows the export window.
    pub fn show_export(&mut self) {
        if self.view == View::Health {
            self.export.kind = ExportKind::Functions;
            self.export.target = ExportTarget::Document(ExportFormat::Csv);
        } else if self.view == View::Architecture {
            self.export.kind = ExportKind::Graph;
        }
        self.export.open = true;
    }

    pub(crate) fn export_window(&mut self, ctx: &egui::Context) {
        self.collect_export_dialog();
        self.collect_screenshot(ctx);
        if !self.export.open {
            return;
        }
        let mut open = self.export.open;
        let graph = self.architecture.model.clone();
        egui::Window::new("Export")
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.strong("Content");
                for kind in [ExportKind::Graph, ExportKind::Functions, ExportKind::Files] {
                    let enabled = kind != ExportKind::Graph || graph.is_some();
                    ui.add_enabled_ui(enabled, |ui| {
                        ui.radio_value(&mut self.export.kind, kind, kind.label());
                    });
                }
                if graph.is_none() {
                    ui.weak("Open the Architecture view to export its graph.");
                }
                if let Some(model) = &graph
                    && self.export.kind == ExportKind::Graph
                {
                    let view = &model.view;
                    let mut text = format!(
                        "{} nodes, {} edges at {:?} level",
                        view.nodes.len(),
                        view.edges.len(),
                        view.level
                    );
                    if let Some(focus) = &view.focus {
                        text.push_str(&format!(" in {focus}"));
                    }
                    ui.weak(text.to_lowercase());
                }
                if self.export.kind != ExportKind::Graph {
                    let scope = self.health.key.clone().unwrap_or_default();
                    ui.weak(if scope.is_empty() {
                        "Whole project (set a scope in Code Health)".to_owned()
                    } else {
                        format!("Scope: {scope}")
                    });
                }
                ui.add_space(6.0);
                ui.strong("Format");
                if !self.export.target.fits(self.export.kind) {
                    self.export.target = ExportTarget::Document(ExportFormat::Csv);
                }
                egui::ComboBox::from_id_salt("export-format")
                    .selected_text(self.export.target.label())
                    .show_ui(ui, |ui| {
                        for target in ExportTarget::all().filter(|t| t.fits(self.export.kind)) {
                            ui.selectable_value(&mut self.export.target, target, target.label());
                        }
                    });
                if self.export.target == ExportTarget::Png {
                    ui.weak("Captures the graph exactly as it is shown in the Architecture view.");
                }
                ui.add_space(6.0);
                let busy = self.export.dialog.is_some() || self.export.screenshot.is_some();
                if ui
                    .add_enabled(!busy, egui::Button::new("Save as…"))
                    .clicked()
                {
                    self.ask_export_path();
                }
            });
        self.export.open = open && self.export.open;
    }

    fn ask_export_path(&mut self) {
        let target = self.export.target;
        let name = self
            .project()
            .map(|p| crate::display::project_name(&p.root))
            .unwrap_or_else(|| "repomap".to_owned());
        let file_name = format!("{name}-{}.{}", self.export.kind.name(), target.extension());
        let (sender, receiver) = mpsc::channel();
        let waker = Arc::clone(&self.waker);
        let spawned = thread::Builder::new()
            .name("repomap-save-dialog".to_owned())
            .spawn(move || {
                let picked = rfd::FileDialog::new()
                    .set_title("Export")
                    .set_file_name(file_name)
                    .add_filter(target.label(), &[target.extension()])
                    .save_file();
                let _ = sender.send(picked);
                waker();
            });
        match spawned {
            Ok(_) => self.export.dialog = Some(receiver),
            Err(error) => self.error(format!("could not open the save dialog: {error}")),
        }
    }

    fn collect_export_dialog(&mut self) {
        let Some(receiver) = &self.export.dialog else {
            return;
        };
        match receiver.try_recv() {
            Ok(picked) => {
                self.export.dialog = None;
                if let Some(path) = picked {
                    self.export_to(path);
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.export.dialog = None;
                self.error("The save dialog closed unexpectedly.");
            }
        }
    }

    /// Writes the chosen export to `path`.
    pub(crate) fn export_to(&mut self, path: PathBuf) {
        let (kind, target) = (self.export.kind, self.export.target);
        if kind == ExportKind::Graph {
            let Some(model) = self.architecture.model.clone() else {
                self.error("There is no graph to export; open the Architecture view first.");
                return;
            };
            let text = match target {
                ExportTarget::Document(format) => {
                    repomap_engine::export::graph(&model.view, format)
                }
                ExportTarget::Svg => svg::render(&model, &self.architecture.canvas.marks),
                ExportTarget::Png => {
                    self.capture_graph(path);
                    return;
                }
            };
            self.write_export(&path, text.as_bytes());
            return;
        }
        let ExportTarget::Document(format) = target else {
            return;
        };
        let scope = self.health.key.clone().unwrap_or_default();
        let request = MetricsRequest {
            scope: (!scope.is_empty()).then(|| scope.into()),
            limit: usize::MAX,
            ..MetricsRequest::default()
        };
        let subject = match kind {
            ExportKind::Functions => ExportSubject::Functions(request),
            _ => ExportSubject::Files(request),
        };
        self.run_task(
            Query::Export,
            format!("Exporting {}", kind.name()),
            move |engine, root, context| {
                let (config, _) = engine.load_config(Some(root), None)?;
                let document =
                    engine.export(root, &config, &subject, format, context.cancel_token())?;
                std::fs::write(&path, document.text.as_bytes()).map_err(|e| {
                    repomap_engine::Error::Usage(format!("cannot write {}: {e}", path.display()))
                })?;
                Ok(Job::Exported(path))
            },
        );
    }

    fn write_export(&mut self, path: &Path, bytes: &[u8]) {
        match std::fs::write(path, bytes) {
            Ok(()) => self.info(format!("Exported to {}", path.display())),
            Err(error) => self.error(format!("cannot write {}: {error}", path.display())),
        }
    }

    /// Switches to the graph and asks for a screenshot of the next frame.
    fn capture_graph(&mut self, path: PathBuf) {
        self.view = View::Architecture;
        match self.architecture.canvas.last_rect {
            Some(rect) => self.export.screenshot = Some((path, rect)),
            None => self.error("Show the graph once before exporting a PNG."),
        }
    }

    fn collect_screenshot(&mut self, ctx: &egui::Context) {
        let Some((path, rect)) = self.export.screenshot.clone() else {
            return;
        };
        let delivered = self.export.pixels.lock().ok().and_then(|mut p| p.take());
        let Some(image) = delivered else {
            // Ask once; the callback stores the pixels for a later frame.
            if !self.export.requested {
                self.export.requested = true;
                let slot = Arc::clone(&self.export.pixels);
                let waker = Arc::clone(&self.waker);
                ctx.request_screenshot(move |image| {
                    if let Ok(mut slot) = slot.lock() {
                        *slot = Some(image);
                    }
                    waker();
                });
            }
            return;
        };
        self.export.requested = false;
        self.export.screenshot = None;
        let region = image.region(&rect, Some(ctx.pixels_per_point()));
        let [width, height] = region.resolution();
        let bytes: Vec<u8> = region
            .pixels()
            .iter()
            .flat_map(|c| c.to_srgba_unmultiplied())
            .collect();
        let mut png = Vec::new();
        let encoded = image::ImageEncoder::write_image(
            image::codecs::png::PngEncoder::new(&mut png),
            &bytes,
            u32::try_from(width).unwrap_or(0),
            u32::try_from(height).unwrap_or(0),
            image::ExtendedColorType::Rgba8,
        );
        match encoded {
            Ok(()) => self.write_export(&path, &png),
            Err(error) => self.error(format!("cannot encode the PNG: {error}")),
        }
    }

    /// Opens a project file at a line in the external editor.
    pub(crate) fn open_in_editor(&mut self, path: &str, line: Option<u32>) {
        let Some(root) = self.project().map(|p| p.root.clone()) else {
            return;
        };
        let given = self.settings.editor.trim().to_owned();
        let given = (!given.is_empty()).then_some(given);
        let result = self
            .engine
            .load_config(Some(&root), None)
            .and_then(|(config, _)| {
                self.engine.open_file_in_editor(
                    &root,
                    &config,
                    path,
                    line,
                    given.as_deref(),
                    self.editor_dry_run,
                )
            });
        match result {
            Ok(outcome) => {
                let at = line.map(|l| format!(":{l}")).unwrap_or_default();
                let program = Path::new(&outcome.launch.program).file_name().map_or_else(
                    || outcome.launch.program.clone(),
                    |n| n.to_string_lossy().into_owned(),
                );
                let mut text = format!("Opened {path}{at} with {program}");
                if outcome.launch.terminal {
                    text.push_str(
                        "; it is a terminal editor, so set an editor in Settings if nothing appeared",
                    );
                } else if line.is_some() && !outcome.launch.at_line {
                    text.push_str(" (without the line; set an editor in Settings to jump to it)");
                }
                self.last_launch = Some(outcome.launch);
                self.info(text);
            }
            Err(error) => self.error(error.to_string()),
        }
    }
}
