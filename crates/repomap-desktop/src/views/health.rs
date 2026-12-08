//! Code Health view: size, complexity, nesting, and fan-in/out of every
//! function and file in the current snapshot, with the functions that
//! cross the configured thresholds flagged. The Git view shares the same
//! report for change frequency and hotspots.

use std::cmp::Ordering;
use std::sync::Arc;

use eframe::egui::{self, Color32, RichText};
use repomap_engine::metrics::{FileMetrics, Flag, FunctionMetrics, Thresholds};
use repomap_engine::{MetricsReport, MetricsRequest};

use crate::app::{App, Job, Query, Selection};

/// Rows drawn per table before "and N more".
pub(crate) const ROWS: usize = 400;
/// Rows requested from the engine (all of them, in practice).
const ALL_ROWS: usize = 1_000_000;

/// Which table the view shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HealthTab {
    /// One row per function or method.
    #[default]
    Functions,
    /// One row per file.
    Files,
}

/// Sort column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sort {
    /// Cyclomatic complexity (files: total).
    #[default]
    Complexity,
    /// Nesting (files: highest function complexity).
    Nesting,
    /// Lines.
    Lines,
    /// Distinct callers or dependent files.
    FanIn,
    /// Distinct callees or dependencies.
    FanOut,
    /// Name or path.
    Name,
}

/// State of the Code Health view.
#[derive(Debug)]
pub struct HealthState {
    /// The report on screen.
    pub report: Option<Arc<MetricsReport>>,
    /// Scope of the report on screen or loading; `None` before the first
    /// request.
    pub key: Option<String>,
    /// Scope being edited.
    pub scope: String,
    /// Table on screen.
    pub tab: HealthTab,
    /// Sort column.
    pub sort: Sort,
    /// Largest first.
    pub descending: bool,
    /// Name or path filter.
    pub filter: String,
    /// Only flagged functions (files: with a flagged function).
    pub flagged_only: bool,
}

impl Default for HealthState {
    fn default() -> Self {
        Self {
            report: None,
            key: None,
            scope: String::new(),
            tab: HealthTab::Functions,
            sort: Sort::Complexity,
            descending: true,
            filter: String::new(),
            flagged_only: false,
        }
    }
}

impl HealthState {
    /// Drops the report tied to the previous snapshot, keeping the settings.
    pub fn reloaded(self) -> Self {
        Self {
            report: None,
            key: None,
            ..self
        }
    }
}

/// Text color for a complexity value against the threshold.
pub(crate) fn severity(ui: &egui::Ui, value: u32, threshold: u32) -> Option<Color32> {
    if value >= threshold.saturating_mul(2) {
        Some(ui.visuals().error_fg_color)
    } else if value >= threshold {
        Some(ui.visuals().warn_fg_color)
    } else {
        None
    }
}

fn number(ui: &mut egui::Ui, value: u32, color: Option<Color32>) {
    let text = RichText::new(value.to_string()).monospace();
    ui.label(match color {
        Some(color) => text.color(color),
        None => text,
    });
}

/// A selection for a function row.
pub(crate) fn function_selection(f: &FunctionMetrics) -> Selection {
    let name = f
        .qualified_name
        .rsplit(['.', ':'])
        .next()
        .unwrap_or(&f.qualified_name)
        .to_owned();
    Selection {
        kind: f.kind.as_str().to_owned(),
        label: name,
        path: Some(f.path.clone()),
        line: Some(f.line),
        end_line: Some(f.line + f.lines.saturating_sub(1)),
        qualified_name: Some(f.qualified_name.clone()),
        entity: Some(f.entity),
    }
}

/// A selection for a file row.
pub(crate) fn file_selection(path: &str) -> Selection {
    Selection {
        kind: "file".to_owned(),
        label: path.rsplit('/').next().unwrap_or(path).to_owned(),
        path: Some(path.to_owned()),
        line: None,
        end_line: None,
        qualified_name: None,
        entity: None,
    }
}

