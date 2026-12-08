//! SVG drawing of a laid-out graph, with the same positions, colours, and
//! change marks as the canvas (light palette, so it prints well).

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;

use eframe::egui::Color32;

use super::canvas::{
    ChangeMark, GraphModel, LEGEND, dominant_kind, kind_color, node_fill, node_rect,
};
use super::layout::NODE_HEIGHT;

const MARGIN: f32 = 24.0;

fn hex(color: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b())
}

fn xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

fn marker_id(kind: &str) -> String {
    format!(
        "arrow-{}",
        kind.chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .to_lowercase()
    )
}

/// Draws `model` as a standalone SVG document. `marks` adds the change
/// borders and badges of a comparison, as on the canvas.
pub fn render(model: &GraphModel, marks: &HashMap<String, ChangeMark>) -> String {
    let bounds = model.bounds;
    let width = bounds.width() + 2.0 * MARGIN;
    let height = bounds.height() + 2.0 * MARGIN;
    let (dx, dy) = (MARGIN - bounds.min.x, MARGIN - bounds.min.y);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.0}\" height=\"{height:.0}\" \
         viewBox=\"0 0 {width:.0} {height:.0}\" font-family=\"Helvetica, Arial, sans-serif\" font-size=\"12\">"
    );
    let _ = writeln!(
        out,
        "  <rect width=\"100%\" height=\"100%\" fill=\"#ffffff\"/>"
    );
    let kinds: BTreeSet<&str> = model.view.edges.iter().map(dominant_kind).collect();
    out.push_str("  <defs>\n");
    for kind in &kinds {
        let _ = writeln!(
            out,
            "    <marker id=\"{}\" viewBox=\"0 0 10 10\" refX=\"10\" refY=\"5\" markerWidth=\"7\" \
             markerHeight=\"7\" orient=\"auto-start-reverse\"><path d=\"M0,0 L10,5 L0,10 z\" fill=\"{}\"/></marker>",
            marker_id(kind),
            hex(kind_color(kind, false))
        );
    }
    out.push_str("  </defs>\n  <g id=\"edges\" fill=\"none\">\n");
    for (edge, &(s, t)) in model.view.edges.iter().zip(&model.links) {
        if s == t {
            continue;
        }
        let (a, b) = (&model.placed[s], &model.placed[t]);
        let half = NODE_HEIGHT / 2.0;
        let (y1, y2) = if b.y > a.y {
            (a.y + half, b.y - half)
        } else if b.y < a.y {
            (a.y - half, b.y + half)
        } else {
            (a.y, b.y)
        };
        let kind = dominant_kind(edge);
        let dash = if edge.candidates >= edge.weight {
            " stroke-dasharray=\"5 4\""
        } else {
            ""
        };
        let stroke = (1.0 + (edge.weight as f32).ln_1p() * 0.6).min(4.0);
        let _ = writeln!(
            out,
            "    <line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"{}\" stroke-width=\"{stroke:.1}\"{dash} marker-end=\"url(#{})\"><title>{} -&gt; {} ({})</title></line>",
            a.x + dx,
            y1 + dy,
            b.x + dx,
            y2 + dy,
            hex(kind_color(kind, false)),
            marker_id(kind),
            xml(&edge.source),
            xml(&edge.target),
            edge.weight
        );
    }
    out.push_str("  </g>\n  <g id=\"nodes\">\n");
    for (i, node) in model.view.nodes.iter().enumerate() {
        let rect = node_rect(&model.placed[i]).translate(eframe::egui::vec2(dx, dy));
        let mark = marks.get(&node.id).copied();
        let (stroke, stroke_width) = match mark {
            Some(mark) => (hex(mark.color(false)), 2.5),
            None => ("#8a8a8a".to_owned(), 1.0),
        };
        let opacity = if model.inside[i] {
            ""
        } else {
            " opacity=\"0.6\""
        };
        let _ = writeln!(
            out,
            "    <g{opacity}><title>{}</title><rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"4\" fill=\"{}\" stroke=\"{stroke}\" stroke-width=\"{stroke_width}\"/>\
             <text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\" dominant-baseline=\"central\" fill=\"#1e1e1e\">{}</text>",
            xml(&node.id),
            rect.min.x,
            rect.min.y,
            rect.width(),
            rect.height(),
            hex(node_fill(node.kind, false)),
            rect.center().x,
            rect.center().y,
            xml(&model.labels[i])
        );
        if let Some(mark) = mark {
            let _ = write!(
                out,
                "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"7\" fill=\"{}\"/><text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\" dominant-baseline=\"central\" font-size=\"10\" font-weight=\"bold\" fill=\"#ffffff\">{}</text>",
                rect.max.x,
                rect.min.y,
                hex(mark.color(false)),
                rect.max.x,
                rect.min.y,
                xml(mark.badge())
            );
        }
        out.push_str("</g>\n");
    }
    out.push_str("  </g>\n");
    // Legend: the relationship kinds drawn.
    let shown: Vec<(&str, &str)> = LEGEND
        .iter()
        .copied()
        .filter(|(kind, _)| kinds.contains(kind))
        .collect();
    if !shown.is_empty() {
        out.push_str("  <g id=\"legend\" font-size=\"11\">\n");
        for (row, (kind, label)) in shown.iter().enumerate() {
            let y = 14.0 + row as f32 * 15.0;
            let _ = writeln!(
                out,
                "    <line x1=\"8\" y1=\"{y:.0}\" x2=\"28\" y2=\"{y:.0}\" stroke=\"{}\" stroke-width=\"2\"/><text x=\"34\" y=\"{y:.0}\" dominant-baseline=\"central\" fill=\"#1e1e1e\">{}</text>",
                hex(kind_color(kind, false)),
                xml(label)
            );
        }
        out.push_str("  </g>\n");
    }
    out.push_str("</svg>\n");
    out
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use repomap_engine::graph::{GraphEdge, GraphNode};
    use repomap_engine::{GraphLevel, GraphView};

    use super::render;
    use crate::graph::{ChangeMark, GraphModel};

    #[test]
    fn draws_every_node_and_edge_with_escaped_labels() {
        let node = |id: &str| GraphNode {
            id: id.to_owned(),
            kind: "file",
            files: 1,
            symbols: 0,
            symbol_kind: None,
            line: None,
            entity: None,
        };
        let mut kinds = BTreeMap::new();
        kinds.insert("IMPORTS".to_owned(), 1);
        let model = GraphModel::new(GraphView {
            snapshot: 1,
            level: GraphLevel::File,
            focus: None,
            nodes: vec![node("a<b>.rs"), node("c&d.rs")],
            edges: vec![GraphEdge {
                source: "a<b>.rs".to_owned(),
                target: "c&d.rs".to_owned(),
                kinds,
                weight: 1,
                candidates: 0,
            }],
            unresolved: 0,
            external: 0,
            truncated: false,
        });
        let mut marks = HashMap::new();
        marks.insert("c&d.rs".to_owned(), ChangeMark::Added);
        let svg = render(&model, &marks);
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(svg.ends_with("</svg>\n"));
        assert!(svg.contains(">a&lt;b&gt;.rs</text>"));
        assert!(svg.contains(">c&amp;d.rs</text>"));
        assert_eq!(svg.matches("<rect x=").count(), 2);
        assert_eq!(
            svg.matches("<line x1=").count(),
            2,
            "one edge and one legend row"
        );
        assert!(svg.contains("marker-end=\"url(#arrow-imports)\""));
        assert!(svg.contains(">+</text>"), "the added badge");
    }
}
