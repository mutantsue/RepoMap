//! History view: the Git commit graph next to local snapshots, base and
//! target selection for comparisons, and the lineage of the selected symbol.
//!
//! Git commits and RepoMap snapshots are different things: a commit is a
//! point in the repository's history, a snapshot is an analysis RepoMap
//! stored. A commit shows the snapshot that analyzed it, if any; local
//! snapshots of the working tree have no commit at all.

use std::sync::Arc;

use eframe::egui::{self, Color32, Pos2, Sense, Stroke, pos2, vec2};
use repomap_engine::{CommitEntry, HistoryReport};

use crate::app::{App, Job, Query, Selection, View};
use crate::display;

/// Commits listed at most.
pub const MAX_COMMITS: usize = 200;
/// Horizontal space of one lane in the commit graph.
const LANE_WIDTH: f32 = 14.0;
/// Height of one commit row.
const ROW_HEIGHT: f32 = 22.0;

/// Where one commit sits in the lane graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneRow {
    /// Lane of the commit itself.
    pub lane: usize,
    /// Lanes with a line passing through the top half of the row.
    pub above: Vec<usize>,
    /// Lanes with a line leaving through the bottom half, each with the
    /// lane it starts from in this row (the commit's lane for its parents).
    pub below: Vec<(usize, usize)>,
}

/// Assigns commits (newest first) to lanes, the way `git log --graph` does
/// in spirit: a commit takes the lane that waits for it, its first parent
/// continues that lane, and further parents open new lanes.
pub fn lanes(commits: &[CommitEntry]) -> Vec<LaneRow> {
    let mut waiting: Vec<Option<&str>> = Vec::new();
    let mut rows = Vec::with_capacity(commits.len());
    for commit in commits {
        let oid = commit.oid.as_str();
        let above: Vec<usize> = (0..waiting.len())
            .filter(|lane| waiting[*lane].is_some())
            .collect();
        let lane = match waiting.iter().position(|w| *w == Some(oid)) {
            Some(lane) => lane,
            None => free_lane(&mut waiting),
        };
        // Other lanes that waited for this commit end here (a merge base).
        for slot in waiting.iter_mut() {
            if *slot == Some(oid) {
                *slot = None;
            }
        }
        let mut below = Vec::new();
        for (index, parent) in commit.parents.iter().enumerate() {
            let parent = parent.as_str();
            let target = if index == 0 {
                waiting[lane] = Some(parent);
                lane
            } else if let Some(existing) = waiting.iter().position(|w| *w == Some(parent)) {
                existing
            } else {
                let free = free_lane(&mut waiting);
                waiting[free] = Some(parent);
                free
            };
            below.push((target, lane));
        }
        for (other, slot) in waiting.iter().enumerate() {
            if slot.is_some() && other != lane && !below.iter().any(|(to, _)| *to == other) {
                below.push((other, other));
            }
        }
        while waiting.last() == Some(&None) {
            waiting.pop();
        }
        rows.push(LaneRow { lane, above, below });
    }
    rows
}

fn free_lane(waiting: &mut Vec<Option<&str>>) -> usize {
    match waiting.iter().position(Option::is_none) {
        Some(free) => free,
        None => {
            waiting.push(None);
            waiting.len() - 1
        }
    }
}

/// State of the history view.
#[derive(Debug, Default)]
pub struct HistoryState {
    /// Git commits, newest first, once loaded.
    pub commits: Option<Arc<Vec<CommitEntry>>>,
    /// Lane layout of `commits`.
    pub rows: Vec<LaneRow>,
    /// Lineage of a symbol, once loaded.
    pub lineage: Option<Arc<HistoryReport>>,
    /// Entity whose lineage is shown or loading.
    pub lineage_for: Option<i64>,
}

impl HistoryState {
    /// Stores loaded commits and lays them out.
    pub fn set_commits(&mut self, commits: Arc<Vec<CommitEntry>>) {
        self.rows = lanes(&commits);
        self.commits = Some(commits);
    }
}