fn order_functions(a: &FunctionMetrics, b: &FunctionMetrics, sort: Sort) -> Ordering {
    let by_name = || {
        a.path
            .cmp(&b.path)
            .then_with(|| a.line.cmp(&b.line))
            .reverse()
    };
    match sort {
        Sort::Complexity => a.complexity.cmp(&b.complexity),
        Sort::Nesting => a.nesting.cmp(&b.nesting),
        Sort::Lines => a.lines.cmp(&b.lines),
        Sort::FanIn => a.fan_in.cmp(&b.fan_in),
        Sort::FanOut => a.fan_out.cmp(&b.fan_out),
        Sort::Name => return a.qualified_name.cmp(&b.qualified_name).then_with(by_name),
    }
    .then_with(by_name)
}

fn order_files(a: &FileMetrics, b: &FileMetrics, sort: Sort) -> Ordering {
    match sort {
        Sort::Complexity => a.complexity.cmp(&b.complexity),
        Sort::Nesting => a.max_complexity.cmp(&b.max_complexity),
        Sort::Lines => a.lines.cmp(&b.lines),
        Sort::FanIn => a.fan_in.cmp(&b.fan_in),
        Sort::FanOut => a.fan_out.cmp(&b.fan_out),
        Sort::Name => return a.path.cmp(&b.path),
    }
    .then_with(|| b.path.cmp(&a.path))
}

/// Functions matching the view's filter, in the view's order.
pub(crate) fn visible_functions<'a>(
    state: &HealthState,
    report: &'a MetricsReport,
) -> Vec<&'a FunctionMetrics> {
    let needle = state.filter.trim().to_lowercase();
    let mut rows: Vec<&FunctionMetrics> = report
        .functions
        .iter()
        .filter(|f| !state.flagged_only || !f.flags.is_empty())
        .filter(|f| {
            needle.is_empty()
                || f.qualified_name.to_lowercase().contains(&needle)
                || f.path.to_lowercase().contains(&needle)
        })
        .collect();
    rows.sort_by(|a, b| {
        let order = order_functions(a, b, state.sort);
        if state.descending {
            order.reverse()
        } else {
            order
        }
    });
    rows
}

/// Files matching the view's filter, in the view's order.
pub(crate) fn visible_files<'a>(
    state: &HealthState,
    report: &'a MetricsReport,
) -> Vec<&'a FileMetrics> {
    let needle = state.filter.trim().to_lowercase();
    let flagged: std::collections::HashSet<&str> = report
        .functions
        .iter()
        .filter(|f| !f.flags.is_empty())
        .map(|f| f.path.as_str())
        .collect();
    let mut rows: Vec<&FileMetrics> = report
        .files
        .iter()
        .filter(|f| !state.flagged_only || flagged.contains(f.path.as_str()))
        .filter(|f| needle.is_empty() || f.path.to_lowercase().contains(&needle))
        .collect();
    rows.sort_by(|a, b| {
        let order = order_files(a, b, state.sort);
        if state.descending {
            order.reverse()
        } else {
            order
        }
    });
    rows
}

fn flag_text(flag: Flag, t: &Thresholds) -> String {
    match flag {
        Flag::Large => format!("longer than {} lines", t.large_function_lines),
        Flag::Complex => format!("complexity of {} or more", t.complex_function),
        Flag::DeeplyNested => format!("nested {} or more levels deep", t.deep_nesting),
    }
}

impl App {
    /// Loads the metrics of the current snapshot for the view's scope.
    pub(crate) fn ensure_metrics(&mut self) {
        let scope = self.health.scope.trim().trim_matches('/').to_owned();
        if self.health.key.as_ref() == Some(&scope) {
            return;
        }
        self.health.key = Some(scope.clone());
        self.health.report = None;
        self.run_query(
            Query::Metrics,
            "Measuring code",
            move |engine, root, context| {
                let (config, _) = engine.load_config(Some(root), None)?;
                let request = MetricsRequest {
                    scope: (!scope.is_empty()).then(|| scope.clone().into()),
                    limit: ALL_ROWS,
                    ..MetricsRequest::default()
                };
                let report = engine.metrics(root, &config, &request, context.cancel_token())?;
                Ok(Job::Metrics(scope, Arc::new(report)))
            },
        );
    }

