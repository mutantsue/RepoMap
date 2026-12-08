//! Changes view: the difference between two revisions as files, symbols,
//! and relationships, and the same changes marked on the architecture graph.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{self, RichText};
use repomap_engine::{Change, DiffReport, DiffRequest, SnapshotDiff, SnapshotRef};

use crate::app::{App, Job, Query, Selection, View};
use crate::graph::ChangeMark;

/// Rows listed per table before "show more".
pub const PAGE: usize = 200;

/// Tables of the changes view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChangesTab {
    /// Changed files.
    #[default]
    Files,
    /// Changed declarations.
    Symbols,
    /// Added and removed relationships.
    Edges,
}

/// State of the changes view.
#[derive(Debug, Default)]
pub struct ChangesState {
    /// The last comparison.
    pub report: Option<Arc<DiffReport>>,
    /// Which comparison of a merge is shown (one per parent).
    pub entry: usize,
    /// Visible table.
    pub tab: ChangesTab,
    /// Text that filters rows by path or name.
    pub filter: String,
    /// Rows shown per table.
    pub limit: usize,
    /// Whether the graph shows these changes.
    pub on_graph: bool,
}

/// Badge for a change, readable without colour.
pub fn badge(change: Change) -> &'static str {
    match change {
        Change::Added => "+",
        Change::Removed => "-",
        Change::Modified => "~",
        Change::Renamed => "R",
        Change::Moved => "M",
    }
}

/// Graph mark for a change.
pub fn mark(change: Change) -> ChangeMark {
    match change {
        Change::Added => ChangeMark::Added,
        Change::Removed => ChangeMark::Removed,
        Change::Modified | Change::Renamed | Change::Moved => ChangeMark::Changed,
    }
}

/// Marks for every graph node a diff touches, at every level: files by
/// path, symbols by `path#qualified_name`, and the modules and packages
/// that contain changed files.
pub fn graph_marks(diff: &SnapshotDiff) -> HashMap<String, ChangeMark> {
    let mut marks: HashMap<String, ChangeMark> = HashMap::new();
    let mut put = |id: String, mark: ChangeMark| {
        marks
            .entry(id)
            .and_modify(|existing| *existing = existing.merge(mark))
            .or_insert(mark);
    };
    let display = |path: &std::path::Path| path.to_string_lossy().replace('\\', "/");
    for file in &diff.files {
        let path = display(&file.path);
        let file_mark = mark(file.change);
        put(path.clone(), file_mark);
        let module = path.rsplit_once('/').map_or(".", |(dir, _)| dir).to_owned();
        let package = path.split_once('/').map_or(".", |(top, _)| top).to_owned();
        // A directory that gained a file still existed before, unless every
        // change in it is an addition; merge() turns mixed marks into
        // "changed".
        put(module.clone(), file_mark);
        if package != module {
            put(package, file_mark);
        }
    }
    for symbol in &diff.symbols {
        if let Some(path) = &symbol.path {
            put(
                format!("{}#{}", display(path), symbol.qualified_name),
                mark(symbol.change),
            );
        }
    }
    marks
}

impl App {
    /// Compares the selected base and target in the background.
    pub(crate) fn run_diff(&mut self) {
        let request = DiffRequest {
            from: self.compare.from(),
            to: self.compare.to(),
            parents: false,
        };
        let title = format!("Comparing {}", self.compare.describe());
        self.changes.entry = 0;
        self.view = View::Changes;
        self.run_task(Query::Diff, title, move |engine, root, context| {
            context.progress("Resolving revisions", None);
            let (config, _) = engine.load_config(Some(root), None)?;
            let report = engine.diff(root, &config, &request, context.cancel_token())?;
            Ok(Job::Diff(Arc::new(report)))
        });
    }

    /// Stores a finished comparison.
    pub(crate) fn apply_diff(&mut self, report: Arc<DiffReport>) {
        let analyzed = report
            .diffs
            .iter()
            .any(|entry| entry.from.analyzed_now || entry.to.analyzed_now);
        self.changes.report = Some(report);
        self.changes.limit = PAGE;
        self.update_graph_marks();
        if analyzed {
            // New snapshots were stored; show them in History.
            self.refresh_project();
        }
    }

    /// Puts (or clears) the comparison's marks on the architecture graph.
    pub(crate) fn update_graph_marks(&mut self) {
        let marks = match (&self.changes.report, self.changes.on_graph) {
            (Some(report), true) => report
                .diffs
                .get(self.changes.entry)
                .map(|entry| graph_marks(&entry.diff))
                .unwrap_or_default(),
            _ => HashMap::new(),
        };
        self.architecture.canvas.marks = Arc::new(marks);
    }

