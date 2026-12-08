//! Architecture view: the hierarchical dependency graph.
//!
//! The graph is loaded lazily, one level at a time: packages first, then the
//! modules of a package, the files of a module, and the symbols of a file.
//! Double-clicking (or Enter on) a node drills into it; Backspace or the
//! breadcrumb goes back. Every level is capped at a node limit (500 by
//! default) and the view says when nodes were left out.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use eframe::egui;
use repomap_core::EdgeKind;
use repomap_core::graph::DEPENDENCY_KINDS;
use repomap_engine::{GraphLevel, GraphRequest};

use crate::app::{App, Job, Query, Selection};
use crate::graph::canvas;
use crate::graph::{CanvasState, GraphModel};

/// Default node limit per view.
pub const DEFAULT_MAX_NODES: usize = 500;
/// Cached graph views kept in memory.
pub const CACHE_SIZE: usize = 8;

/// Identifies one graph query.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GraphKey {
    /// Aggregation level.
    pub level: GraphLevel,
    /// Focus node, or the whole project.
    pub focus: Option<String>,
    /// Hops around the focus.
    pub depth: u32,
    /// Node limit.
    pub max_nodes: usize,
    /// Show external packages.
    pub include_external: bool,
    /// Relationship kinds.
    pub kinds: Vec<EdgeKind>,
}

/// State of the architecture view.
#[derive(Debug)]
pub struct ArchitectureState {
    /// Aggregation level.
    pub level: GraphLevel,
    /// Focus node.
    pub focus: Option<String>,
    /// Previous (level, focus) pairs, for going back.
    pub history: Vec<(GraphLevel, Option<String>)>,
    /// Hops around the focus.
    pub depth: u32,
    /// Node limit.
    pub max_nodes: usize,
    /// Show external packages.
    pub include_external: bool,
    /// Relationship kinds, with whether each is shown.
    pub kinds: Vec<(EdgeKind, bool)>,
    /// The model on screen.
    pub model: Option<Arc<GraphModel>>,
    /// Key of the model on screen.
    pub shown: Option<GraphKey>,
    /// Loaded models by key.
    pub cache: HashMap<GraphKey, Arc<GraphModel>>,
    cache_order: VecDeque<GraphKey>,
    /// Key of the query in flight.
    pub requested: Option<GraphKey>,
    /// Node to select once the next model arrives.
    pub pending_select: Option<String>,
    /// Canvas interaction state.
    pub canvas: CanvasState,
}

impl Default for ArchitectureState {
    fn default() -> Self {
        Self {
            level: GraphLevel::Package,
            focus: None,
            history: Vec::new(),
            depth: 1,
            max_nodes: DEFAULT_MAX_NODES,
            include_external: false,
            kinds: DEPENDENCY_KINDS.iter().map(|kind| (*kind, true)).collect(),
            model: None,
            shown: None,
            cache: HashMap::new(),
            cache_order: VecDeque::new(),
            requested: None,
            pending_select: None,
            canvas: CanvasState::default(),
        }
    }
}

impl ArchitectureState {
    /// The key for the current settings.
    pub fn key(&self) -> GraphKey {
        let all = self.kinds.iter().all(|(_, on)| *on);
        GraphKey {
            level: self.level,
            focus: self.focus.clone(),
            depth: self.depth,
            max_nodes: self.max_nodes,
            include_external: self.include_external,
            kinds: if all {
                Vec::new()
            } else {
                self.kinds
                    .iter()
                    .filter(|(_, on)| *on)
                    .map(|(kind, _)| *kind)
                    .collect()
            },
        }
    }

    /// The same navigation and filters with no loaded content, for a new
    /// snapshot.
    pub fn reloaded(self) -> Self {
        Self {
            level: self.level,
            focus: self.focus,
            history: self.history,
            depth: self.depth,
            max_nodes: self.max_nodes,
            include_external: self.include_external,
            kinds: self.kinds,
            canvas: CanvasState {
                filter: self.canvas.filter,
                hide_candidates: self.canvas.hide_candidates,
                ..CanvasState::default()
            },
            ..Self::default()
        }
    }

    /// Stores a loaded model.
    pub fn insert(&mut self, key: GraphKey, model: Arc<GraphModel>) {
        if !self.cache.contains_key(&key) {
            self.cache_order.push_back(key.clone());
        }
        self.cache.insert(key, model);
        while self.cache_order.len() > CACHE_SIZE {
            if let Some(old) = self.cache_order.pop_front() {
                self.cache.remove(&old);
            }
        }
    }

    /// Moves to another level and focus, remembering where we were.
    pub fn go(&mut self, level: GraphLevel, focus: Option<String>) {
        if self.level == level && self.focus == focus {
            return;
        }
        self.history.push((self.level, self.focus.take()));
        self.level = level;
        self.focus = focus;
    }

    /// Goes back to the previous level and focus.
    pub fn back(&mut self) -> bool {
        match self.history.pop() {
            Some((level, focus)) => {
                self.level = level;
                self.focus = focus;
                true
            }
            None => false,
        }
    }

