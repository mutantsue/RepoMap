//! Search view: names, paths, and identifier words, or code text.

use std::time::{Duration, Instant};

use eframe::egui::{self, Key};
use repomap_core::Budget;
use repomap_engine::{CodeSearchReport, SearchReport, SearchRequest};

use crate::app::{App, Job, Query, Selection, View};

/// Pause after typing before a query runs.
pub const DEBOUNCE: Duration = Duration::from_millis(250);
/// Results requested per page.
pub const PAGE: usize = 50;
/// Code matches returned at most.
pub const CODE_MATCHES: usize = 500;

/// Kinds offered in the filter, in menu order.
pub const KINDS: [&str; 10] = [
    "file",
    "function",
    "method",
    "class",
    "struct",
    "enum",
    "trait",
    "interface",
    "constant",
    "module",
];

/// Results of the last search.
#[derive(Debug, Clone)]
pub enum SearchResults {
    /// Name and path matches.
    Names(SearchReport),
    /// Text matches.
    Code(CodeSearchReport),
}

impl SearchResults {
    fn rows(&self) -> usize {
        match self {
            Self::Names(report) => report.results.len(),
            Self::Code(report) => report.matches.len(),
        }
    }
}

/// Parameters of a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchParams {
    /// Query text.
    pub text: String,
    /// Search code text instead of names.
    pub code: bool,
    /// Kind filter (name search only).
    pub kind: Option<String>,
    /// Results requested.
    pub limit: usize,
}

/// State of the search view.
#[derive(Debug, Default)]
pub struct SearchState {
    /// Query text being edited.
    pub text: String,
    /// Search code text instead of names.
    pub code: bool,
    /// Kind filter.
    pub kind: Option<String>,
    /// Results requested.
    pub limit: usize,
    /// Results of the last completed search.
    pub results: Option<SearchResults>,
    /// Parameters of the last search started.
    pub issued: Option<SearchParams>,
    /// When the pending (debounced) search should start.
    pub due: Option<Instant>,
    /// Move keyboard focus to the query field on the next frame.
    pub focus_field: bool,
    /// Row selected with the keyboard or mouse.
    pub cursor: Option<usize>,
}

impl SearchState {
    fn params(&self) -> SearchParams {
        SearchParams {
            text: self.text.trim().to_owned(),
            code: self.code,
            kind: if self.code { None } else { self.kind.clone() },
            limit: self.limit.max(PAGE),
        }
    }
}

impl App {
    /// Starts a search for the current query immediately.
    pub fn search_now(&mut self) {
        self.search.due = None;
        let params = self.search.params();
        if params.text.is_empty() {
            self.search.results = None;
            self.search.issued = None;
            return;
        }
        if self.search.issued.as_ref() == Some(&params) && self.search.results.is_some() {
            return;
        }
        self.search.issued = Some(params.clone());
        let title = format!("Searching for {:?}", params.text);
        self.run_query(Query::Search, title, move |engine, root, context| {
            let results = if params.code {
                let budget = Budget::default()
                    .with_paths(CODE_MATCHES)
                    .with_cancel(context.cancel_token().clone());
                SearchResults::Code(engine.search_code(root, &params.text, &budget)?)
            } else {
                let request = SearchRequest {
                    text: params.text.clone(),
                    kinds: params.kind.iter().cloned().collect(),
                    limit: params.limit,
                    offset: 0,
                };
                SearchResults::Names(engine.search(root, &request)?)
            };
            Ok(Job::Search(results))
        });
    }

