//! Interactive graph canvas: pan, zoom, selection, viewport culling, and
//! level of detail.
//!
//! Positions come from [`super::layout`] in graph space. The [`Viewport`]
//! maps them to the screen. Only nodes and edges that intersect the visible
//! area are painted, and labels, arrows, and finally boxes are dropped as
//! the view zooms out, so large graphs stay responsive.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Key, Pos2, Rect, Sense, Shape, Stroke, StrokeKind,
    Vec2, pos2, vec2,
};
use repomap_engine::graph::{GraphEdge, GraphNode};
use repomap_engine::{GraphLevel, GraphView};

use super::layout::{self, NODE_HEIGHT, Placed};

/// Smallest and largest zoom.
pub const ZOOM_RANGE: (f32, f32) = (0.05, 4.0);
/// Fitting a graph never zooms out further than this, so labels stay
/// readable; larger graphs start at the top and are panned.
pub const MIN_FIT_ZOOM: f32 = 0.55;

/// How much is drawn at a zoom level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Detail {
    /// Small dots, thin edges without arrows.
    Dots,
    /// Boxes without labels.
    Boxes,
    /// Boxes, labels, and arrows.
    Full,
}

impl Detail {
    /// Level of detail for a zoom factor.
    pub fn at(zoom: f32) -> Self {
        if zoom < 0.25 {
            Self::Dots
        } else if zoom < 0.5 {
            Self::Boxes
        } else {
            Self::Full
        }
    }
}

/// Maps graph space to screen space: `screen = origin + offset + pos * zoom`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Translation in screen points.
    pub offset: Vec2,
    /// Scale factor.
    pub zoom: f32,
}

impl Viewport {
    /// Graph position to screen position.
    pub fn to_screen(&self, origin: Pos2, pos: Pos2) -> Pos2 {
        origin + self.offset + pos.to_vec2() * self.zoom
    }

    /// Screen position to graph position.
    pub fn to_graph(&self, origin: Pos2, screen: Pos2) -> Pos2 {
        ((screen - origin - self.offset) / self.zoom).to_pos2()
    }

    /// Zooms by `factor` keeping the graph point under `pointer` fixed.
    pub fn zoom_at(&mut self, origin: Pos2, pointer: Pos2, factor: f32) {
        let anchor = self.to_graph(origin, pointer);
        self.zoom = (self.zoom * factor).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
        self.offset = pointer - origin - anchor.to_vec2() * self.zoom;
    }

    /// A viewport showing all of `bounds` centred in a view of `size`,
    /// never magnifying beyond 1. When that would zoom out below
    /// [`MIN_FIT_ZOOM`], the top of the graph is shown at that zoom instead.
    pub fn fit(bounds: Rect, size: Vec2) -> Self {
        let margin = 40.0;
        let available = (size - Vec2::splat(2.0 * margin)).max(Vec2::splat(1.0));
        let fitted = (available.x / bounds.width().max(1.0))
            .min(available.y / bounds.height().max(1.0))
            .min(1.0);
        let zoom = fitted.max(MIN_FIT_ZOOM);
        let mut offset = size / 2.0 - bounds.center().to_vec2() * zoom;
        if fitted < MIN_FIT_ZOOM && bounds.height() * zoom > available.y {
            offset.y = margin - bounds.min.y * zoom;
        }
        Self { offset, zoom }
    }

    /// The part of graph space visible in a view of `size`.
    pub fn visible(&self, size: Vec2) -> Rect {
        let origin = Pos2::ZERO;
        Rect::from_min_max(
            self.to_graph(origin, Pos2::ZERO),
            self.to_graph(origin, size.to_pos2()),
        )
    }
}

/// A laid-out graph ready to draw.
#[derive(Debug)]
pub struct GraphModel {
    /// The engine result.
    pub view: GraphView,
    /// Positions, parallel to `view.nodes`.
    pub placed: Vec<Placed>,
    /// Display labels, parallel to `view.nodes`.
    pub labels: Vec<String>,
    /// Nodes inside the focus (the others are neighbours shown for context).
    pub inside: Vec<bool>,
    /// Edges as node indices, parallel to `view.edges`.
    pub links: Vec<(usize, usize)>,
    /// Bounding box of all nodes in graph space.
    pub bounds: Rect,
    index: HashMap<String, usize>,
}

