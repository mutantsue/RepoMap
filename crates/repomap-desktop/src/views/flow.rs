//! Flow view: callees or callers of a symbol as a tree, and how that flow
//! changed between the base and target revisions.
//!
//! Changes are shown with a colour and an icon each, so the meaning never
//! depends on colour alone: `+` added, `-` removed, `~` changed (another
//! confidence or resolution), `?` a candidate call (dynamic dispatch or an
//! ambiguous name), `^` a revisit of a symbol already shown above.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use eframe::egui::{self, Color32, RichText};
use repomap_core::{Budget, Direction};
use repomap_engine::flow::FlowStep;
use repomap_engine::{FlowDiffReport, FlowDiffRequest, FlowReport};

use crate::app::{App, Job, Query, Selection};
use crate::graph::ChangeMark;
use crate::views::history::CompareState;

/// Default traversal depth.
pub const DEFAULT_DEPTH: u32 = 3;
/// Nodes visited at most.
pub const MAX_NODES: usize = 2_000;
/// Children listed under one node before "and N more".
const CHILDREN_SHOWN: usize = 60;

/// Identifies one flow query.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FlowKey {
    /// Root entity.
    pub entity: i64,
    /// Callees or callers.
    pub direction: Direction,
    /// Depth limit.
    pub depth: u32,
}

/// State of the flow view.
#[derive(Debug)]
pub struct FlowState {
    /// Callees (`Outgoing`) or callers (`Incoming`).
    pub direction: Direction,
    /// Depth limit.
    pub depth: u32,
    /// Compare with the base and target revisions.
    pub compare: bool,
    /// The flow on screen.
    pub report: Option<Arc<FlowReport>>,
    /// Key of the flow on screen or loading.
    pub key: Option<FlowKey>,
    /// The flow comparison, when comparing.
    pub diff: Option<Arc<FlowDiffReport>>,
    /// Key and revisions of the comparison on screen or loading.
    pub diff_key: Option<(FlowKey, CompareState)>,
    /// Run the comparison again with the current revisions.
    pub rerun: bool,
}

impl Default for FlowState {
    fn default() -> Self {
        Self {
            direction: Direction::Outgoing,
            depth: DEFAULT_DEPTH,
            compare: false,
            report: None,
            key: None,
            diff: None,
            diff_key: None,
            rerun: false,
        }
    }
}

impl FlowState {
    /// Drops results tied to the previous snapshot, keeping the settings.
    pub fn reloaded(self) -> Self {
        Self {
            direction: self.direction,
            depth: self.depth,
            compare: self.compare,
            ..Self::default()
        }
    }
}

/// How each edge and node of the shown flow changed.
#[derive(Debug, Default)]
pub struct FlowMarks {
    /// Edges by (kind, source, target).
    pub edges: HashMap<(&'static str, i64, i64), ChangeMark>,
    /// Nodes by entity id.
    pub nodes: HashMap<i64, ChangeMark>,
}

impl FlowMarks {
    /// Marks from a flow comparison.
    pub fn of(diff: &FlowDiffReport) -> Self {
        let mut marks = Self::default();
        let key = |step: &FlowStep| (step.kind, step.source, step.target);
        for step in &diff.added_edges {
            marks.edges.insert(key(step), ChangeMark::Added);
        }
        for step in &diff.removed_edges {
            marks.edges.insert(key(step), ChangeMark::Removed);
        }
        for change in &diff.changed_edges {
            marks.edges.insert(key(&change.after), ChangeMark::Changed);
        }
        for node in &diff.added_nodes {
            marks.nodes.insert(node.entity.entity, ChangeMark::Added);
        }
        for node in &diff.removed_nodes {
            marks.nodes.insert(node.entity.entity, ChangeMark::Removed);
        }
        marks
    }
}

impl App {
    /// The symbol the flow, impact, and context views follow.
    fn flow_root(&self) -> Option<(i64, String)> {
        let selection = self.selection.as_ref()?;
        Some((selection.symbol()?, selection.label.clone()))
    }

