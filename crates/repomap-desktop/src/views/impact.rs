//! Impact view: what depends, directly or indirectly, on the selected file
//! or symbol, which files that touches, and which tests are related. Every
//! entry shows the chain of relationships that connects it (its evidence).

use std::sync::Arc;

use eframe::egui::{self, RichText};
use repomap_core::Budget;
use repomap_engine::impact::ImpactEntry;
use repomap_engine::{ImpactReport, ImpactRequest, Target};

use crate::app::{App, Job, Query, Selection};

/// Default traversal depth.
pub const DEFAULT_DEPTH: u32 = 4;
/// Rows listed per section before "and N more".
const ROWS: usize = 300;

/// State of the impact view.
#[derive(Debug)]
pub struct ImpactState {
    /// Depth limit.
    pub depth: u32,
    /// Also look at what the previous snapshot's version depended on.
    pub include_previous: bool,
    /// The report on screen.
    pub report: Option<Arc<ImpactReport>>,
    /// Target and settings of the report on screen or loading.
    pub key: Option<(Target, u32, bool)>,
}

impl Default for ImpactState {
    fn default() -> Self {
        Self {
            depth: DEFAULT_DEPTH,
            include_previous: true,
            report: None,
            key: None,
        }
    }
}

impl ImpactState {
    /// Drops results tied to the previous snapshot, keeping the settings.
    pub fn reloaded(self) -> Self {
        Self {
            depth: self.depth,
            include_previous: self.include_previous,
            ..Self::default()
        }
    }
}

impl App {
    fn ensure_impact(&mut self, target: Target) {
        let key = (target, self.impact.depth, self.impact.include_previous);
        if self.impact.key.as_ref() == Some(&key) {
            return;
        }
        self.impact.key = Some(key.clone());
        self.impact.report = None;
        self.run_query(
            Query::Impact,
            "Analyzing impact",
            move |engine, root, context| {
                let (target, depth, include_previous) = key;
                let budget = Budget {
                    max_depth: depth,
                    cancel: context.cancel_token().clone(),
                    ..Budget::default()
                };
                let request = ImpactRequest {
                    target: target.clone(),
                    kinds: Vec::new(),
                    include_previous,
                };
                let report = engine.impact(root, &request, &budget)?;
                Ok(Job::Impact(
                    (target, depth, include_previous),
                    Arc::new(report),
                ))
            },
        );
    }

    /// The impact view.
    pub(crate) fn impact_view(&mut self, ui: &mut egui::Ui) {
        ui.heading("Impact");
        let Some(target) = self.selection.as_ref().and_then(Selection::target) else {
            ui.label("Select a file or symbol (in Search, Symbols, Changes, or the graph) to see what depends on it.");
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.label("Depth");
            ui.add(egui::DragValue::new(&mut self.impact.depth).range(1..=12));
            ui.checkbox(&mut self.impact.include_previous, "Include previous version")
                .on_hover_text("Also follow what depended on the symbol in the previous snapshot (finds callers of removed code)");
        });
        self.ensure_impact(target);
        ui.separator();
        let Some(report) = self.impact.report.clone() else {
            if self.querying(Query::Impact) {
                ui.spinner();
            }
            return;
        };
        ui.strong(report.target.label());
        if report.target_removed {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Removed in the current snapshot; showing what depended on its previous version.",
            );
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{} direct", report.direct.len()));
            ui.label(format!("{} indirect", report.indirect.len()));
            ui.label(format!("{} files", report.files.len()));
            ui.label(format!("{} related tests", report.tests.len()));
            if report.changed > 0 {
                ui.label(format!(
                    "{} changed since the previous snapshot",
                    report.changed
                ));
            }
            if report.unresolved > 0 {
                ui.weak(format!(
                    "{} unresolved references not followed",
                    report.unresolved
                ));
            }
        });
        if let Some(truncated) = &report.truncated {
            ui.weak(format!("Stopped early: {truncated}."));
        }
        let mut select = None;
        egui::ScrollArea::vertical()
            .id_salt("impact-scroll")
            .auto_shrink(false)
            .show(ui, |ui| {
                for (title, entries, open) in [
                    ("Direct dependents", &report.direct, true),
                    ("Indirect dependents", &report.indirect, false),
                ] {
                    egui::CollapsingHeader::new(format!("{title} ({})", entries.len()))
                        .default_open(open)
                        .show(ui, |ui| {
                            for entry in entries.iter().take(ROWS) {
                                if let Some(selection) = entry_row(ui, entry) {
                                    select = Some(selection);
                                }
                            }
                            if entries.len() > ROWS {
                                ui.weak(format!("and {} more", entries.len() - ROWS));
                            }
                        });
                }
                egui::CollapsingHeader::new(format!("Files ({})", report.files.len()))
                    .default_open(true)
                    .show(ui, |ui| {
                        for file in report.files.iter().take(ROWS) {
                            ui.horizontal(|ui| {
                                ui.weak(format!("d{}", file.depth));
                                if ui.selectable_label(false, &file.path).clicked() {
                                    select = Some(Selection {
                                        kind: "file".to_owned(),
                                        label: file.path.clone(),
                                        path: Some(file.path.clone()),
                                        line: None,
                                        end_line: None,
                                        qualified_name: None,
                                        entity: None,
                                    });
                                }
                                ui.weak(format!("{} symbols", file.entities));
                                if file.test {
                                    ui.label("test");
                                }
                            });
                        }
                    });
                egui::CollapsingHeader::new(format!("Related tests ({})", report.tests.len()))
                    .default_open(true)
                    .show(ui, |ui| {
                        for test in &report.tests {
                            ui.horizontal(|ui| {
                                ui.label(&test.path);
                                if let Some(symbol) = &test.symbol {
                                    ui.label(symbol);
                                }
                                ui.weak(test.reason);
                            });
                        }
                    });
            });
        if let Some(selection) = select {
            self.selection = Some(selection);
        }
    }
}

fn entry_row(ui: &mut egui::Ui, entry: &ImpactEntry) -> Option<Selection> {
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.weak(format!("d{}", entry.depth));
        let mut name = RichText::new(entry.entity.label());
        if entry.candidate {
            name = name.italics();
        }
        let evidence = entry
            .evidence
            .iter()
            .map(|hop| {
                let at = hop
                    .at
                    .as_deref()
                    .map(|at| format!(" at {at}"))
                    .unwrap_or_default();
                format!(
                    "{} -{}-> {}{at} ({})",
                    hop.source, hop.kind, hop.target, hop.confidence
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let response = ui
            .selectable_label(false, name)
            .on_hover_text(format!("Evidence:\n{evidence}"));
        ui.weak(entry.confidence);
        if entry.candidate {
            ui.weak("candidate");
        }
        if entry.previous {
            ui.weak("previous version");
        }
        if response.clicked() {
            let e = &entry.entity;
            picked = Some(Selection {
                kind: e.symbol_kind.unwrap_or(e.kind).to_owned(),
                label: e.name.clone(),
                path: e.path.clone(),
                line: e.line,
                end_line: None,
                qualified_name: (e.kind != "file").then(|| e.qualified_name.clone()),
                entity: Some(e.entity),
            });
        }
    });
    picked
}