    /// Where double-clicking `node` leads: the next level focused on it.
    pub fn drill_target(level: GraphLevel, id: &str) -> Option<(GraphLevel, Option<String>)> {
        let focus = (id != ".").then(|| id.to_owned());
        match level {
            GraphLevel::Package => Some((GraphLevel::Module, focus)),
            GraphLevel::Module => Some((GraphLevel::File, focus)),
            GraphLevel::File => Some((GraphLevel::Symbol, focus)),
            GraphLevel::Symbol => None,
        }
    }
}

/// Label of a level.
pub fn level_label(level: GraphLevel) -> &'static str {
    match level {
        GraphLevel::Package => "Packages",
        GraphLevel::Module => "Modules",
        GraphLevel::File => "Files",
        GraphLevel::Symbol => "Symbols",
    }
}

/// A selection describing a graph node.
pub fn node_selection(node: &repomap_engine::graph::GraphNode) -> Selection {
    match node.id.split_once('#') {
        Some((path, symbol)) => Selection {
            kind: node.symbol_kind.unwrap_or("symbol").to_owned(),
            label: symbol.to_owned(),
            path: Some(path.to_owned()),
            line: node.line,
            end_line: None,
            qualified_name: Some(symbol.to_owned()),
            entity: node.entity,
        },
        None => Selection {
            kind: node.kind.to_owned(),
            label: node.id.clone(),
            path: (node.kind == "file").then(|| node.id.clone()),
            line: None,
            end_line: None,
            qualified_name: None,
            entity: None,
        },
    }
}

impl App {
    /// Makes sure the graph for the current settings is shown or loading.
    pub fn ensure_graph(&mut self) {
        let key = self.architecture.key();
        if self.architecture.shown.as_ref() == Some(&key) {
            return;
        }
        if let Some(model) = self.architecture.cache.get(&key).cloned() {
            self.show_graph(key, model);
            return;
        }
        if self.architecture.requested.as_ref() == Some(&key) && self.querying(Query::Graph) {
            return;
        }
        self.architecture.requested = Some(key.clone());
        let title = format!(
            "Loading {} graph",
            level_label(key.level).to_lowercase().trim_end_matches('s')
        );
        self.run_query(Query::Graph, title, move |engine, root, _| {
            let request = GraphRequest {
                level: key.level,
                focus: key.focus.clone(),
                depth: key.depth,
                max_nodes: key.max_nodes,
                include_external: key.include_external,
                kinds: key.kinds.clone(),
            };
            let view = engine.graph(root, &request)?;
            Ok(Job::Graph(key, Arc::new(GraphModel::new(view))))
        });
    }

    /// Puts a loaded model on screen.
    pub(crate) fn show_graph(&mut self, key: GraphKey, model: Arc<GraphModel>) {
        let state = &mut self.architecture;
        state.insert(key.clone(), Arc::clone(&model));
        if state.key() != key {
            return;
        }
        state.canvas.viewport = None;
        state.canvas.selected = state.pending_select.take().and_then(|id| model.find(&id));
        state.shown = Some(key);
        state.model = Some(model);
    }

    /// Drills into a node of the graph on screen.
    pub fn drill(&mut self, index: usize) {
        let Some(model) = self.architecture.model.clone() else {
            return;
        };
        let Some(node) = model.view.nodes.get(index) else {
            return;
        };
        if node.kind == "external" {
            return;
        }
        let selection = node_selection(node);
        match ArchitectureState::drill_target(model.view.level, &node.id) {
            Some((level, focus)) => self.architecture.go(level, focus),
            None => {
                if let Some(path) = selection.path.clone() {
                    if node.kind == "file" {
                        self.architecture.go(GraphLevel::Symbol, Some(path));
                    } else {
                        self.open_code(path, selection.line, None);
                    }
                }
            }
        }
        self.selection = Some(selection);
    }

    /// Shows a file or symbol in the graph: the symbols of its file.
    pub fn reveal_in_graph(&mut self, selection: &Selection) {
        let Some(path) = &selection.path else {
            return;
        };
        self.architecture.go(GraphLevel::Symbol, Some(path.clone()));
        self.architecture.pending_select = Some(match &selection.qualified_name {
            Some(name) => format!("{path}#{name}"),
            None => path.clone(),
        });
        self.view = crate::app::View::Architecture;
    }