impl GraphModel {
    /// Lays out an engine graph view.
    pub fn new(view: GraphView) -> Self {
        let index: HashMap<String, usize> = view
            .nodes
            .iter()
            .enumerate()
            .map(|(position, node)| (node.id.clone(), position))
            .collect();
        let focus = view
            .focus
            .as_deref()
            .map(|focus| focus.trim_end_matches('/'));
        let inside: Vec<bool> = view
            .nodes
            .iter()
            .map(|node| focus.is_none_or(|focus| within(&node.id, focus)))
            .collect();
        let labels: Vec<String> = view
            .nodes
            .iter()
            .zip(&inside)
            .map(|(node, inside)| label(node, view.level, focus.filter(|_| *inside)))
            .collect();
        let links: Vec<(usize, usize)> = view
            .edges
            .iter()
            .filter_map(|edge| Some((*index.get(&edge.source)?, *index.get(&edge.target)?)))
            .collect();
        let placed = layout::layered(&labels, &links);
        let bounds = placed
            .iter()
            .map(node_rect)
            .reduce(|a, b| a.union(b))
            .unwrap_or(Rect::from_min_size(Pos2::ZERO, Vec2::splat(1.0)));
        Self {
            view,
            placed,
            labels,
            inside,
            links,
            bounds,
            index,
        }
    }

    /// Index of the node with `id`.
    pub fn find(&self, id: &str) -> Option<usize> {
        self.index.get(id).copied()
    }

    /// The node at a graph position.
    pub fn hit(&self, pos: Pos2) -> Option<usize> {
        self.placed
            .iter()
            .position(|placed| node_rect(placed).expand(2.0).contains(pos))
    }

    /// The nearest node from `from` in a direction, for arrow-key moves.
    pub fn step(&self, from: usize, direction: Vec2) -> Option<usize> {
        let origin = self.center(from);
        self.placed
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != from)
            .filter_map(|(index, placed)| {
                let delta = pos2(placed.x, placed.y) - origin;
                let along = delta.dot(direction);
                if along <= 1.0 {
                    return None;
                }
                let across = (delta - direction * along).length();
                Some((along + 2.0 * across, index))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, index)| index)
    }

    /// Centre of a node in graph space.
    pub fn center(&self, index: usize) -> Pos2 {
        let placed = self.placed[index];
        pos2(placed.x, placed.y)
    }

    /// Edges touching `node`: (incoming, outgoing).
    pub fn edges_of(&self, node: usize) -> (Vec<&GraphEdge>, Vec<&GraphEdge>) {
        let mut incoming = Vec::new();
        let mut outgoing = Vec::new();
        for (edge, &(source, target)) in self.view.edges.iter().zip(&self.links) {
            if target == node {
                incoming.push(edge);
            }
            if source == node {
                outgoing.push(edge);
            }
        }
        (incoming, outgoing)
    }
}

/// True when node `id` lies inside `focus` (equal, a child path, or a
/// symbol of the focused file).
pub fn within(id: &str, focus: &str) -> bool {
    id == focus
        || id
            .strip_prefix(focus)
            .is_some_and(|rest| rest.starts_with('/') || rest.starts_with('#'))
}

fn label(node: &GraphNode, level: GraphLevel, focus: Option<&str>) -> String {
    let id = node.id.as_str();
    if level == GraphLevel::Symbol
        && let Some((_, symbol)) = id.split_once('#')
    {
        return symbol.to_owned();
    }
    match focus {
        Some(focus) if focus != "." && id != focus => id
            .strip_prefix(focus)
            .map_or(id, |rest| rest.trim_start_matches('/'))
            .to_owned(),
        _ => id.to_owned(),
    }
}

pub(crate) fn node_rect(placed: &Placed) -> Rect {
    Rect::from_center_size(pos2(placed.x, placed.y), vec2(placed.width, NODE_HEIGHT))
}