    fn ensure_flow(&mut self) {
        let Some((entity, _)) = self.flow_root() else {
            return;
        };
        let key = FlowKey {
            entity,
            direction: self.flow.direction,
            depth: self.flow.depth,
        };
        if self.flow.key.as_ref() != Some(&key) {
            self.flow.key = Some(key.clone());
            self.flow.report = None;
            let request = key.clone();
            self.run_query(Query::Flow, "Tracing flow", move |engine, root, context| {
                let budget = Budget {
                    max_depth: request.depth,
                    max_nodes: MAX_NODES,
                    cancel: context.cancel_token().clone(),
                    ..Budget::default()
                };
                let report = engine.flow(
                    root,
                    &format!("id:{}", request.entity),
                    request.direction,
                    &[],
                    &budget,
                )?;
                Ok(Job::Flow(request, Arc::new(report)))
            });
        }
        // Typing a revision does not start a comparison (it may analyze a
        // commit); a new symbol, direction, or depth, or "Compare again" does.
        let stale = self
            .flow
            .diff_key
            .as_ref()
            .is_none_or(|(shown, _)| *shown != key);
        if self.flow.compare && (stale || std::mem::take(&mut self.flow.rerun)) {
            let wanted = (key.clone(), self.compare.clone());
            let revisions = self.compare.describe();
            self.flow.diff_key = Some(wanted.clone());
            self.flow.diff = None;
            let request = FlowDiffRequest {
                from: self.compare.from(),
                to: self.compare.to(),
                symbol: format!("id:{entity}"),
                direction: key.direction,
                kinds: Vec::new(),
            };
            let title = format!("Comparing flow {revisions}");
            self.run_task(Query::FlowDiff, title, move |engine, root, context| {
                let (config, _) = engine.load_config(Some(root), None)?;
                let budget = Budget {
                    max_depth: key.depth,
                    max_nodes: MAX_NODES,
                    cancel: context.cancel_token().clone(),
                    ..Budget::default()
                };
                let report = engine.flow_diff(root, &config, &request, &budget)?;
                Ok(Job::FlowDiff(wanted, Arc::new(report)))
            });
        }
    }

    /// The flow view.
    pub(crate) fn flow_view(&mut self, ui: &mut egui::Ui) {
        ui.heading("Flow");
        let Some((_, label)) = self.flow_root() else {
            ui.label(
                "Select a function or method (in Search, Symbols, or the graph) to trace its flow.",
            );
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.strong(&label);
            ui.separator();
            ui.selectable_value(&mut self.flow.direction, Direction::Outgoing, "Callees");
            ui.selectable_value(&mut self.flow.direction, Direction::Incoming, "Callers");
            ui.separator();
            ui.label("Depth");
            ui.add(egui::DragValue::new(&mut self.flow.depth).range(1..=12));
            ui.separator();
            ui.checkbox(&mut self.flow.compare, "Compare revisions")
                .on_hover_text("Mark what changed between the base and target from History");
        });
        if self.flow.compare {
            ui.horizontal_wrapped(|ui| {
                let shown = self
                    .flow
                    .diff_key
                    .as_ref()
                    .map_or_else(|| self.compare.describe(), |(_, c)| c.describe());
                ui.label(format!("Revisions: {shown}"));
                ui.weak("(pick them in History)");
                if self.compare.describe() != shown {
                    ui.weak(format!("now {}", self.compare.describe()));
                }
                if ui
                    .add_enabled(
                        !self.querying(Query::FlowDiff),
                        egui::Button::new("Compare again"),
                    )
                    .clicked()
                {
                    self.flow.rerun = true;
                }
            });
        }
        self.ensure_flow();
        flow_legend(ui, self.flow.compare);
        ui.separator();
        let Some(report) = self.flow.report.clone() else {
            if self.querying(Query::Flow) {
                ui.spinner();
            }
            return;
        };
        let diff = self.flow.diff.clone().filter(|_| self.flow.compare);
        let marks = diff.as_deref().map(FlowMarks::of).unwrap_or_default();
        if self.flow.compare && diff.is_none() && self.querying(Query::FlowDiff) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Comparing… revisions without a snapshot are analyzed first.");
            });
        }
        let mut select = None;
        egui::ScrollArea::vertical()
            .id_salt("flow-scroll")
            .auto_shrink(false)
            .show(ui, |ui| {
                let tree = FlowTree::new(&report);
                let mut path = HashSet::new();
                tree.show(ui, report.root.entity, 0, &marks, &mut path, &mut select);
                if !report.open_ends.is_empty() {
                    ui.add_space(8.0);
                    egui::CollapsingHeader::new(format!("Unresolved ({})", report.open_ends.len()))
                        .show(ui, |ui| {
                            for end in report.open_ends.iter().take(200) {
                                ui.horizontal(|ui| {
                                    ui.label(&end.source_name);
                                    ui.weak(format!("-{}->", end.kind));
                                    ui.label(&end.target);
                                    ui.weak(end.resolution);
                                });
                            }
                        });
                }
                if let Some(truncated) = &report.truncated {
                    let hint = match truncated {
                        repomap_core::Truncation::Depth => " Raise the depth to follow further.",
                        repomap_core::Truncation::Nodes => {
                            " Lower the depth to stay within the node limit."
                        }
                        _ => "",
                    };
                    ui.weak(format!("Stopped early: {truncated}.{hint}"));
                }
                if let Some(diff) = &diff {
                    diff_sections(ui, diff);
                }
            });
        if let Some(selection) = select {
            self.selection = Some(selection);
        }
    }
}

