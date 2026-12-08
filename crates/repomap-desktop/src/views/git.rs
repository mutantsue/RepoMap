//! Git view: how often files change, which complex files change most
//! (hotspots), and how code health differs from another branch or commit.

use std::sync::Arc;

use eframe::egui::{self, RichText};
use repomap_engine::{MetricsReport, MetricsRequest};

use crate::app::{App, Job, Query};
use crate::display;
use crate::views::health::{ROWS, file_selection, severity};

/// Rows of the change frequency and hotspot lists.
const TOP: usize = 20;

/// State of the Git view.
#[derive(Debug, Default)]
pub struct GitState {
    /// Revision to compare with, as typed.
    pub compare: String,
    /// The comparison on screen: the current snapshot measured against
    /// that revision.
    pub comparison: Option<Arc<MetricsReport>>,
}

impl GitState {
    /// Keeps the revision and the comparison when the project reloads: the
    /// comparison says which snapshot it measured, and the view marks it
    /// out of date when that is no longer the current one.
    pub fn reloaded(self) -> Self {
        self
    }
}

fn when(seconds: i64) -> String {
    display::age(seconds.saturating_mul(1000), display::now_ms())
}

impl App {
    /// Measures the current snapshot against the typed revision.
    pub(crate) fn run_metrics_compare(&mut self) {
        let revision = self.git.compare.trim().to_owned();
        if revision.is_empty() {
            return;
        }
        let scope = self.health.key.clone().unwrap_or_default();
        self.git.comparison = None;
        self.run_task(
            Query::MetricsCompare,
            format!("Comparing code health with {revision}"),
            move |engine, root, context| {
                context.progress("Resolving revisions", None);
                let (config, _) = engine.load_config(Some(root), None)?;
                let request = MetricsRequest {
                    compare: Some(revision),
                    scope: (!scope.is_empty()).then(|| scope.into()),
                    limit: ROWS,
                    history_commits: Some(0),
                    ..MetricsRequest::default()
                };
                let report = engine.metrics(root, &config, &request, context.cancel_token())?;
                Ok(Job::MetricsCompare(Arc::new(report)))
            },
        );
    }

    /// Stores a finished comparison.
    pub(crate) fn apply_metrics_compare(&mut self, report: Arc<MetricsReport>) {
        let analyzed = report
            .comparison
            .as_ref()
            .is_some_and(|c| c.base.analyzed_now);
        self.git.comparison = Some(report);
        if analyzed {
            // A commit was analyzed; show its snapshot in History.
            self.refresh_project();
        }
    }