    pub(crate) fn architecture_view(&mut self, ui: &mut egui::Ui) {
        self.ensure_graph();
        self.architecture_toolbar(ui);
        let loading = self.querying(Query::Graph);
        let Some(model) = self.architecture.model.clone() else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading graph…");
            });
            return;
        };
        let view = &model.view;
        ui.horizontal(|ui| {
            ui.weak(format!(
                "{} nodes, {} edges, {} unresolved and {} external references not drawn",
                view.nodes.len(),
                view.edges.len(),
                view.unresolved,
                view.external
            ));
            if loading {
                ui.spinner();
            }
        });
        if view.truncated {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!(
                    "Only the {} best-connected nodes are shown. Drill into a node or raise the limit.",
                    view.nodes.len()
                ),
            );
        }
        if view.nodes.is_empty() {
            ui.label("Nothing to show at this level.");
            return;
        }
        let response = canvas::show(ui, &model, &mut self.architecture.canvas);
        if let Some(index) = response.selected {
            self.selection = Some(node_selection(&view.nodes[index]));
        }
        if let Some(index) = response.activated {
            self.drill(index);
        }
        if response.up {
            self.architecture.back();
        }
    }

    fn architecture_toolbar(&mut self, ui: &mut egui::Ui) {
        let state = &mut self.architecture;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!state.history.is_empty(), egui::Button::new("Back"))
                .on_hover_text("Backspace")
                .clicked()
            {
                state.back();
            }
            if ui.link("Project").clicked()
                && (state.focus.is_some() || state.level != GraphLevel::Package)
            {
                state.go(GraphLevel::Package, None);
            }
            if let Some(focus) = state.focus.clone() {
                let mut prefix = String::new();
                for part in focus.split('/') {
                    if !prefix.is_empty() {
                        prefix.push('/');
                    }
                    prefix.push_str(part);
                    ui.weak("›");
                    if ui.link(part).clicked() {
                        let level = if prefix == focus {
                            state.level
                        } else {
                            GraphLevel::File
                        };
                        state.go(level, Some(prefix.clone()));
                    }
                }
            }
            ui.separator();
            let mut level = state.level;
            egui::ComboBox::from_id_salt("graph-level")
                .selected_text(level_label(level))
                .show_ui(ui, |ui| {
                    for option in [
                        GraphLevel::Package,
                        GraphLevel::Module,
                        GraphLevel::File,
                        GraphLevel::Symbol,
                    ] {
                        ui.selectable_value(&mut level, option, level_label(option));
                    }
                });
            if level != state.level {
                let focus = state.focus.clone();
                state.go(level, focus);
            }
            if state.focus.is_some() {
                ui.label("Hops");
                ui.add(egui::DragValue::new(&mut state.depth).range(0..=5));
            }
            ui.label("Limit");
            ui.add(
                egui::DragValue::new(&mut state.max_nodes)
                    .range(10..=5000)
                    .speed(10.0),
            );
            ui.menu_button("Relationships", |ui| {
                for (kind, on) in &mut state.kinds {
                    ui.checkbox(on, kind.as_str());
                }
            });
            ui.checkbox(&mut state.include_external, "External");
            ui.checkbox(&mut state.canvas.hide_candidates, "Hide candidates")
                .on_hover_text("Hide edges that rest only on ambiguous (candidate) resolution");
            ui.add(
                egui::TextEdit::singleline(&mut state.canvas.filter)
                    .hint_text("highlight")
                    .desired_width(120.0),
            );
            if ui.button("Fit").on_hover_text("F").clicked() {
                state.canvas.viewport = None;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_history_and_drill_targets() {
        let mut state = ArchitectureState::default();
        assert_eq!(
            state.key().kinds,
            Vec::<EdgeKind>::new(),
            "all kinds means no filter"
        );
        state.go(GraphLevel::Module, Some("crates".to_owned()));
        state.go(GraphLevel::File, Some("crates/core".to_owned()));
        assert_eq!(state.history.len(), 2);
        assert!(state.back());
        assert_eq!(state.level, GraphLevel::Module);
        assert_eq!(state.focus.as_deref(), Some("crates"));
        assert_eq!(
            ArchitectureState::drill_target(GraphLevel::Package, "."),
            Some((GraphLevel::Module, None))
        );
        assert_eq!(
            ArchitectureState::drill_target(GraphLevel::File, "src/a.rs"),
            Some((GraphLevel::Symbol, Some("src/a.rs".to_owned())))
        );
        assert_eq!(
            ArchitectureState::drill_target(GraphLevel::Symbol, "x#y"),
            None
        );
        state.kinds[0].1 = false;
        assert_eq!(state.key().kinds.len(), DEPENDENCY_KINDS.len() - 1);
    }

    #[test]
    fn cache_is_bounded() {
        let mut state = ArchitectureState::default();
        let view = |snapshot| repomap_engine::GraphView {
            snapshot,
            level: GraphLevel::File,
            focus: None,
            nodes: Vec::new(),
            edges: Vec::new(),
            unresolved: 0,
            external: 0,
            truncated: false,
        };
        for depth in 0..(CACHE_SIZE as u32 + 3) {
            let key = GraphKey {
                depth,
                ..state.key()
            };
            state.insert(key, Arc::new(GraphModel::new(view(1))));
        }
        assert_eq!(state.cache.len(), CACHE_SIZE);
        assert!(!state.cache.keys().any(|key| key.depth == 0));
    }
}