    /// Scope field shared by the Code Health and Git views.
    pub(crate) fn scope_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Scope");
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.health.scope)
                    .hint_text("whole project, or a folder such as src/core")
                    .desired_width(260.0),
            );
            let applied = self.health.key.clone().unwrap_or_default();
            let edited = self.health.scope.trim().trim_matches('/') != applied;
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.add_enabled(edited, egui::Button::new("Apply")).clicked() || enter) && edited {
                self.health.key = None;
            }
            if let Some(path) = self.selection.as_ref().and_then(|s| s.path.clone()) {
                let folder = path.rsplit_once('/').map(|(dir, _)| dir.to_owned());
                if let Some(folder) = folder
                    && ui
                        .small_button("Use selection's folder")
                        .on_hover_text(&folder)
                        .clicked()
                {
                    self.health.scope = folder;
                    self.health.key = None;
                }
            }
            if !applied.is_empty() && ui.small_button("Whole project").clicked() {
                self.health.scope.clear();
                self.health.key = None;
            }
        });
    }

    /// The Code Health view.
    pub(crate) fn health_view(&mut self, ui: &mut egui::Ui) {
        ui.heading("Code Health");
        self.scope_bar(ui);
        self.ensure_metrics();
        let Some(report) = self.health.report.clone() else {
            if self.querying(Query::Metrics) {
                ui.spinner();
            }
            return;
        };
        let s = &report.summary;
        let t = report.thresholds;
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{} files · {} lines · {} functions · mean complexity {:.1} · max {}",
                s.files, s.lines, s.functions, s.average_complexity, s.max_complexity
            ));
        });
        if s.unmeasured > 0 {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!(
                    "{} functions were analyzed by an older version without complexity; update the index (F5) to measure them.",
                    s.unmeasured
                ),
            );
        }
        ui.horizontal_wrapped(|ui| {
            for (flag, count) in [
                (Flag::Complex, s.complex_functions),
                (Flag::Large, s.large_functions),
                (Flag::DeeplyNested, s.deeply_nested),
            ] {
                let text = RichText::new(format!("{count} {}", flag.label()));
                let text = if count > 0 {
                    text.color(ui.visuals().warn_fg_color)
                } else {
                    text.weak()
                };
                ui.label(text).on_hover_text(format!(
                    "Functions {} (metrics settings in repomap.toml)",
                    flag_text(flag, &t)
                ));
            }
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.health.tab, HealthTab::Functions, "Functions");
            ui.selectable_value(&mut self.health.tab, HealthTab::Files, "Files");
            ui.separator();
            ui.add(
                egui::TextEdit::singleline(&mut self.health.filter)
                    .hint_text("Filter by name or path")
                    .desired_width(200.0),
            );
            ui.checkbox(&mut self.health.flagged_only, "Flagged only");
        });
        let mut select = None;
        let mut open = None;
        let mut sort = None;
        egui::ScrollArea::both()
            .id_salt("health-scroll")
            .auto_shrink(false)
            .show(ui, |ui| match self.health.tab {
                HealthTab::Functions => {
                    let rows = visible_functions(&self.health, &report);
                    egui::Grid::new("health-functions")
                        .striped(true)
                        .num_columns(8)
                        .show(ui, |ui| {
                            for (label, column) in [
                                ("Complexity", Sort::Complexity),
                                ("Nesting", Sort::Nesting),
                                ("Lines", Sort::Lines),
                                ("Fan-in", Sort::FanIn),
                                ("Fan-out", Sort::FanOut),
                                ("Function", Sort::Name),
                            ] {
                                if header(ui, label, column, &self.health) {
                                    sort = Some(column);
                                }
                            }
                            ui.strong("Flags");
                            ui.strong("File");
                            ui.end_row();
                            for f in rows.iter().take(ROWS) {
                                number(
                                    ui,
                                    f.complexity,
                                    severity(ui, f.complexity, t.complex_function),
                                );
                                number(ui, f.nesting, severity(ui, f.nesting, t.deep_nesting));
                                number(
                                    ui,
                                    f.lines,
                                    (f.lines > t.large_function_lines)
                                        .then(|| ui.visuals().warn_fg_color),
                                );
                                number(ui, f.fan_in, None);
                                number(ui, f.fan_out, None);
                                let selected = self.selection.as_ref().and_then(|s| s.entity)
                                    == Some(f.entity);
                                let response = ui
                                    .selectable_label(selected, &f.qualified_name)
                                    .on_hover_text(format!(
                                        "{}:{}\nDouble-click to open the code",
                                        f.path, f.line
                                    ));
                                if response.clicked() {
                                    select = Some(function_selection(f));
                                }
                                if response.double_clicked() {
                                    open = Some((
                                        f.path.clone(),
                                        Some(f.line),
                                        Some(f.line + f.lines.saturating_sub(1)),
                                    ));
                                }
                                let flags: Vec<&str> = f.flags.iter().map(|x| x.label()).collect();
                                ui.weak(flags.join(", "));
                                ui.weak(format!("{}:{}", f.path, f.line));
                                ui.end_row();
                            }
                        });
                    if rows.len() > ROWS {
                        ui.weak(format!(
                            "and {} more; narrow the list with the filter",
                            rows.len() - ROWS
                        ));
                    }
                    if rows.is_empty() {
                        ui.weak("No measured functions match.");
                    }
                }
                HealthTab::Files => {
                    let rows = visible_files(&self.health, &report);
                    egui::Grid::new("health-files")
                        .striped(true)
                        .num_columns(7)
                        .show(ui, |ui| {
                            for (label, column) in [
                                ("Complexity", Sort::Complexity),
                                ("Max", Sort::Nesting),
                                ("Lines", Sort::Lines),
                                ("Fan-in", Sort::FanIn),
                                ("Fan-out", Sort::FanOut),
                                ("File", Sort::Name),
                            ] {
                                if header(ui, label, column, &self.health) {
                                    sort = Some(column);
                                }
                            }
                            ui.strong("Functions");
                            ui.end_row();
                            for f in rows.iter().take(ROWS) {
                                number(ui, f.complexity, None);
                                number(
                                    ui,
                                    f.max_complexity,
                                    severity(ui, f.max_complexity, t.complex_function),
                                );
                                number(ui, f.lines, None);
                                number(ui, f.fan_in, None);
                                number(ui, f.fan_out, None);
                                let selected = self.selection.as_ref().is_some_and(|s| {
                                    s.kind == "file" && s.path.as_deref() == Some(&f.path)
                                });
                                let response = ui
                                    .selectable_label(selected, &f.path)
                                    .on_hover_text("Double-click to open the code");
                                if response.clicked() {
                                    select = Some(file_selection(&f.path));
                                }
                                if response.double_clicked() {
                                    open = Some((f.path.clone(), None, None));
                                }
                                number(ui, f.functions, None);
                                ui.end_row();
                            }
                        });
                    if rows.len() > ROWS {
                        ui.weak(format!(
                            "and {} more; narrow the list with the filter",
                            rows.len() - ROWS
                        ));
                    }
                }
            });
        if let Some(column) = sort {
            if self.health.sort == column {
                self.health.descending = !self.health.descending;
            } else {
                self.health.sort = column;
                self.health.descending = column != Sort::Name;
            }
        }
        if let Some(selection) = select {
            self.selection = Some(selection);
        }
        if let Some((path, line, end)) = open {
            self.open_code(path, line, end);
        }
    }
}

/// A sortable column header; returns whether it was clicked.
fn header(ui: &mut egui::Ui, label: &str, column: Sort, state: &HealthState) -> bool {
    let text = if state.sort == column {
        format!("{label} {}", if state.descending { "v" } else { "^" })
    } else {
        label.to_owned()
    };
    ui.add(egui::Button::new(RichText::new(text).strong()).frame(false))
        .on_hover_text("Sort by this column")
        .clicked()
}
