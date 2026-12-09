//! AI context view: a token-budgeted bundle of the code around the selected
//! file or symbol, previewed section by section, then rendered and copied.
//!
//! The preview lists what would be included and why, with token estimates,
//! without reading any source. Building reads the source, redacts likely
//! secrets, and renders the bundle as Markdown, plain text, or Mermaid.

use std::sync::Arc;

use eframe::egui;
use repomap_engine::context::{self, Style};
use repomap_engine::{ContextBundle, ContextRequest, Target};

use crate::app::{App, Job, Query, Selection};

/// Token budgets offered in the view.
pub const BUDGETS: [usize; 5] = [4_000, 8_000, 16_000, 32_000, 64_000];

/// Settings of one context request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextKey {
    /// File or symbol.
    pub target: Target,
    /// Token budget.
    pub max_tokens: usize,
    /// Include the local call flow.
    pub include_flow: bool,
    /// Include the symbol's history.
    pub include_history: bool,
    /// Include related tests.
    pub include_tests: bool,
    /// Preview only.
    pub preview: bool,
}

/// State of the AI context view.
#[derive(Debug)]
pub struct ContextState {
    /// Token budget; zero until read from the configuration.
    pub max_tokens: usize,
    /// Include the local call flow.
    pub include_flow: bool,
    /// Include the symbol's history.
    pub include_history: bool,
    /// Include related tests.
    pub include_tests: bool,
    /// Output format.
    pub style: Style,
    /// The bundle on screen.
    pub bundle: Option<Arc<ContextBundle>>,
    /// Settings of the bundle on screen or loading.
    pub key: Option<ContextKey>,
    /// The rendered bundle, for the text area.
    pub rendered: String,
    /// Style of `rendered`.
    pub rendered_style: Option<Style>,
}

impl Default for ContextState {
    fn default() -> Self {
        Self {
            max_tokens: 0,
            include_flow: true,
            include_history: false,
            include_tests: true,
            style: Style::Markdown,
            bundle: None,
            key: None,
            rendered: String::new(),
            rendered_style: None,
        }
    }
}

impl ContextState {
    /// Drops results tied to the previous snapshot, keeping the settings.
    pub fn reloaded(self) -> Self {
        Self {
            max_tokens: self.max_tokens,
            include_flow: self.include_flow,
            include_history: self.include_history,
            include_tests: self.include_tests,
            style: self.style,
            ..Self::default()
        }
    }

    fn key(&self, target: Target, preview: bool) -> ContextKey {
        ContextKey {
            target,
            max_tokens: self.max_tokens,
            include_flow: self.include_flow,
            include_history: self.include_history,
            include_tests: self.include_tests,
            preview,
        }
    }
}

impl App {
    pub(crate) fn request_context(&mut self, key: ContextKey) {
        self.context.key = Some(key.clone());
        self.context.bundle = None;
        self.context.rendered.clear();
        self.context.rendered_style = None;
        let title = if key.preview {
            "Previewing context"
        } else {
            "Building context"
        };
        self.run_query(Query::Context, title, move |engine, root, _| {
            let request = ContextRequest {
                target: key.target.clone(),
                max_tokens: key.max_tokens,
                include_flow: key.include_flow,
                include_history: key.include_history,
                include_tests: key.include_tests,
                depth: 2,
                preview: key.preview,
            };
            let bundle = engine.context(root, &request)?;
            Ok(Job::Context(key, Arc::new(bundle)))
        });
    }