/// Children by entity for one traced flow.
struct FlowTree<'a> {
    children: HashMap<i64, Vec<(&'a FlowStep, i64, &'a str)>>,
    names: HashMap<i64, &'a str>,
    paths: HashMap<i64, (Option<&'a str>, Option<u32>, &'static str)>,
}

impl<'a> FlowTree<'a> {
    fn new(report: &'a FlowReport) -> Self {
        let mut children: HashMap<i64, Vec<(&FlowStep, i64, &str)>> = HashMap::new();
        let mut names = HashMap::new();
        for step in &report.edges {
            names.insert(step.source, step.source_name.as_str());
            names.insert(step.target, step.target_name.as_str());
            let (from, to, name) = match report.direction {
                Direction::Outgoing => (step.source, step.target, step.target_name.as_str()),
                Direction::Incoming => (step.target, step.source, step.source_name.as_str()),
            };
            children.entry(from).or_default().push((step, to, name));
        }
        let paths = report
            .nodes
            .iter()
            .map(|node| {
                let e = &node.entity;
                (
                    e.entity,
                    (e.path.as_deref(), e.line, e.symbol_kind.unwrap_or(e.kind)),
                )
            })
            .chain(std::iter::once((
                report.root.entity,
                (
                    report.root.path.as_deref(),
                    report.root.line,
                    report.root.symbol_kind.unwrap_or(report.root.kind),
                ),
            )))
            .collect();
        names.insert(report.root.entity, report.root.qualified_name.as_str());
        Self {
            children,
            names,
            paths,
        }
    }

    fn selection(&self, entity: i64) -> Selection {
        let label = self.names.get(&entity).copied().unwrap_or("?").to_owned();
        let (path, line, kind) = self
            .paths
            .get(&entity)
            .copied()
            .unwrap_or((None, None, "symbol"));
        Selection {
            kind: kind.to_owned(),
            label: label.clone(),
            path: path.map(str::to_owned),
            line,
            end_line: None,
            qualified_name: Some(label),
            entity: Some(entity),
        }
    }

    fn show(
        &self,
        ui: &mut egui::Ui,
        entity: i64,
        depth: usize,
        marks: &FlowMarks,
        path: &mut HashSet<i64>,
        select: &mut Option<Selection>,
    ) {
        path.insert(entity);
        let children = self.children.get(&entity).map_or(&[][..], Vec::as_slice);
        let header = self.names.get(&entity).copied().unwrap_or("?");
        let mut text = RichText::new(header);
        if let Some(mark) = marks.nodes.get(&entity) {
            text = text.color(mark.color(ui.visuals().dark_mode));
        }
        let id = ui.make_persistent_id(("flow-node", entity, depth));
        let body = |ui: &mut egui::Ui, path: &mut HashSet<i64>, select: &mut Option<Selection>| {
            for (step, child, name) in children.iter().take(CHILDREN_SHOWN) {
                let mark = marks
                    .edges
                    .get(&(step.kind, step.source, step.target))
                    .copied();
                let leaf =
                    step.revisit || path.contains(child) || !self.children.contains_key(child);
                if leaf {
                    ui.horizontal(|ui| {
                        ui.add_space(18.0);
                        step_icons(ui, step, mark);
                        let response = ui.selectable_label(false, *name);
                        if let Some(at) = &step.at {
                            response
                                .clone()
                                .on_hover_text(format!("at {at}, {}", step.confidence));
                        }
                        if response.clicked() {
                            *select = Some(self.selection(*child));
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        step_icons(ui, step, mark);
                        ui.vertical(|ui| self.show(ui, *child, depth + 1, marks, path, select));
                    });
                }
            }
            if children.len() > CHILDREN_SHOWN {
                ui.weak(format!("and {} more", children.len() - CHILDREN_SHOWN));
            }
        };
        if depth == 0 || !children.is_empty() {
            let state = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                id,
                depth < 2,
            );
            state
                .show_header(ui, |ui| {
                    if ui.selectable_label(false, text).clicked() {
                        *select = Some(self.selection(entity));
                    }
                })
                .body(|ui| body(ui, path, select));
        } else if ui.selectable_label(false, text).clicked() {
            *select = Some(self.selection(entity));
        }
        path.remove(&entity);
    }
}

