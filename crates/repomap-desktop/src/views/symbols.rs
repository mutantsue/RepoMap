//! Symbols view: the project tree down to declarations.

use std::collections::BTreeMap;
use std::sync::Arc;

use eframe::egui;
use repomap_engine::{FileOutline, OutlineEntry, OutlineReport};

use crate::app::{App, Job, Query, Selection};

/// Rows shown at most when filtering.
pub const FILTER_ROWS: usize = 500;

/// A directory of the project tree.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DirTree {
    /// Directory name (empty for the root).
    pub name: String,
    /// Path from the root (empty for the root).
    pub path: String,
    /// Subdirectories by name.
    pub dirs: Vec<DirTree>,
    /// Indices of files directly inside, into the outline's file list.
    pub files: Vec<usize>,
}

impl DirTree {
    /// Builds the directory tree of an outline.
    pub fn build(outline: &OutlineReport) -> Self {
        #[derive(Default)]
        struct Builder {
            dirs: BTreeMap<String, Builder>,
            files: Vec<usize>,
        }
        let mut root = Builder::default();
        for (index, file) in outline.files.iter().enumerate() {
            let mut node = &mut root;
            let mut parts: Vec<&str> = file.path.split('/').collect();
            parts.pop();
            for part in parts {
                node = node.dirs.entry(part.to_owned()).or_default();
            }
            node.files.push(index);
        }
        fn finish(name: String, path: String, builder: Builder) -> DirTree {
            DirTree {
                dirs: builder
                    .dirs
                    .into_iter()
                    .map(|(child, sub)| {
                        let child_path = if path.is_empty() {
                            child.clone()
                        } else {
                            format!("{path}/{child}")
                        };
                        finish(child, child_path, sub)
                    })
                    .collect(),
                files: builder.files,
                name,
                path,
            }
        }
        finish(String::new(), String::new(), root)
    }
}

/// State of the symbols view.
#[derive(Debug, Default)]
pub struct SymbolsState {
    /// The outline of the current snapshot.
    pub outline: Option<Arc<OutlineReport>>,
    /// Its directory tree.
    pub tree: Option<DirTree>,
    /// Filter text.
    pub filter: String,
}

/// Short tag for a declaration kind.
pub fn kind_tag(kind: &str) -> &'static str {
    match kind {
        "function" => "fn",
        "method" => "method",
        "class" => "class",
        "struct" => "struct",
        "enum" => "enum",
        "variant" => "variant",
        "trait" => "trait",
        "interface" => "interface",
        "impl" => "impl",
        "type_alias" => "type",
        "constant" => "const",
        "variable" => "var",
        "field" => "field",
        "module" => "mod",
        "macro" => "macro",
        _ => "symbol",
    }
}

fn symbol_selection(file: &FileOutline, entry: &OutlineEntry) -> Selection {
    Selection {
        kind: entry.symbol_kind.clone(),
        label: entry.name.clone(),
        path: Some(file.path.clone()),
        line: entry.line,
        end_line: entry.end_line,
        qualified_name: Some(entry.qualified_name.clone()),
        entity: Some(entry.entity),
    }
}

fn file_selection(file: &FileOutline) -> Selection {
    Selection {
        kind: "file".to_owned(),
        label: file.path.clone(),
        path: Some(file.path.clone()),
        line: None,
        end_line: None,
        qualified_name: None,
        entity: Some(file.entity),
    }
}

/// What a click in the tree asks for.
enum Action {
    Select(Selection),
    Open(Selection),
}

impl App {
    /// Loads the outline of the current snapshot unless it is loaded.
    pub fn load_outline(&mut self) {
        if self.symbols.outline.is_some() || self.querying(Query::Outline) {
            return;
        }
        self.run_query(Query::Outline, "Loading symbols", |engine, root, _| {
            Ok(Job::Outline(Arc::new(engine.outline(root)?)))
        });
    }

    pub(crate) fn symbols_view(&mut self, ui: &mut egui::Ui) {
        ui.heading("Symbols");
        ui.add_space(4.0);
        self.load_outline();
        let Some(outline) = self.symbols.outline.clone() else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading symbols…");
            });
            return;
        };
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.symbols.filter)
                    .hint_text("filter files and symbols")
                    .desired_width(320.0),
            );
            let symbols: usize = outline.files.iter().map(|file| file.symbols.len()).sum();
            ui.weak(format!("{} files, {symbols} symbols", outline.files.len()));
        });
        ui.add_space(4.0);
        let selected = self.selection.clone();
        let mut action = None;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                let filter = self.symbols.filter.trim().to_lowercase();
                if filter.is_empty() {
                    if let Some(tree) = &self.symbols.tree {
                        dir_ui(ui, &outline, tree, selected.as_ref(), &mut action, true);
                    }
                } else {
                    filtered_ui(ui, &outline, &filter, selected.as_ref(), &mut action);
                }
            });
        match action {
            Some(Action::Select(selection)) => self.selection = Some(selection),
            Some(Action::Open(selection)) => {
                if let Some(path) = selection.path.clone() {
                    self.open_code(path, selection.line, selection.end_line);
                }
                self.selection = Some(selection);
            }
            None => {}
        }
    }
}