    /// The changes view.
    pub(crate) fn changes_view(&mut self, ui: &mut egui::Ui) {
        ui.heading("Changes");
        self.compare_bar(ui);
        let Some(report) = self.changes.report.clone() else {
            ui.add_space(8.0);
            if self.querying(Query::Diff) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Comparing… revisions without a snapshot are analyzed first.");
                });
            } else {
                ui.label(
                    "Pick a base and a target (in History, or type them) and press Compare. \
                     With no input, HEAD is compared with the working tree.",
                );
            }
            return;
        };
        if report.diffs.is_empty() {
            ui.label("Nothing to compare.");
            return;
        }
        if report.diffs.len() > 1 {
            ui.horizontal(|ui| {
                ui.label("Parent");
                for (index, entry) in report.diffs.iter().enumerate() {
                    if ui
                        .selectable_label(self.changes.entry == index, revision(&entry.from))
                        .clicked()
                    {
                        self.changes.entry = index;
                        self.update_graph_marks();
                    }
                }
            });
        }
        let entry = &report.diffs[self.changes.entry.min(report.diffs.len() - 1)];
        let diff = &entry.diff;
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{} (snapshot #{}) -> {} (snapshot #{})",
                revision(&entry.from),
                entry.from.snapshot,
                revision(&entry.to),
                entry.to.snapshot
            ));
            for side in [&entry.from, &entry.to] {
                if side.analyzed_now {
                    ui.weak(format!("{} analyzed now", revision(side)));
                }
            }
        });
        ui.horizontal(|ui| {
            for (tab, label, counts) in [
                (ChangesTab::Files, "Files", &diff.file_counts),
                (ChangesTab::Symbols, "Symbols", &diff.symbol_counts),
                (ChangesTab::Edges, "Relationships", &diff.edge_counts),
            ] {
                let text = format!(
                    "{label}  +{} -{} ~{}",
                    counts.added, counts.removed, counts.changed
                );
                if ui.selectable_label(self.changes.tab == tab, text).clicked() {
                    self.changes.tab = tab;
                    self.changes.limit = PAGE;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.changes.filter)
                    .hint_text("Filter by path or name")
                    .desired_width(240.0),
            );
            if ui
                .checkbox(&mut self.changes.on_graph, "Mark on graph")
                .on_hover_text(
                    "Outline changed files, modules, packages, and symbols in Architecture",
                )
                .changed()
            {
                self.update_graph_marks();
            }
            if ui.button("Show in graph").clicked() {
                self.changes.on_graph = true;
                self.update_graph_marks();
                self.view = View::Architecture;
            }
        });
        legend(ui);
        ui.separator();
        let filter = self.changes.filter.trim().to_lowercase();
        let keep = |text: &str| filter.is_empty() || text.to_lowercase().contains(&filter);
        let limit = self.changes.limit.max(PAGE);
        let mut select = None;
        let mut open = None;
        let mut more = false;
        egui::ScrollArea::vertical()
            .id_salt("changes-scroll")
            .auto_shrink(false)
            .show(ui, |ui| match self.changes.tab {
                ChangesTab::Files => {
                    let rows: Vec<_> = diff
                        .files
                        .iter()
                        .filter(|file| keep(&file.path.to_string_lossy()))
                        .collect();
                    for file in rows.iter().take(limit) {
                        ui.horizontal(|ui| {
                            change_badge(ui, file.change);
                            let path = file.path.to_string_lossy().replace('\\', "/");
                            let response = ui.selectable_label(false, &path);
                            if let Some(old) = &file.old_path {
                                ui.weak(format!("from {}", old.display()));
                            }
                            let lines: u32 = file.hunks.iter().map(|h| h.new_lines).sum();
                            if !file.hunks.is_empty() {
                                ui.weak(format!("{} hunks, {lines} lines", file.hunks.len()));
                            }
                            if response.clicked() {
                                select = Some(Selection {
                                    kind: "file".to_owned(),
                                    label: path.clone(),
                                    path: Some(path.clone()),
                                    line: None,
                                    end_line: None,
                                    qualified_name: None,
                                    entity: Some(file.entity.get()),
                                });
                            }
                            if response.double_clicked() && file.change != Change::Removed {
                                let line = file.hunks.first().map(|h| h.new_start.max(1));
                                open = Some((path, line, None));
                            }
                        });
                    }
                    more = rows.len() > limit;
                }
                ChangesTab::Symbols => {
                    let rows: Vec<_> = diff
                        .symbols
                        .iter()
                        .filter(|symbol| {
                            keep(&symbol.qualified_name)
                                || symbol
                                    .path
                                    .as_ref()
                                    .is_some_and(|p| keep(&p.to_string_lossy()))
                        })
                        .collect();
                    for symbol in rows.iter().take(limit) {
                        ui.horizontal(|ui| {
                            change_badge(ui, symbol.change);
                            if let Some(kind) = symbol.kind {
                                ui.weak(kind.as_str());
                            }
                            let response = ui.selectable_label(false, &symbol.qualified_name);
                            if let Some(old) = &symbol.old_qualified_name {
                                ui.weak(format!("was {old}"));
                            }
                            let mut parts = Vec::new();
                            if symbol.signature_changed {
                                parts.push("signature");
                            }
                            if symbol.body_changed {
                                parts.push("body");
                            }
                            if !parts.is_empty() {
                                ui.weak(parts.join(" + "));
                            }
                            let path = symbol
                                .path
                                .as_ref()
                                .map(|p| p.to_string_lossy().replace('\\', "/"));
                            if let Some(path) = &path {
                                ui.weak(path);
                            }
                            let (line, end_line) = symbol
                                .lines
                                .map_or((None, None), |(s, e)| (Some(s), Some(e)));
                            if response.clicked() {
                                select = Some(Selection {
                                    kind: symbol.kind.map_or("symbol", |k| k.as_str()).to_owned(),
                                    label: symbol.qualified_name.clone(),
                                    path: path.clone(),
                                    line,
                                    end_line,
                                    qualified_name: Some(symbol.qualified_name.clone()),
                                    entity: (symbol.change != Change::Removed)
                                        .then(|| symbol.entity.get()),
                                });
                            }
                            if response.double_clicked()
                                && symbol.change != Change::Removed
                                && let Some(path) = path
                            {
                                open = Some((path, line, end_line));
                            }
                        });
                    }
                    more = rows.len() > limit;
                }
                ChangesTab::Edges => {
                    let rows: Vec<_> = diff
                        .edges
                        .iter()
                        .filter(|edge| keep(&edge.source) || keep(&edge.target))
                        .collect();
                    for edge in rows.iter().take(limit) {
                        ui.horizontal(|ui| {
                            change_badge(ui, edge.change);
                            ui.label(&edge.source);
                            ui.weak(format!("-{}->", edge.kind.as_str()));
                            ui.label(&edge.target);
                        });
                    }
                    more = rows.len() > limit;
                }
            });
        if more && ui.button("Show more").clicked() {
            self.changes.limit = limit + PAGE;
        }
        if let Some(selection) = select {
            self.selection = Some(selection);
        }
        if let Some((path, line, end_line)) = open {
            self.open_code(path, line, end_line);
        }
    }
}