/// Base and target revisions for comparisons.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompareState {
    /// Base revision; empty means the default (`HEAD`, or the parent).
    pub base: String,
    /// Target revision; empty means `WORKTREE`.
    pub target: String,
}

impl CompareState {
    /// Base revision for a request.
    pub fn from(&self) -> Option<String> {
        let base = self.base.trim();
        (!base.is_empty()).then(|| base.to_owned())
    }

    /// Target revision for a request.
    pub fn to(&self) -> Option<String> {
        let target = self.target.trim();
        (!target.is_empty()).then(|| target.to_owned())
    }

    /// `base..target` for titles.
    pub fn describe(&self) -> String {
        let show = |revision: Option<String>, fallback: &str| {
            revision.map_or_else(
                || fallback.to_owned(),
                |r| {
                    if r.len() == 40 && r.chars().all(|c| c.is_ascii_hexdigit()) {
                        display::short_commit(&r).to_owned()
                    } else {
                        r
                    }
                },
            )
        };
        format!(
            "{}..{}",
            show(self.from(), "default"),
            show(self.to(), "WORKTREE")
        )
    }
}

impl App {
    /// Loads the commit list when the project is a Git work tree.
    pub(crate) fn ensure_commits(&mut self) {
        let git = self.project.as_ref().is_some_and(|p| p.info.git);
        if !git || self.history.commits.is_some() || self.querying(Query::Commits) {
            return;
        }
        self.run_query(Query::Commits, "Reading commits", |engine, root, _| {
            Ok(Job::Commits(Arc::new(engine.commits(root, MAX_COMMITS)?)))
        });
    }

    /// Loads the lineage of `entity`.
    pub(crate) fn load_lineage(&mut self, entity: i64) {
        self.history.lineage_for = Some(entity);
        self.history.lineage = None;
        self.run_query(
            Query::Lineage,
            "Reading symbol history",
            move |engine, root, _| {
                let report = engine.history(root, &format!("id:{entity}"))?;
                Ok(Job::Lineage(entity, Arc::new(report)))
            },
        );
    }

    /// The history view.
    pub(crate) fn history_view(&mut self, ui: &mut egui::Ui) {
        self.ensure_commits();
        let symbol = self.selection.as_ref().and_then(Selection::symbol);
        if let Some(entity) = symbol
            && self.history.lineage_for != Some(entity)
        {
            self.load_lineage(entity);
        }
        ui.heading("History");
        self.compare_bar(ui);
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("history-scroll")
            .auto_shrink(false)
            .show(ui, |ui| {
                egui::CollapsingHeader::new("Git commits")
                    .default_open(true)
                    .show(ui, |ui| self.commit_list(ui));
                egui::CollapsingHeader::new("Local snapshots")
                    .default_open(true)
                    .show(ui, |ui| self.snapshot_list(ui));
                egui::CollapsingHeader::new("Symbol lineage")
                    .default_open(true)
                    .show(ui, |ui| self.lineage(ui));
            });
    }

    /// Base and target fields with Compare; shared by History and Changes.
    pub(crate) fn compare_bar(&mut self, ui: &mut egui::Ui) {
        let mut compare = false;
        ui.horizontal_wrapped(|ui| {
            ui.label("Base");
            ui.add(
                egui::TextEdit::singleline(&mut self.compare.base)
                    .hint_text("HEAD")
                    .desired_width(150.0),
            )
            .on_hover_text("A commit, branch, tag, HEAD, snap:<id>, or WORKTREE");
            if ui.small_button("<>").on_hover_text("Swap").clicked() {
                let compare = &mut self.compare;
                std::mem::swap(&mut compare.base, &mut compare.target);
            }
            ui.label("Target");
            ui.add(
                egui::TextEdit::singleline(&mut self.compare.target)
                    .hint_text("WORKTREE")
                    .desired_width(150.0),
            );
            let running = self.querying(Query::Diff);
            compare = ui
                .add_enabled(!running, egui::Button::new("Compare"))
                .on_hover_text("Compare the two revisions in the Changes view")
                .clicked();
            if running {
                ui.spinner();
            }
        });
        if compare {
            self.run_diff();
        }
    }