fn step_icons(ui: &mut egui::Ui, step: &FlowStep, mark: Option<ChangeMark>) {
    let dark = ui.visuals().dark_mode;
    if let Some(mark) = mark {
        ui.label(
            RichText::new(mark.badge())
                .monospace()
                .strong()
                .color(mark.color(dark)),
        )
        .on_hover_text(mark.label());
    }
    if step.candidates.is_some() {
        ui.label(RichText::new("?").monospace().color(candidate_color(dark)))
            .on_hover_text(format!(
                "candidate: {} possible targets",
                step.candidates.unwrap_or(0)
            ));
    }
    if step.revisit {
        ui.label(RichText::new("^").monospace().weak())
            .on_hover_text("already shown above; not expanded again");
    }
    if step.kind != "CALLS" {
        ui.weak(step.kind.to_lowercase());
    }
}

fn candidate_color(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(160, 160, 220)
    } else {
        Color32::from_rgb(90, 90, 160)
    }
}

fn flow_legend(ui: &mut egui::Ui, compare: bool) {
    let dark = ui.visuals().dark_mode;
    ui.horizontal_wrapped(|ui| {
        if compare {
            for mark in ChangeMark::ALL {
                ui.label(
                    RichText::new(mark.badge())
                        .monospace()
                        .strong()
                        .color(mark.color(dark)),
                );
                ui.weak(mark.label());
            }
        }
        ui.label(RichText::new("?").monospace().color(candidate_color(dark)));
        ui.weak("candidate");
        ui.label(RichText::new("^").monospace().weak());
        ui.weak("revisit");
    });
}

fn diff_sections(ui: &mut egui::Ui, diff: &FlowDiffReport) {
    let dark = ui.visuals().dark_mode;
    ui.add_space(8.0);
    ui.strong(format!("{} -> {}", diff.from.revision, diff.to.revision));
    if !diff.exists[0] {
        ui.weak("The symbol does not exist in the base revision.");
    }
    if !diff.exists[1] {
        ui.weak("The symbol does not exist in the target revision.");
    }
    let removed = ChangeMark::Removed;
    if !diff.removed_edges.is_empty() {
        egui::CollapsingHeader::new(format!("Removed calls ({})", diff.removed_edges.len()))
            .default_open(true)
            .show(ui, |ui| {
                for step in &diff.removed_edges {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("-")
                                .monospace()
                                .strong()
                                .color(removed.color(dark)),
                        );
                        ui.label(format!("{} -> {}", step.source_name, step.target_name));
                    });
                }
            });
    }
    if !diff.changed_edges.is_empty() {
        let changed = ChangeMark::Changed;
        egui::CollapsingHeader::new(format!("Changed calls ({})", diff.changed_edges.len()))
            .default_open(true)
            .show(ui, |ui| {
                for change in &diff.changed_edges {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("~")
                                .monospace()
                                .strong()
                                .color(changed.color(dark)),
                        );
                        ui.label(format!(
                            "{} -> {}: {} {} -> {} {}",
                            change.after.source_name,
                            change.after.target_name,
                            change.before.resolution,
                            change.before.confidence,
                            change.after.resolution,
                            change.after.confidence
                        ));
                    });
                }
            });
    }
    if !diff.affected_callers.is_empty() {
        egui::CollapsingHeader::new(format!(
            "Callers affected ({})",
            diff.affected_callers.len()
        ))
        .show(ui, |ui| {
            for caller in &diff.affected_callers {
                ui.label(caller.entity.label());
            }
        });
    }
    if diff.added_edges.is_empty() && diff.removed_edges.is_empty() && diff.changed_edges.is_empty()
    {
        ui.weak("The flow did not change.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reload_keeps_settings() {
        let state = FlowState {
            direction: Direction::Incoming,
            depth: 5,
            compare: true,
            key: Some(FlowKey {
                entity: 1,
                direction: Direction::Incoming,
                depth: 5,
            }),
            ..FlowState::default()
        }
        .reloaded();
        assert_eq!(state.direction, Direction::Incoming);
        assert_eq!(state.depth, 5);
        assert!(state.compare);
        assert!(state.key.is_none());
    }
}