/// Interaction state of a canvas, kept between frames.
#[derive(Debug, Default)]
pub struct CanvasState {
    /// Current viewport; `None` fits the graph on the next frame.
    pub viewport: Option<Viewport>,
    /// Selected node.
    pub selected: Option<usize>,
    /// Text that highlights matching nodes and fades the others.
    pub filter: String,
    /// Hide edges whose every underlying relationship is a candidate.
    pub hide_candidates: bool,
    /// Change marks by node id, from a comparison shown on the graph.
    pub marks: Arc<HashMap<String, ChangeMark>>,
    /// Screen area of the canvas in the last frame (for screenshots).
    pub last_rect: Option<Rect>,
}

/// How a graph node changed in the comparison shown on the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeMark {
    /// Only in the target revision.
    Added,
    /// Only in the base revision.
    Removed,
    /// Changed, renamed, moved, or contains changes.
    Changed,
}

impl ChangeMark {
    /// Every mark, in legend order.
    pub const ALL: [Self; 3] = [Self::Added, Self::Removed, Self::Changed];

    /// One-character badge, readable without colour.
    pub fn badge(self) -> &'static str {
        match self {
            Self::Added => "+",
            Self::Removed => "-",
            Self::Changed => "~",
        }
    }

    /// Legend text.
    pub fn label(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Changed => "changed",
        }
    }

    /// Colour for the current theme.
    pub fn color(self, dark: bool) -> Color32 {
        match (self, dark) {
            (Self::Added, false) => Color32::from_rgb(26, 127, 55),
            (Self::Added, true) => Color32::from_rgb(87, 201, 120),
            (Self::Removed, false) => Color32::from_rgb(207, 34, 46),
            (Self::Removed, true) => Color32::from_rgb(248, 113, 113),
            (Self::Changed, false) => Color32::from_rgb(176, 108, 0),
            (Self::Changed, true) => Color32::from_rgb(240, 180, 60),
        }
    }

    /// Combines two marks for the same node.
    pub fn merge(self, other: Self) -> Self {
        if self == other { self } else { Self::Changed }
    }
}

/// What happened on the canvas this frame.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CanvasResponse {
    /// A node was selected (click or arrow key).
    pub selected: Option<usize>,
    /// A node was activated (double click or Enter).
    pub activated: Option<usize>,
    /// Backspace: go up one level.
    pub up: bool,
    /// Nodes painted this frame (after culling).
    pub painted: usize,
}

/// Colour of a relationship kind.
pub fn kind_color(kind: &str, dark: bool) -> Color32 {
    let (light, night) = match kind {
        "CALLS" => (
            Color32::from_rgb(30, 130, 76),
            Color32::from_rgb(96, 200, 130),
        ),
        "IMPORTS" => (
            Color32::from_rgb(34, 102, 204),
            Color32::from_rgb(110, 160, 250),
        ),
        "INHERITS" | "IMPLEMENTS" => (
            Color32::from_rgb(136, 64, 170),
            Color32::from_rgb(196, 140, 236),
        ),
        "EXPORTS" => (
            Color32::from_rgb(0, 128, 128),
            Color32::from_rgb(90, 200, 200),
        ),
        "DEPENDS_ON" => (
            Color32::from_rgb(196, 110, 0),
            Color32::from_rgb(240, 170, 80),
        ),
        _ => (Color32::from_gray(120), Color32::from_gray(150)),
    };
    if dark { night } else { light }
}

/// Legend entries: relationship kinds in drawing colours.
pub const LEGEND: [(&str, &str); 6] = [
    ("CALLS", "calls"),
    ("IMPORTS", "imports"),
    ("INHERITS", "inherits / implements"),
    ("REFERENCES", "references"),
    ("EXPORTS", "exports"),
    ("DEPENDS_ON", "depends on"),
];

pub(crate) fn dominant_kind(edge: &GraphEdge) -> &str {
    edge.kinds
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
        .map_or("REFERENCES", |(kind, _)| kind.as_str())
}