    fn commit_list(&mut self, ui: &mut egui::Ui) {
        let git = self.project.as_ref().is_some_and(|p| p.info.git);
        if !git {
            ui.weak("Not a Git work tree. Local snapshots are listed below.");
            return;
        }
        let Some(commits) = self.history.commits.clone() else {
            ui.spinner();
            return;
        };
        if commits.is_empty() {
            ui.weak("No commits yet.");
            return;
        }
        let lanes_shown = self
            .history
            .rows
            .iter()
            .map(|row| row.above.len().max(row.lane + 1).max(row.below.len()))
            .max()
            .unwrap_or(1)
            .min(12);
        let graph_width = LANE_WIDTH * lanes_shown as f32 + 6.0;
        let now = display::now_ms();
        let dark = ui.visuals().dark_mode;
        let mut pick: Option<(bool, String)> = None;
        let spacing = ui.spacing().item_spacing.y;
        egui::Grid::new("commit-list")
            .num_columns(6)
            .spacing(vec2(8.0, spacing))
            .show(ui, |ui| {
                for (commit, row) in commits.iter().zip(&self.history.rows) {
                    {
                        let (rect, _) =
                            ui.allocate_exact_size(vec2(graph_width, ROW_HEIGHT), Sense::hover());
                        paint_lanes(ui, rect, row, dark);
                        ui.monospace(display::short_commit(&commit.oid))
                            .on_hover_text(commit_tooltip(commit));
                        match commit.snapshot {
                            Some(id) => {
                                ui.label(format!("[#{id}]"))
                                    .on_hover_text("Analyzed: RepoMap snapshot of this commit");
                            }
                            None => {
                                ui.weak("[ ]").on_hover_text(
                                    "Not analyzed yet; comparing analyzes it from Git objects",
                                );
                            }
                        }
                        ui.label(display::age(commit.time * 1000, now));
                        ui.horizontal(|ui| {
                            if ui.small_button("Base").clicked() {
                                pick = Some((true, commit.oid.clone()));
                            }
                            if ui.small_button("Target").clicked() {
                                pick = Some((false, commit.oid.clone()));
                            }
                        });
                        ui.label(&commit.summary);
                        ui.end_row();
                    }
                }
            });
        if commits.len() >= MAX_COMMITS {
            ui.weak(format!("Showing the latest {MAX_COMMITS} commits."));
        }
        if let Some((base, oid)) = pick {
            if base {
                self.compare.base = oid;
            } else {
                self.compare.target = oid;
            }
        }
    }