    /// The Git view.
    pub(crate) fn git_view(&mut self, ui: &mut egui::Ui) {
        ui.heading("Git");
        self.scope_bar(ui);
        self.ensure_metrics();
        let Some(report) = self.health.report.clone() else {
            if self.querying(Query::Metrics) {
                ui.spinner();
            }
            return;
        };
        let threshold = report.thresholds.complex_function;
        let mut select = None;
        egui::ScrollArea::vertical()
            .id_salt("git-scroll")
            .auto_shrink(false)
            .show(ui, |ui| {
                match (&report.history, &report.history_note) {
                    (Some(h), _) => {
                        let mut line = format!(
                            "{} commits from {}",
                            h.commits,
                            display::short_commit(&h.head)
                        );
                        if let (Some(oldest), Some(newest)) = (h.oldest, h.newest) {
                            line.push_str(&format!(", {} to {}", when(oldest), when(newest)));
                        }
                        if h.merges > 0 {
                            line.push_str(&format!("; {} merges not counted", h.merges));
                        }
                        if h.truncated {
                            line.push_str("; older history not read (metrics.history_commits)");
                        }
                        ui.label(line);
                    }
                    (None, Some(note)) => {
                        ui.label(format!("No change frequency: {note}."));
                    }
                    (None, None) => {}
                }
                egui::CollapsingHeader::new("Compare with a branch or commit")
                    .default_open(true)
                    .show(ui, |ui| {
                        self.compare_section(ui, &mut select);
                    });
                egui::CollapsingHeader::new(format!("Hotspots ({})", report.hotspots.len().min(TOP)))
                    .default_open(true)
                    .show(ui, |ui| {
                        if report.hotspots.is_empty() {
                            ui.weak("No measured file changed in the history read.");
                            return;
                        }
                        ui.weak("Files that are both complex and often changed: changes × total complexity.");
                        let top = report.hotspots.first().map_or(1.0, |f| f.hotspot.max(1.0));
                        egui::Grid::new("git-hotspots").striped(true).show(ui, |ui| {
                            ui.strong("Score");
                            ui.strong("");
                            ui.strong("Changes");
                            ui.strong("Complexity");
                            ui.strong("File");
                            ui.end_row();
                            for f in report.hotspots.iter().take(TOP) {
                                ui.monospace(format!("{:.0}", f.hotspot));
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2(120.0, 10.0),
                                    egui::Sense::hover(),
                                );
                                let width = (f.hotspot / top) as f32 * rect.width();
                                let bar = egui::Rect::from_min_size(rect.min, egui::vec2(width.max(1.0), rect.height()));
                                ui.painter().rect_filled(bar, 2.0, ui.visuals().warn_fg_color);
                                ui.monospace(f.changes.to_string());
                                let color = severity(ui, f.max_complexity, threshold);
                                let text = RichText::new(format!("{} (max {})", f.complexity, f.max_complexity)).monospace();
                                ui.label(match color { Some(c) => text.color(c), None => text });
                                if ui.selectable_label(false, &f.path).clicked() {
                                    select = Some(file_selection(&f.path));
                                }
                                ui.end_row();
                            }
                        });
                    });
                egui::CollapsingHeader::new("Change frequency")
                    .default_open(true)
                    .show(ui, |ui| {
                        let mut changed: Vec<_> = report.files.iter().filter(|f| f.changes > 0).collect();
                        changed.sort_by(|a, b| b.changes.cmp(&a.changes).then_with(|| a.path.cmp(&b.path)));
                        if changed.is_empty() {
                            ui.weak("No file in scope changed in the history read.");
                            return;
                        }
                        egui::Grid::new("git-churn").striped(true).show(ui, |ui| {
                            ui.strong("Changes");
                            ui.strong("Last change");
                            ui.strong("Lines");
                            ui.strong("File");
                            ui.end_row();
                            for f in changed.iter().take(TOP) {
                                ui.monospace(f.changes.to_string());
                                ui.monospace(f.last_change.map(when).unwrap_or_default());
                                ui.monospace(f.lines.to_string());
                                if ui.selectable_label(false, &f.path).clicked() {
                                    select = Some(file_selection(&f.path));
                                }
                                ui.end_row();
                            }
                        });
                        if changed.len() > TOP {
                            ui.weak(format!("and {} more", changed.len() - TOP));
                        }
                    });
            });
        if let Some(selection) = select {
            self.selection = Some(selection);
        }
    }

    fn compare_section(&mut self, ui: &mut egui::Ui, select: &mut Option<crate::app::Selection>) {
        ui.horizontal(|ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.git.compare)
                    .hint_text("main, v1.2, HEAD~10, snap:3")
                    .desired_width(200.0),
            );
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let running = self.querying(Query::MetricsCompare);
            let ready = !running && !self.git.compare.trim().is_empty();
            if (ui
                .add_enabled(ready, egui::Button::new("Compare"))
                .clicked()
                || (enter && ready))
                && ready
            {
                self.run_metrics_compare();
            }
            if running {
                ui.spinner();
            }
        });
        ui.weak("A revision that was never analyzed is analyzed from Git objects first.");
        let Some(report) = self.git.comparison.clone() else {
            return;
        };
        let Some(c) = &report.comparison else {
            return;
        };
        let (a, b) = (&c.summary, &report.summary);
        let base = c
            .base
            .git_commit
            .as_deref()
            .map(|oid| format!(" ({})", display::short_commit(oid)))
            .unwrap_or_default();
        ui.label(format!(
            "{}{base} -> snap:{}",
            c.base.revision, report.target.snapshot
        ));
        let current = self.health.report.as_ref().map(|r| r.target.snapshot);
        if current.is_some_and(|id| id != report.target.snapshot) {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "The project changed since this comparison; compare again to update it.",
            );
        }
        egui::Grid::new("git-compare-summary").show(ui, |ui| {
            for (label, before, after) in [
                (
                    "Functions",
                    a.functions.to_string(),
                    b.functions.to_string(),
                ),
                (
                    "Mean complexity",
                    format!("{:.2}", a.average_complexity),
                    format!("{:.2}", b.average_complexity),
                ),
                (
                    "Max complexity",
                    a.max_complexity.to_string(),
                    b.max_complexity.to_string(),
                ),
                (
                    "Complex",
                    a.complex_functions.to_string(),
                    b.complex_functions.to_string(),
                ),
                (
                    "Large",
                    a.large_functions.to_string(),
                    b.large_functions.to_string(),
                ),
                (
                    "Deeply nested",
                    a.deeply_nested.to_string(),
                    b.deeply_nested.to_string(),
                ),
            ] {
                ui.label(label);
                ui.monospace(before);
                ui.label("->");
                ui.monospace(after);
                ui.end_row();
            }
        });
        if c.summary.unmeasured > 0 {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!(
                    "{} functions of {} were analyzed by an older version without complexity; they are left out of the comparison.",
                    c.summary.unmeasured, c.base.revision
                ),
            );
        }
        if c.functions.is_empty() {
            ui.weak("No function changed complexity.");
            return;
        }
        ui.strong(format!(
            "Functions whose complexity changed ({})",
            c.changed
        ));
        egui::Grid::new("git-compare-functions")
            .striped(true)
            .show(ui, |ui| {
                for d in &c.functions {
                    let change = d.complexity_change();
                    let text = RichText::new(format!("{change:+}")).monospace();
                    ui.label(if change > 0 {
                        text.color(ui.visuals().warn_fg_color)
                    } else {
                        text
                    });
                    let show = |v: Option<u32>| v.map_or("-".to_owned(), |v| v.to_string());
                    ui.monospace(format!("{} -> {}", show(d.before), show(d.after)));
                    let response = ui
                        .selectable_label(false, &d.qualified_name)
                        .on_hover_text(&d.path);
                    if response.clicked() {
                        let current = report.functions.iter().find(|f| f.entity == d.entity);
                        *select = Some(match current {
                            Some(f) => crate::views::health::function_selection(f),
                            None => file_selection(&d.path),
                        });
                    }
                    ui.weak(&d.path);
                    ui.end_row();
                }
            });
        if c.changed > c.functions.len() {
            ui.weak(format!("and {} more", c.changed - c.functions.len()));
        }
    }
}
