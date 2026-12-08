//! Code view: the analyzed text of one file with line numbers.

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{self, Color32, TextStyle};
use repomap_engine::{SourceFile, SourceStatus};

use crate::app::{App, Job, Query, View};

/// State of the code view.
#[derive(Debug, Default)]
pub struct CodeState {
    /// File shown or being loaded.
    pub path: Option<String>,
    /// Loaded file.
    pub file: Option<SourceFile>,
    /// Lines of the loaded file, tabs expanded.
    pub lines: Vec<String>,
    /// First highlighted line (1-based).
    pub line: Option<u32>,
    /// Last highlighted line (1-based, inclusive).
    pub end_line: Option<u32>,
    /// Scroll the highlighted line into view on the next frame.
    pub scroll: bool,
}

impl CodeState {
    /// Stores a loaded file.
    pub fn set(&mut self, file: SourceFile) {
        self.lines = file
            .text
            .as_deref()
            .map(|text| {
                text.lines()
                    .map(|line| line.replace('\t', "    "))
                    .collect()
            })
            .unwrap_or_default();
        self.path = Some(file.path.clone());
        self.file = Some(file);
        self.scroll = true;
    }
}

impl App {
    /// Shows `path` in the code view, highlighting `line..=end_line`.
    pub fn open_code(&mut self, path: String, line: Option<u32>, end_line: Option<u32>) {
        self.view = View::Code;
        self.code.line = line;
        self.code.end_line = end_line.or(line);
        self.code.scroll = true;
        let loaded = self
            .code
            .file
            .as_ref()
            .is_some_and(|file| file.path == path);
        if loaded {
            return;
        }
        self.code.path = Some(path.clone());
        self.code.file = None;
        self.code.lines.clear();
        self.run_query(
            Query::Source,
            format!("Reading {path}"),
            move |engine, root, _| Ok(Job::Source(engine.source(root, &path)?)),
        );
    }

    pub(crate) fn code_view(&mut self, ui: &mut egui::Ui) {
        let Some(path) = self.code.path.clone() else {
            ui.heading("Code");
            ui.weak("Open a file from Search, Symbols, or the architecture graph.");
            return;
        };
        let mut open = false;
        ui.horizontal(|ui| {
            ui.heading(&path);
            if ui
                .small_button("Copy path")
                .on_hover_text("Copy the project-relative path")
                .clicked()
            {
                ui.ctx().copy_text(path.clone());
            }
            if ui
                .small_button("Open in editor")
                .on_hover_text(ui.ctx().format_shortcut(&crate::app::EDITOR))
                .clicked()
            {
                open = true;
            }
        });
        if open {
            self.open_in_editor(&path, self.code.line);
        }
        let Some(file) = &self.code.file else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Reading file…");
            });
            return;
        };
        match file.status {
            SourceStatus::Current => {}
            SourceStatus::Changed => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "The file changed on disk since it was analyzed. Update the index (F5) to view it.",
                );
                return;
            }
            SourceStatus::Missing => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "The file is missing or cannot be read.",
                );
                return;
            }
            SourceStatus::TooLarge => {
                ui.weak("The file is too large to display.");
                return;
            }
        }
        let range = self.code.line.map(|first| {
            let last = self.code.end_line.unwrap_or(first).max(first);
            first as usize..=last as usize
        });
        ui.weak(format!(
            "{} lines{}",
            self.code.lines.len(),
            range
                .as_ref()
                .map(|range| format!(", lines {}–{} highlighted", range.start(), range.end()))
                .unwrap_or_default()
        ));
        ui.separator();

        let row_height = ui.text_style_height(&TextStyle::Monospace);
        let digits = self.code.lines.len().max(1).to_string().len();
        let highlight = if ui.visuals().dark_mode {
            Color32::from_rgba_unmultiplied(255, 220, 90, 28)
        } else {
            Color32::from_rgba_unmultiplied(255, 200, 0, 60)
        };
        let mut area = egui::ScrollArea::both().auto_shrink(false);
        if std::mem::take(&mut self.code.scroll)
            && let Some(range) = &range
        {
            let target = (*range.start()).saturating_sub(4) as f32 * row_height;
            area = area.vertical_scroll_offset(target);
        }
        let lines = &self.code.lines;
        let number_color = ui.visuals().weak_text_color();
        let text_color = ui.visuals().text_color();
        let font = TextStyle::Monospace.resolve(ui.style());
        // `show_rows` spaces rows by the spacing of the enclosing `Ui`.
        ui.spacing_mut().item_spacing.y = 0.0;
        area.show_rows(ui, row_height, lines.len(), |ui, rows| {
            for index in rows {
                let number = index + 1;
                let marked = range.as_ref().is_some_and(|range| range.contains(&number));
                // One label per row keeps every row exactly `row_height`
                // tall, which `show_rows` and the scroll offset rely on.
                let mut job = LayoutJob::default();
                job.append(
                    &format!("{number:>digits$}  "),
                    0.0,
                    TextFormat::simple(font.clone(), number_color),
                );
                job.append(
                    &lines[index],
                    0.0,
                    TextFormat::simple(font.clone(), text_color),
                );
                if marked {
                    for section in &mut job.sections {
                        section.format.background = highlight;
                    }
                }
                ui.add(egui::Label::new(job).extend());
            }
        });
    }
}