    fn snapshot_list(&mut self, ui: &mut egui::Ui) {
        let Some(project) = &self.project else {
            return;
        };
        if project.snapshots.is_empty() {
            ui.label("No snapshots yet. Index the project to create one.");
            return;
        }
        let now = display::now_ms();
        let mut selected = self.selected_snapshot;
        let mut pick: Option<(bool, String)> = None;
        let mut pin = None;
        let idle = self.pending.is_none();
        let worktree = ui
            .horizontal(|ui| {
                ui.label("Working tree");
                let base = ui.small_button("Base").clicked();
                let target = ui.small_button("Target").clicked();
                (base, target)
            })
            .inner;
        if worktree.0 {
            pick = Some((true, "WORKTREE".to_owned()));
        }
        if worktree.1 {
            pick = Some((false, "WORKTREE".to_owned()));
        }
        egui::Grid::new("snapshot-list")
            .num_columns(6)
            .striped(true)
            .show(ui, |ui| {
                ui.strong("Id");
                ui.strong("Kind");
                ui.strong("Commit");
                ui.strong("Created");
                ui.strong("Flags");
                ui.strong("");
                ui.end_row();
                for entry in &project.snapshots {
                    if ui
                        .selectable_label(selected == Some(entry.id), format!("#{}", entry.id))
                        .clicked()
                    {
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
                    ui.label(crate::app::flags(entry));
                    ui.horizontal(|ui| {
                        let revision = format!("snap:{}", entry.id);
                        if ui.small_button("Base").clicked() {
                            pick = Some((true, revision.clone()));
                        }
                        if ui.small_button("Target").clicked() {
                            pick = Some((false, revision));
                        }
                        let text = if entry.pinned { "Unpin" } else { "Pin" };
                        if ui
                            .add_enabled(idle, egui::Button::new(text).small())
                            .clicked()
                        {
                            pin = Some(entry.id);
                        }
                    });
                    ui.end_row();
                }
            });
        self.selected_snapshot = selected;
        if let Some((base, revision)) = pick {
            if base {
                self.compare.base = revision;
            } else {
                self.compare.target = revision;
            }
        }
        if let Some(id) = pin {
            self.toggle_pin(id);
        }
    }

    fn lineage(&mut self, ui: &mut egui::Ui) {
        if self.history.lineage_for.is_none() {
            ui.weak("Select a symbol (in Search, Symbols, or the graph) to see its history.");
            return;
        }
        let Some(report) = self.history.lineage.clone() else {
            if self.querying(Query::Lineage) {
                ui.spinner();
            }
            return;
        };
        ui.strong(&report.qualified_name);
        if report.names.len() > 1 {
            ui.label(format!("Also known as: {}", report.names.join(", ")));
        }
        if report.paths.len() > 1 {
            let paths: Vec<String> = report
                .paths
                .iter()
                .map(|p| p.display().to_string())
                .collect();
            ui.label(format!("Lived in: {}", paths.join(", ")));
        }
        let now = display::now_ms();
        let mut open = None;
        egui::Grid::new("lineage")
            .num_columns(5)
            .striped(true)
            .show(ui, |ui| {
                ui.strong("Snapshot");
                ui.strong("Commit");
                ui.strong("Change");
                ui.strong("Name");
                ui.strong("Where");
                ui.end_row();
                for entry in &report.entries {
                    ui.label(format!("#{}", entry.snapshot))
                        .on_hover_text(display::age(entry.created_at, now));
                    ui.monospace(
                        entry
                            .git_commit
                            .as_deref()
                            .map_or("worktree", display::short_commit),
                    );
                    ui.label(entry.change);
                    ui.label(&entry.qualified_name);
                    match (&entry.path, entry.lines) {
                        (Some(path), Some((start, end))) => {
                            let text = format!("{}:{start}-{end}", path.display());
                            if ui.link(text).clicked() {
                                open = Some((path.display().to_string(), start, end));
                            }
                        }
                        (Some(path), None) => {
                            ui.label(path.display().to_string());
                        }
                        _ => {
                            ui.weak("removed");
                        }
                    }
                    ui.end_row();
                }
            });
        if !report.related.is_empty() {
            ui.add_space(6.0);
            ui.strong("Related lineage");
            for related in &report.related {
                ui.label(format!(
                    "{} {} {} (#{}, {})",
                    related.direction,
                    related.relation,
                    related.qualified_name,
                    related.snapshot,
                    related.confidence
                ))
                .on_hover_text(&related.evidence);
            }
        }
        if let Some((path, start, end)) = open {
            self.open_code(path, Some(start), Some(end));
        }
    }

    /// Opens the History view with the lineage of `entity`.
    pub(crate) fn show_history(&mut self, entity: i64) {
        if self.history.lineage_for != Some(entity) {
            self.load_lineage(entity);
        }
        self.view = View::History;
    }
}

fn commit_tooltip(commit: &CommitEntry) -> String {
    let parents = if commit.parents.is_empty() {
        "root commit".to_owned()
    } else {
        let short: Vec<&str> = commit
            .parents
            .iter()
            .map(|p| display::short_commit(p))
            .collect();
        format!("parents: {}", short.join(", "))
    };
    format!("{}\n{parents}", commit.oid)
}

fn lane_color(lane: usize, dark: bool) -> Color32 {
    const LIGHT: [Color32; 5] = [
        Color32::from_rgb(34, 102, 204),
        Color32::from_rgb(30, 130, 76),
        Color32::from_rgb(176, 108, 0),
        Color32::from_rgb(136, 64, 170),
        Color32::from_rgb(190, 60, 90),
    ];
    const DARK: [Color32; 5] = [
        Color32::from_rgb(110, 160, 250),
        Color32::from_rgb(96, 200, 130),
        Color32::from_rgb(240, 180, 60),
        Color32::from_rgb(190, 140, 230),
        Color32::from_rgb(240, 120, 150),
    ];
    if dark {
        DARK[lane % DARK.len()]
    } else {
        LIGHT[lane % LIGHT.len()]
    }
}

fn paint_lanes(ui: &egui::Ui, rect: egui::Rect, row: &LaneRow, dark: bool) {
    // Not clipped to the row: lines reach into the spacing between rows.
    let painter = ui.painter();
    let x = |lane: usize| rect.min.x + 4.0 + LANE_WIDTH * lane as f32 + LANE_WIDTH / 2.0;
    let mid = rect.center().y;
    // Rows sit next to each other with item spacing between them; extend
    // the lines so lanes look continuous.
    let gap = ui.spacing().item_spacing.y / 2.0 + 1.0;
    for lane in &row.above {
        let stroke = Stroke::new(2.0, lane_color(*lane, dark));
        let end = if *lane == row.lane {
            pos2(x(*lane), mid)
        } else if row
            .below
            .iter()
            .any(|(to, from)| to == lane && from == lane)
        {
            pos2(x(*lane), rect.max.y + gap)
        } else {
            // A lane that waited for this commit joins it here.
            pos2(x(row.lane), mid)
        };
        painter.line_segment([pos2(x(*lane), rect.min.y - gap), end], stroke);
    }
    for (to, from) in &row.below {
        let stroke = Stroke::new(2.0, lane_color(*to, dark));
        let start: Pos2 = if from == to && *from != row.lane {
            pos2(x(*from), rect.min.y - gap)
        } else {
            pos2(x(*from), mid)
        };
        painter.line_segment([start, pos2(x(*to), rect.max.y + gap)], stroke);
    }
    painter.circle(
        pos2(x(row.lane), mid),
        4.5,
        lane_color(row.lane, dark),
        Stroke::new(1.5, ui.visuals().window_fill),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(oid: &str, parents: &[&str]) -> CommitEntry {
        CommitEntry {
            oid: oid.to_owned(),
            parents: parents.iter().map(|p| (*p).to_owned()).collect(),
            summary: oid.to_owned(),
            time: 0,
            snapshot: None,
        }
    }

    #[test]
    fn linear_history_stays_in_one_lane() {
        let rows = lanes(&[commit("c", &["b"]), commit("b", &["a"]), commit("a", &[])]);
        assert!(rows.iter().all(|row| row.lane == 0));
        assert_eq!(rows[0].above, Vec::<usize>::new());
        assert_eq!(rows[1].above, vec![0]);
        assert_eq!(rows[2].below, Vec::new());
    }

    #[test]
    fn merges_open_and_close_a_second_lane() {
        // m merges b2 (side branch) into a2; both come from a1.
        let rows = lanes(&[
            commit("m", &["a2", "b2"]),
            commit("a2", &["a1"]),
            commit("b2", &["a1"]),
            commit("a1", &[]),
        ]);
        assert_eq!(rows[0].lane, 0);
        assert_eq!(rows[0].below, vec![(0, 0), (1, 0)]);
        assert_eq!(rows[1].lane, 0);
        // The side branch continues past a2.
        assert!(rows[1].below.contains(&(1, 1)));
        assert_eq!(rows[2].lane, 1);
        // a1 is waited for by both lanes and closes the side lane.
        assert_eq!(rows[3].lane, 0);
        assert_eq!(rows[3].above, vec![0, 1]);
        assert!(rows[3].below.is_empty());
    }

    #[test]
    fn compare_state_describes_defaults() {
        let mut compare = CompareState::default();
        assert_eq!(compare.describe(), "default..WORKTREE");
        compare.base = "a".repeat(40);
        compare.target = "snap:3".to_owned();
        assert_eq!(compare.from().as_deref(), Some("a".repeat(40).as_str()));
        assert_eq!(compare.describe(), format!("{}..snap:3", "a".repeat(10)));
    }
}