fn revision(side: &SnapshotRef) -> String {
    let revision = &side.revision;
    if revision.len() == 40 && revision.chars().all(|c| c.is_ascii_hexdigit()) {
        crate::display::short_commit(revision).to_owned()
    } else {
        revision.clone()
    }
}

fn change_badge(ui: &mut egui::Ui, change: Change) {
    let color = mark(change).color(ui.visuals().dark_mode);
    ui.label(
        RichText::new(format!("[{}]", badge(change)))
            .monospace()
            .color(color),
    )
    .on_hover_text(format!("{change:?}").to_lowercase());
}

/// Explains the badges.
pub fn legend(ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        for change in [
            Change::Added,
            Change::Removed,
            Change::Modified,
            Change::Renamed,
            Change::Moved,
        ] {
            change_badge(ui, change);
            ui.weak(format!("{change:?}").to_lowercase());
        }
    });
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use repomap_core::EntityId;
    use repomap_engine::{FileChange, SourceState, SymbolChange};

    use super::*;

    fn file(path: &str, change: Change) -> FileChange {
        FileChange {
            path: PathBuf::from(path),
            old_path: None,
            change,
            content_changed: true,
            entity: EntityId::new(1),
            source: SourceState::NotNeeded,
            hunks: Vec::new(),
        }
    }

    #[test]
    fn marks_cover_every_graph_level() {
        let diff = SnapshotDiff {
            files: vec![
                file("src/core/a.rs", Change::Added),
                file("src/core/b.rs", Change::Added),
                file("src/ui/c.rs", Change::Modified),
                file("README.md", Change::Removed),
            ],
            symbols: vec![SymbolChange {
                entity: EntityId::new(9),
                kind: None,
                qualified_name: "Store::load".to_owned(),
                old_qualified_name: None,
                path: Some(PathBuf::from("src/ui/c.rs")),
                old_path: None,
                change: Change::Modified,
                signature_changed: true,
                body_changed: false,
                lines: Some((3, 9)),
                changed_lines: Vec::new(),
            }],
            ..SnapshotDiff::default()
        };
        let marks = graph_marks(&diff);
        assert_eq!(marks["src/core/a.rs"], ChangeMark::Added);
        assert_eq!(marks["src/core"], ChangeMark::Added);
        assert_eq!(marks["src/ui"], ChangeMark::Changed);
        assert_eq!(marks["src"], ChangeMark::Changed);
        assert_eq!(marks["."], ChangeMark::Removed);
        assert_eq!(marks["src/ui/c.rs#Store::load"], ChangeMark::Changed);
    }

    #[test]
    fn badges_are_distinct() {
        let all = [
            Change::Added,
            Change::Removed,
            Change::Modified,
            Change::Renamed,
            Change::Moved,
        ];
        let badges: std::collections::HashSet<_> = all.into_iter().map(badge).collect();
        assert_eq!(badges.len(), all.len());
    }
}