    pub(crate) fn search_view(&mut self, ui: &mut egui::Ui) {
        ui.heading("Search");
        ui.add_space(4.0);
        let mut changed = false;
        let mut submit = false;
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.search.text)
                    .hint_text(if self.search.code {
                        "text to find in files"
                    } else {
                        "name, path, or words (camelCase is split)"
                    })
                    .desired_width((ui.available_width() - 330.0).max(160.0)),
            );
            if std::mem::take(&mut self.search.focus_field) {
                field.request_focus();
            }
            changed |= field.changed();
            submit |= field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            changed |= ui.checkbox(&mut self.search.code, "Code text").changed();
            ui.add_enabled_ui(!self.search.code, |ui| {
                let selected = self.search.kind.as_deref().unwrap_or("any kind").to_owned();
                egui::ComboBox::from_id_salt("search-kind")
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        changed |= ui
                            .selectable_value(&mut self.search.kind, None, "any kind")
                            .changed();
                        for kind in KINDS {
                            changed |= ui
                                .selectable_value(
                                    &mut self.search.kind,
                                    Some(kind.to_owned()),
                                    kind,
                                )
                                .changed();
                        }
                    });
            });
        });
        if changed {
            self.search.limit = PAGE;
            self.search.cursor = None;
            self.search.due = Some(Instant::now() + DEBOUNCE);
        }
        if submit {
            if self.search.cursor.is_some() {
                self.open_search_row();
            } else {
                self.search_now();
            }
        }
        if let Some(due) = self.search.due {
            let now = Instant::now();
            if now >= due {
                self.search_now();
            } else {
                ui.ctx().request_repaint_after(due - now);
            }
        }
        self.search_keys(ui);
        ui.add_space(6.0);
        self.search_results(ui);
    }

    fn search_keys(&mut self, ui: &egui::Ui) {
        let Some(results) = &self.search.results else {
            return;
        };
        let rows = results.rows();
        if rows == 0 {
            return;
        }
        let (down, up) = ui.input(|input| {
            (
                input.key_pressed(Key::ArrowDown),
                input.key_pressed(Key::ArrowUp),
            )
        });
        if down {
            self.search.cursor = Some(self.search.cursor.map_or(0, |row| (row + 1).min(rows - 1)));
            self.select_search_row();
        }
        if up {
            self.search.cursor = Some(self.search.cursor.map_or(0, |row| row.saturating_sub(1)));
            self.select_search_row();
        }
    }

    fn search_results(&mut self, ui: &mut egui::Ui) {
        let Some(results) = &self.search.results else {
            if self.search.text.trim().is_empty() {
                ui.weak("Type to search. Up and Down move through results; Enter opens one.");
            }
            return;
        };
        let mut clicked = None;
        let mut opened = None;
        let mut more = false;
        let cursor = self.search.cursor;
        match results {
            SearchResults::Names(report) => {
                let mut summary = format!("{} of {} results", report.results.len(), report.total);
                if report.stale {
                    summary.push_str(" (index is being updated; results may be stale)");
                }
                ui.weak(summary);
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        egui::Grid::new("search-names")
                            .num_columns(3)
                            .striped(true)
                            .show(ui, |ui| {
                                for (row, result) in report.results.iter().enumerate() {
                                    let response =
                                        ui.selectable_label(cursor == Some(row), &result.name);
                                    if cursor == Some(row) {
                                        response.scroll_to_me(None);
                                    }
                                    if response.clicked() {
                                        clicked = Some(row);
                                    }
                                    if response.double_clicked() {
                                        opened = Some(row);
                                    }
                                    ui.weak(&result.kind);
                                    let place = match result.line {
                                        Some(line) => format!("{}:{line}", result.path),
                                        None => result.path.clone(),
                                    };
                                    ui.label(place);
                                    ui.end_row();
                                }
                            });
                        more =
                            report.results.len() < report.total && ui.button("Show more").clicked();
                    });
            }
            SearchResults::Code(report) => {
                let mut summary = format!(
                    "{} matches in {} files{}",
                    report.matches.len(),
                    report.files,
                    if report.case_sensitive {
                        " (case-sensitive)"
                    } else {
                        ""
                    }
                );
                if report.truncated.is_some() {
                    summary.push_str(", stopped at the match limit");
                }
                if !report.changed_since_snapshot.is_empty() {
                    summary.push_str(&format!(
                        "; {} changed files skipped (update the index)",
                        report.changed_since_snapshot.len()
                    ));
                }
                ui.weak(summary);
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        egui::Grid::new("search-code")
                            .num_columns(2)
                            .striped(true)
                            .show(ui, |ui| {
                                for (row, found) in report.matches.iter().enumerate() {
                                    let response = ui.selectable_label(
                                        cursor == Some(row),
                                        format!("{}:{}", found.path, found.line),
                                    );
                                    if cursor == Some(row) {
                                        response.scroll_to_me(None);
                                    }
                                    if response.clicked() {
                                        clicked = Some(row);
                                    }
                                    if response.double_clicked() {
                                        opened = Some(row);
                                    }
                                    ui.monospace(found.text.trim());
                                    ui.end_row();
                                }
                            });
                    });
            }
        }
        if more {
            self.search.limit += PAGE;
            self.search_now();
        }
        if let Some(row) = clicked {
            self.search.cursor = Some(row);
            self.select_search_row();
        }
        if let Some(row) = opened {
            self.search.cursor = Some(row);
            self.open_search_row();
        }
    }

    fn search_selection(&self) -> Option<Selection> {
        let row = self.search.cursor?;
        match self.search.results.as_ref()? {
            SearchResults::Names(report) => {
                let result = report.results.get(row)?;
                let file = result.kind == "file";
                Some(Selection {
                    kind: result.kind.clone(),
                    label: result.name.clone(),
                    path: Some(result.path.clone()),
                    line: result.line,
                    end_line: None,
                    qualified_name: (!file).then(|| result.qualified_name.clone()),
                    entity: Some(result.entity),
                })
            }
            SearchResults::Code(report) => {
                let found = report.matches.get(row)?;
                Some(Selection {
                    kind: "file".to_owned(),
                    label: found.path.clone(),
                    path: Some(found.path.clone()),
                    line: u32::try_from(found.line).ok(),
                    end_line: None,
                    qualified_name: None,
                    entity: None,
                })
            }
        }
    }

    fn select_search_row(&mut self) {
        if let Some(selection) = self.search_selection() {
            self.selection = Some(selection);
        }
    }

    fn open_search_row(&mut self) {
        if let Some(selection) = self.search_selection() {
            self.selection = Some(selection.clone());
            if let Some(path) = &selection.path {
                self.open_code(path.clone(), selection.line, None);
            }
        }
    }

    /// Switches to the search view and focuses its query field.
    pub fn focus_search(&mut self) {
        self.view = View::Search;
        self.search.focus_field = true;
    }
}