    /// The AI context view.
    pub(crate) fn context_view(&mut self, ui: &mut egui::Ui) {
        ui.heading("AI Context");
        if self.context.max_tokens == 0 {
            let root = self.project.as_ref().map(|p| p.root.clone());
            self.context.max_tokens = self
                .engine
                .load_config(root.as_deref(), None)
                .map_or(32_000, |(config, _)| config.context.max_tokens);
        }
        let Some(target) = self.selection.as_ref().and_then(Selection::target) else {
            ui.label("Select a file or symbol to build a context bundle for an AI assistant.");
            return;
        };
        let mut build = false;
        ui.horizontal_wrapped(|ui| {
            ui.label("Budget");
            egui::ComboBox::from_id_salt("context-budget")
                .selected_text(format!("{} tokens", self.context.max_tokens))
                .show_ui(ui, |ui| {
                    for budget in BUDGETS {
                        ui.selectable_value(
                            &mut self.context.max_tokens,
                            budget,
                            format!("{budget} tokens"),
                        );
                    }
                });
            ui.checkbox(&mut self.context.include_flow, "Flow");
            ui.checkbox(&mut self.context.include_tests, "Tests");
            ui.checkbox(&mut self.context.include_history, "History");
            ui.separator();
            build = ui
                .add_enabled(!self.querying(Query::Context), egui::Button::new("Build"))
                .on_hover_text("Read the source and render the bundle")
                .clicked();
        });
        // The preview follows the selection and the settings; building is
        // explicit because it reads source files.
        let preview = self.context.key(target.clone(), true);
        let current = self.context.key.clone();
        let built = current.as_ref().is_some_and(|key| {
            !key.preview
                && ContextKey {
                    preview: true,
                    ..key.clone()
                } == preview
        });
        if build {
            self.request_context(self.context.key(target, false));
        } else if current.as_ref() != Some(&preview) && !built {
            self.request_context(preview);
        }
        ui.separator();
        let Some(bundle) = self.context.bundle.clone() else {
            if self.querying(Query::Context) {
                ui.spinner();
            }
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.strong(bundle.target.label());
            ui.label(format!(
                "{} of {} tokens, {} sections, {} left out",
                bundle.used_tokens,
                bundle.max_tokens,
                bundle.sections.len(),
                bundle.omitted.len()
            ));
        });
        if !bundle.redactions.is_empty() {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                match bundle.redactions.len() {
                    1 => "1 likely secret was redacted. Review the text before sharing it."
                        .to_owned(),
                    n => format!(
                        "{n} likely secrets were redacted. Review the text before sharing it."
                    ),
                },
            )
            .on_hover_text(
                bundle
                    .redactions
                    .iter()
                    .map(|r| format!("{}:{} {}", r.path, r.line, r.kind))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        if bundle.preview {
            egui::ScrollArea::vertical()
                .id_salt("context-preview")
                .auto_shrink(false)
                .show(ui, |ui| sections(ui, &bundle));
            return;
        }
        if self.context.rendered_style != Some(self.context.style) {
            self.context.rendered = context::render(&bundle, self.context.style);
            self.context.rendered_style = Some(self.context.style);
        }
        ui.horizontal(|ui| {
            for (style, label) in [
                (Style::Markdown, "Markdown"),
                (Style::Text, "Text"),
                (Style::Mermaid, "Mermaid"),
            ] {
                ui.selectable_value(&mut self.context.style, style, label);
            }
            ui.separator();
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(self.context.rendered.clone());
                self.notice = Some(crate::app::Notice {
                    error: false,
                    text: format!(
                        "Copied {} characters of context to the clipboard.",
                        self.context.rendered.len()
                    ),
                });
            }
            if ui.button("Back to preview").clicked() {
                self.context.key = None;
            }
        });
        egui::CollapsingHeader::new("Sections")
            .default_open(false)
            .show(ui, |ui| sections(ui, &bundle));
        egui::ScrollArea::vertical()
            .id_salt("context-text")
            .auto_shrink(false)
            .show(ui, |ui| {
                let mut text = self.context.rendered.as_str();
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .code_editor()
                        .desired_width(f32::INFINITY),
                );
            });
    }
}

fn sections(ui: &mut egui::Ui, bundle: &ContextBundle) {
    egui::Grid::new("context-sections")
        .num_columns(4)
        .striped(true)
        .show(ui, |ui| {
            ui.strong("Section");
            ui.strong("Tokens");
            ui.strong("Relevance");
            ui.strong("Why");
            ui.end_row();
            for section in &bundle.sections {
                let mut title = section.title.clone();
                if section.truncated {
                    title.push_str(" (truncated)");
                }
                ui.label(title);
                ui.label(section.tokens.to_string());
                ui.label(format!("{:.0}", section.relevance));
                ui.weak(&section.reason);
                ui.end_row();
            }
        });
    if !bundle.omitted.is_empty() {
        ui.add_space(6.0);
        ui.strong("Left out");
        for omission in bundle.omitted.iter().take(50) {
            let tokens = omission
                .tokens
                .map(|t| format!(", {t} tokens"))
                .unwrap_or_default();
            ui.weak(format!("{} ({}{tokens})", omission.title, omission.reason));
        }
    }
}