fn dir_ui(
    ui: &mut egui::Ui,
    outline: &OutlineReport,
    tree: &DirTree,
    selected: Option<&Selection>,
    action: &mut Option<Action>,
    root: bool,
) {
    let body = |ui: &mut egui::Ui, action: &mut Option<Action>| {
        for dir in &tree.dirs {
            dir_ui(ui, outline, dir, selected, action, false);
        }
        for &index in &tree.files {
            file_ui(ui, &outline.files[index], selected, action);
        }
    };
    if root {
        body(ui, action);
    } else {
        egui::CollapsingHeader::new(format!("{}/", tree.name))
            .id_salt(("dir", &tree.path))
            .show(ui, |ui| body(ui, action));
    }
}

fn file_ui(
    ui: &mut egui::Ui,
    file: &FileOutline,
    selected: Option<&Selection>,
    action: &mut Option<Action>,
) {
    let name = file.path.rsplit('/').next().unwrap_or(&file.path);
    let header = egui::CollapsingHeader::new(name)
        .id_salt(("file", &file.path))
        .show(ui, |ui| {
            if file.symbols.is_empty() {
                ui.weak("no declarations");
            }
            for entry in &file.symbols {
                symbol_row(ui, file, entry, selected, action);
            }
        });
    let response = header.header_response.on_hover_text(&file.path);
    response.context_menu(|ui| {
        if ui.button("Open source").clicked() {
            *action = Some(Action::Open(file_selection(file)));
            ui.close();
        }
        if ui.button("Select").clicked() {
            *action = Some(Action::Select(file_selection(file)));
            ui.close();
        }
    });
}

fn symbol_row(
    ui: &mut egui::Ui,
    file: &FileOutline,
    entry: &OutlineEntry,
    selected: Option<&Selection>,
    action: &mut Option<Action>,
) {
    let is_selected = selected.is_some_and(|selection| {
        selection.path.as_deref() == Some(file.path.as_str())
            && selection.qualified_name.as_deref() == Some(entry.qualified_name.as_str())
    });
    ui.horizontal(|ui| {
        ui.add_space(entry.depth as f32 * 14.0);
        ui.weak(kind_tag(&entry.symbol_kind));
        let response =
            ui.selectable_label(is_selected, &entry.name)
                .on_hover_text(match entry.line {
                    Some(line) => format!("{} (line {line})", entry.qualified_name),
                    None => entry.qualified_name.clone(),
                });
        if response.double_clicked() {
            *action = Some(Action::Open(symbol_selection(file, entry)));
        } else if response.clicked() {
            *action = Some(Action::Select(symbol_selection(file, entry)));
        }
    });
}

fn filtered_ui(
    ui: &mut egui::Ui,
    outline: &OutlineReport,
    filter: &str,
    selected: Option<&Selection>,
    action: &mut Option<Action>,
) {
    let mut rows = 0;
    egui::Grid::new("symbols-filtered")
        .num_columns(3)
        .striped(true)
        .show(ui, |ui| {
            'files: for file in &outline.files {
                if file.path.to_lowercase().contains(filter) {
                    let response = ui.selectable_label(
                        selected.is_some_and(|selection| {
                            selection.kind == "file"
                                && selection.path.as_deref() == Some(file.path.as_str())
                        }),
                        &file.path,
                    );
                    if response.double_clicked() {
                        *action = Some(Action::Open(file_selection(file)));
                    } else if response.clicked() {
                        *action = Some(Action::Select(file_selection(file)));
                    }
                    ui.weak("file");
                    ui.label("");
                    ui.end_row();
                    rows += 1;
                }
                for entry in &file.symbols {
                    if rows >= FILTER_ROWS {
                        break 'files;
                    }
                    if !entry.qualified_name.to_lowercase().contains(filter) {
                        continue;
                    }
                    let is_selected = selected.is_some_and(|selection| {
                        selection.path.as_deref() == Some(file.path.as_str())
                            && selection.qualified_name.as_deref()
                                == Some(entry.qualified_name.as_str())
                    });
                    let response = ui.selectable_label(is_selected, &entry.qualified_name);
                    if response.double_clicked() {
                        *action = Some(Action::Open(symbol_selection(file, entry)));
                    } else if response.clicked() {
                        *action = Some(Action::Select(symbol_selection(file, entry)));
                    }
                    ui.weak(kind_tag(&entry.symbol_kind));
                    ui.label(match entry.line {
                        Some(line) => format!("{}:{line}", file.path),
                        None => file.path.clone(),
                    });
                    ui.end_row();
                    rows += 1;
                }
            }
        });
    if rows >= FILTER_ROWS {
        ui.weak(format!(
            "Showing the first {FILTER_ROWS} matches; refine the filter."
        ));
    } else if rows == 0 {
        ui.weak("Nothing matches.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> FileOutline {
        FileOutline {
            entity: 1,
            path: path.to_owned(),
            language: None,
            symbols: Vec::new(),
        }
    }

    #[test]
    fn tree_groups_files_by_directory() {
        let outline = OutlineReport {
            snapshot: 1,
            files: vec![file("README.md"), file("src/a.rs"), file("src/sub/b.rs")],
        };
        let tree = DirTree::build(&outline);
        assert_eq!(tree.files, [0]);
        assert_eq!(tree.dirs.len(), 1);
        let src = &tree.dirs[0];
        assert_eq!((src.name.as_str(), src.path.as_str()), ("src", "src"));
        assert_eq!(src.files, [1]);
        assert_eq!(src.dirs[0].path, "src/sub");
        assert_eq!(src.dirs[0].files, [2]);
        assert_eq!(kind_tag("function"), "fn");
        assert_eq!(kind_tag("unknown"), "symbol");
    }
}