/// Draws `model` filling the available space and handles input.
pub fn show(ui: &mut egui::Ui, model: &Arc<GraphModel>, state: &mut CanvasState) -> CanvasResponse {
    let mut result = CanvasResponse::default();
    let size = ui.available_size().max(vec2(100.0, 100.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    state.last_rect = Some(rect);
    let origin = rect.min;
    let viewport = state
        .viewport
        .get_or_insert_with(|| Viewport::fit(model.bounds, rect.size()));

    // Pan with drag, zoom with the wheel or a pinch around the pointer.
    if response.dragged() {
        viewport.offset += response.drag_delta();
    }
    if let Some(pointer) = response.hover_pos() {
        let (scroll, pinch) = ui.input(|input| (input.smooth_scroll_delta.y, input.zoom_delta()));
        let factor = pinch * (scroll * 0.0025).exp();
        if (factor - 1.0).abs() > f32::EPSILON {
            viewport.zoom_at(origin, pointer, factor);
        }
    }
    let viewport = *viewport;

    let pointer_node = response
        .hover_pos()
        .and_then(|pointer| model.hit(viewport.to_graph(origin, pointer)));
    if response.clicked() {
        response.request_focus();
        state.selected = pointer_node;
        result.selected = pointer_node;
    }
    if response.double_clicked() && pointer_node.is_some() {
        result.activated = pointer_node;
    }
    if response.has_focus() {
        handle_keys(ui, model, state, &mut result, rect.size());
    }

    let painter = ui.painter_at(rect);
    let visuals = ui.visuals().clone();
    painter.rect_filled(rect, CornerRadius::ZERO, visuals.extreme_bg_color);
    let dark = visuals.dark_mode;
    let detail = Detail::at(viewport.zoom);
    let visible = viewport.visible(rect.size()).expand(40.0);
    let filter = state.filter.trim().to_lowercase();
    let matches = |index: usize| {
        filter.is_empty() || model.view.nodes[index].id.to_lowercase().contains(&filter)
    };
    let focus_node = state.selected.or(pointer_node);

    // Edges first, so nodes cover their ends.
    for (edge, &(source, target)) in model.view.edges.iter().zip(&model.links) {
        let candidate_only = edge.candidates == edge.weight;
        if state.hide_candidates && candidate_only {
            continue;
        }
        let (a, b) = (model.center(source), model.center(target));
        if !visible.intersects(Rect::from_two_pos(a, b)) {
            continue;
        }
        let touched = focus_node.is_some_and(|node| node == source || node == target);
        let mut color = kind_color(dominant_kind(edge), dark);
        if focus_node.is_some() && !touched {
            color = color.gamma_multiply(0.25);
        } else if !(matches(source) && matches(target)) {
            color = color.gamma_multiply(0.3);
        }
        let width = if detail == Detail::Dots {
            1.0
        } else {
            (1.0 + (edge.weight as f32).log2() * 0.5).min(4.0) + if touched { 1.0 } else { 0.0 }
        };
        let (sa, sb) = endpoints(&model.placed[source], &model.placed[target]);
        let start = viewport.to_screen(origin, sa);
        let end = viewport.to_screen(origin, sb);
        let stroke = Stroke::new(width, color);
        if candidate_only {
            painter.extend(Shape::dashed_line(&[start, end], stroke, 6.0, 4.0));
        } else {
            painter.line_segment([start, end], stroke);
        }
        if detail == Detail::Full {
            arrow_head(&painter, start, end, color, 5.0 + width);
        }
    }

    // Labels scale with their boxes, which are sized for 13-point text.
    let font = FontId::proportional(13.0 * viewport.zoom.min(1.4));
    for (index, placed) in model.placed.iter().enumerate() {
        let bounds = node_rect(placed);
        if !visible.intersects(bounds) {
            continue;
        }
        result.painted += 1;
        let node = &model.view.nodes[index];
        let selected = state.selected == Some(index);
        let hovered = pointer_node == Some(index);
        let mut fill = node_fill(node.kind, dark);
        let mut text = visuals.text_color();
        if !model.inside[index] {
            fill = fill.gamma_multiply(0.55);
            text = visuals.weak_text_color();
        }
        if !matches(index) {
            fill = fill.gamma_multiply(0.35);
            text = text.gamma_multiply(0.4);
        }
        let screen = Rect::from_min_max(
            viewport.to_screen(origin, bounds.min),
            viewport.to_screen(origin, bounds.max),
        );
        if detail == Detail::Dots {
            painter.circle_filled(screen.center(), 3.0, fill);
            continue;
        }
        let mark = state.marks.get(&node.id).copied();
        let stroke = if selected {
            Stroke::new(2.5, visuals.selection.stroke.color)
        } else if let Some(mark) = mark {
            Stroke::new(2.5, mark.color(dark))
        } else if hovered {
            Stroke::new(1.5, visuals.widgets.hovered.fg_stroke.color)
        } else {
            Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color)
        };
        painter.rect(
            screen,
            CornerRadius::same(4),
            fill,
            stroke,
            StrokeKind::Inside,
        );
        if let Some(mark) = mark {
            let badge = Rect::from_center_size(screen.right_top(), vec2(16.0, 16.0));
            painter.circle_filled(badge.center(), 8.0, mark.color(dark));
            painter.text(
                badge.center(),
                Align2::CENTER_CENTER,
                mark.badge(),
                FontId::monospace(12.0),
                Color32::WHITE,
            );
        }
        if detail == Detail::Full || selected || hovered {
            painter.text(
                screen.center(),
                Align2::CENTER_CENTER,
                &model.labels[index],
                font.clone(),
                text,
            );
        }
    }
    legend(&painter, rect, dark, &visuals, !state.marks.is_empty());
    if let Some(index) = pointer_node {
        let node = &model.view.nodes[index];
        response.on_hover_text_at_pointer(format!(
            "{}\n{} files, {} symbols",
            node.id, node.files, node.symbols
        ));
    }
    result
}

fn handle_keys(
    ui: &egui::Ui,
    model: &GraphModel,
    state: &mut CanvasState,
    result: &mut CanvasResponse,
    size: Vec2,
) {
    let moves = [
        (Key::ArrowLeft, vec2(-1.0, 0.0)),
        (Key::ArrowRight, vec2(1.0, 0.0)),
        (Key::ArrowUp, vec2(0.0, -1.0)),
        (Key::ArrowDown, vec2(0.0, 1.0)),
    ];
    for (key, direction) in moves {
        if ui.input(|input| input.key_pressed(key)) {
            let next = match state.selected {
                Some(current) => model.step(current, direction),
                None => (!model.placed.is_empty()).then_some(0),
            };
            if let Some(next) = next {
                state.selected = Some(next);
                result.selected = Some(next);
                // Keep the selection on screen.
                if let Some(viewport) = &mut state.viewport {
                    let screen = viewport.to_screen(Pos2::ZERO, model.center(next));
                    let inner = Rect::from_min_size(Pos2::ZERO, size).shrink(60.0);
                    if !inner.contains(screen) {
                        viewport.offset += size / 2.0 - screen.to_vec2();
                    }
                }
            }
        }
    }
    if ui.input(|input| input.key_pressed(Key::Enter)) {
        result.activated = state.selected;
    }
    if ui.input(|input| input.key_pressed(Key::Backspace)) {
        result.up = true;
    }
    if ui.input(|input| input.key_pressed(Key::F)) {
        state.viewport = None;
    }
}

/// Attachment points: bottom of the upper box to top of the lower one, or
/// side to side for nodes in the same row.
fn endpoints(source: &Placed, target: &Placed) -> (Pos2, Pos2) {
    let half = NODE_HEIGHT / 2.0;
    if (source.y - target.y).abs() < 1.0 {
        let direction = if target.x >= source.x { 1.0 } else { -1.0 };
        (
            pos2(source.x + direction * source.width / 2.0, source.y),
            pos2(target.x - direction * target.width / 2.0, target.y),
        )
    } else if source.y < target.y {
        (
            pos2(source.x, source.y + half),
            pos2(target.x, target.y - half),
        )
    } else {
        (
            pos2(source.x, source.y - half),
            pos2(target.x, target.y + half),
        )
    }
}

fn arrow_head(painter: &egui::Painter, start: Pos2, end: Pos2, color: Color32, size: f32) {
    let direction = (end - start).normalized();
    if !direction.is_finite() || direction == Vec2::ZERO {
        return;
    }
    let normal = vec2(-direction.y, direction.x);
    let base = end - direction * size;
    painter.add(Shape::convex_polygon(
        vec![end, base + normal * size * 0.5, base - normal * size * 0.5],
        color,
        Stroke::NONE,
    ));
}

pub(crate) fn node_fill(kind: &str, dark: bool) -> Color32 {
    let (light, night) = match kind {
        "package" => (
            Color32::from_rgb(222, 232, 250),
            Color32::from_rgb(40, 56, 86),
        ),
        "module" => (
            Color32::from_rgb(226, 242, 232),
            Color32::from_rgb(38, 70, 54),
        ),
        "file" => (
            Color32::from_rgb(244, 244, 244),
            Color32::from_rgb(56, 56, 60),
        ),
        "symbol" => (
            Color32::from_rgb(250, 240, 222),
            Color32::from_rgb(78, 64, 40),
        ),
        _ => (
            Color32::from_rgb(236, 236, 236),
            Color32::from_rgb(48, 48, 48),
        ),
    };
    if dark { night } else { light }
}

fn legend(painter: &egui::Painter, rect: Rect, dark: bool, visuals: &egui::Visuals, marks: bool) {
    let font = FontId::proportional(11.0);
    let line = 15.0;
    let rows = LEGEND.len() + 1 + if marks { ChangeMark::ALL.len() } else { 0 };
    let height = line * rows as f32 + 10.0;
    let frame = Rect::from_min_size(
        pos2(rect.min.x + 8.0, rect.max.y - height - 8.0),
        vec2(170.0, height),
    );
    painter.rect(
        frame,
        CornerRadius::same(4),
        visuals.window_fill.gamma_multiply(0.9),
        Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color),
        StrokeKind::Inside,
    );
    let mut y = frame.min.y + 5.0 + line / 2.0;
    for (kind, text) in LEGEND {
        let x = frame.min.x + 8.0;
        painter.line_segment(
            [pos2(x, y), pos2(x + 22.0, y)],
            Stroke::new(2.0, kind_color(kind, dark)),
        );
        painter.text(
            pos2(x + 30.0, y),
            Align2::LEFT_CENTER,
            text,
            font.clone(),
            visuals.text_color(),
        );
        y += line;
    }
    let x = frame.min.x + 8.0;
    painter.extend(Shape::dashed_line(
        &[pos2(x, y), pos2(x + 22.0, y)],
        Stroke::new(2.0, visuals.weak_text_color()),
        4.0,
        3.0,
    ));
    painter.text(
        pos2(x + 30.0, y),
        Align2::LEFT_CENTER,
        "candidates only",
        font.clone(),
        visuals.text_color(),
    );
    if !marks {
        return;
    }
    for mark in ChangeMark::ALL {
        y += line;
        painter.circle_filled(pos2(x + 11.0, y), 6.0, mark.color(dark));
        painter.text(
            pos2(x + 11.0, y),
            Align2::CENTER_CENTER,
            mark.badge(),
            FontId::monospace(10.0),
            Color32::WHITE,
        );
        painter.text(
            pos2(x + 30.0, y),
            Align2::LEFT_CENTER,
            format!("node {}", mark.label()),
            font.clone(),
            visuals.text_color(),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn node(id: &str, kind: &'static str) -> GraphNode {
        GraphNode {
            id: id.to_owned(),
            kind,
            files: 1,
            symbols: 2,
            symbol_kind: None,
            entity: None,
            line: None,
        }
    }

    fn edge(source: &str, target: &str) -> GraphEdge {
        GraphEdge {
            source: source.to_owned(),
            target: target.to_owned(),
            kinds: BTreeMap::from([("IMPORTS".to_owned(), 1)]),
            weight: 1,
            candidates: 0,
        }
    }

    fn model() -> GraphModel {
        GraphModel::new(GraphView {
            snapshot: 1,
            level: GraphLevel::File,
            focus: Some("src".to_owned()),
            nodes: vec![
                node("lib/util.rs", "file"),
                node("src/a.rs", "file"),
                node("src/b.rs", "file"),
            ],
            edges: vec![
                edge("src/a.rs", "src/b.rs"),
                edge("src/b.rs", "lib/util.rs"),
            ],
            unresolved: 0,
            external: 0,
            truncated: false,
        })
    }

    #[test]
    fn viewport_round_trips_and_zooms_around_the_pointer() {
        let origin = pos2(10.0, 20.0);
        let mut viewport = Viewport {
            offset: vec2(5.0, 5.0),
            zoom: 1.0,
        };
        let point = pos2(100.0, 50.0);
        let screen = viewport.to_screen(origin, point);
        assert_eq!(viewport.to_graph(origin, screen), point);
        viewport.zoom_at(origin, screen, 2.0);
        assert_eq!(viewport.zoom, 2.0);
        let after = viewport.to_screen(origin, point);
        assert!(
            (after - screen).length() < 0.01,
            "pointer stays on the same point"
        );
        viewport.zoom_at(origin, screen, 1000.0);
        assert_eq!(viewport.zoom, ZOOM_RANGE.1);
    }

    #[test]
    fn fit_shows_everything_without_magnifying() {
        let bounds = Rect::from_min_max(pos2(-100.0, 0.0), pos2(900.0, 400.0));
        let viewport = Viewport::fit(bounds, vec2(1000.0, 600.0));
        assert!(viewport.zoom < 1.0);
        let visible = viewport.visible(vec2(1000.0, 600.0));
        assert!(visible.contains_rect(bounds));
        // Too large to fit readably: the top is shown at the minimum zoom.
        let tall = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 4000.0));
        let viewport = Viewport::fit(tall, vec2(600.0, 400.0));
        assert_eq!(viewport.zoom, MIN_FIT_ZOOM);
        assert!((viewport.to_screen(Pos2::ZERO, pos2(200.0, 0.0)).y - 40.0).abs() < 0.01);
        let small = Viewport::fit(
            Rect::from_min_size(Pos2::ZERO, vec2(10.0, 10.0)),
            vec2(600.0, 400.0),
        );
        assert_eq!(small.zoom, 1.0);
    }

    #[test]
    fn detail_drops_with_zoom() {
        assert_eq!(Detail::at(1.0), Detail::Full);
        assert_eq!(Detail::at(0.4), Detail::Boxes);
        assert_eq!(Detail::at(0.1), Detail::Dots);
    }

    #[test]
    fn model_labels_focus_and_navigation() {
        let model = model();
        assert_eq!(model.labels, ["lib/util.rs", "a.rs", "b.rs"]);
        assert_eq!(model.inside, [false, true, true]);
        let a = model.find("src/a.rs").unwrap();
        let b = model.find("src/b.rs").unwrap();
        assert!(model.center(a).y < model.center(b).y);
        assert_eq!(model.hit(model.center(a)), Some(a));
        assert_eq!(model.hit(pos2(-10_000.0, 0.0)), None);
        assert_eq!(model.step(a, vec2(0.0, 1.0)), Some(b));
        assert_eq!(model.step(a, vec2(0.0, -1.0)), None);
        let (incoming, outgoing) = model.edges_of(b);
        assert_eq!(incoming.len(), 1);
        assert_eq!(outgoing[0].target, "lib/util.rs");
    }

    #[test]
    fn focus_containment_and_symbol_labels() {
        assert!(within("src/a.rs", "src"));
        assert!(within("src/a.rs#main", "src/a.rs"));
        assert!(!within("srcx/a.rs", "src"));
        let symbol = GraphNode {
            symbol_kind: Some("function"),
            line: Some(3),
            ..node("src/a.rs#Store::load", "symbol")
        };
        assert_eq!(
            label(&symbol, GraphLevel::Symbol, Some("src/a.rs")),
            "Store::load"
        );
    }

    #[test]
    fn canvas_renders_headlessly_and_culls() {
        let ctx = egui::Context::default();
        let model = Arc::new(model());
        let mut state = CanvasState::default();
        let mut painted = 0;
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            ..Default::default()
        };
        ctx.run_ui(input(), |ui| painted = show(ui, &model, &mut state).painted)
            .drop_without_applying_deltas();
        assert_eq!(painted, 3);
        // Move everything far off screen: nothing is painted.
        state.viewport = Some(Viewport {
            offset: vec2(-100_000.0, 0.0),
            zoom: 1.0,
        });
        ctx.run_ui(input(), |ui| painted = show(ui, &model, &mut state).painted)
            .drop_without_applying_deltas();
        assert_eq!(painted, 0);
    }
}
