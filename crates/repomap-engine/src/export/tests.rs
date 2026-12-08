use std::collections::BTreeMap;

use super::{ExportFormat, csv, dot, graph, md, mermaid, xml};
use crate::graph::{GraphEdge, GraphLevel, GraphNode, GraphView};

fn node(id: &str) -> GraphNode {
    GraphNode {
        id: id.to_owned(),
        kind: "file",
        files: 1,
        symbols: 2,
        symbol_kind: None,
        line: None,
        entity: None,
    }
}

fn view() -> GraphView {
    let mut kinds = BTreeMap::new();
    kinds.insert("CALLS".to_owned(), 2);
    kinds.insert("IMPORTS".to_owned(), 1);
    let mut weak = BTreeMap::new();
    weak.insert("CALLS".to_owned(), 1);
    GraphView {
        snapshot: 7,
        level: GraphLevel::File,
        focus: None,
        nodes: vec![
            node("src/a \"quoted\" <x>.rs"),
            node("src/b|c,d.rs"),
            node("src/e#f.rs"),
        ],
        edges: vec![
            GraphEdge {
                source: "src/a \"quoted\" <x>.rs".to_owned(),
                target: "src/b|c,d.rs".to_owned(),
                kinds,
                weight: 3,
                candidates: 0,
            },
            GraphEdge {
                source: "src/b|c,d.rs".to_owned(),
                target: "src/e#f.rs".to_owned(),
                kinds: weak,
                weight: 1,
                candidates: 1,
            },
        ],
        unresolved: 0,
        external: 0,
        truncated: false,
    }
}

#[test]
fn escaping_per_format() {
    assert_eq!(md("a|b\\c\nd"), "a\\|b\\\\c d");
    assert_eq!(csv("plain"), "plain");
    assert_eq!(csv("a,\"b\""), "\"a,\"\"b\"\"\"");
    assert_eq!(
        xml("<a & 'b' \"c\">\u{1}"),
        "&lt;a &amp; &apos;b&apos; &quot;c&quot;&gt;"
    );
    assert_eq!(dot("a\"b\\c"), "\"a\\\"b\\\\c\"");
    assert_eq!(mermaid("a\"b#c<d>"), "\"a#quot;b#35;c#lt;d#gt;\"");
}

#[test]
fn mermaid_uses_safe_ids_and_marks_candidate_edges() {
    let text = graph(&view(), ExportFormat::Mermaid);
    assert_eq!(
        text,
        "flowchart TD\n  n0[\"src/a #quot;quoted#quot; #lt;x#gt;.rs\"]\n  n1[\"src/b|c,d.rs\"]\n  n2[\"src/e#35;f.rs\"]\n  n0 -->|3| n1\n  n1 -.-> n2\n"
    );
}

#[test]
fn csv_lists_edges_with_quoted_fields() {
    let text = graph(&view(), ExportFormat::Csv);
    let lines: Vec<&str> = text.split("\r\n").collect();
    assert_eq!(
        lines[0],
        "source,source_kind,target,target_kind,weight,candidates,kinds"
    );
    assert_eq!(
        lines[1],
        "\"src/a \"\"quoted\"\" <x>.rs\",file,\"src/b|c,d.rs\",file,3,0,CALLS:2 IMPORTS:1"
    );
    assert_eq!(
        lines[2],
        "\"src/b|c,d.rs\",file,src/e#f.rs,file,1,1,CALLS:1"
    );
    assert_eq!(lines.len(), 4, "{text}");
}

#[test]
fn dot_and_graphml_are_well_formed() {
    let text = graph(&view(), ExportFormat::Dot);
    assert!(text.starts_with("digraph repomap {\n"));
    assert!(text.contains("\"src/a \\\"quoted\\\" <x>.rs\" -> \"src/b|c,d.rs\" [weight=3"));
    assert!(text.contains("style=dashed"));
    assert!(text.ends_with("}\n"));

    let text = graph(&view(), ExportFormat::GraphMl);
    assert!(text.contains("<node id=\"src/a &quot;quoted&quot; &lt;x&gt;.rs\">"));
    assert!(text.contains("<edge id=\"e1\" source=\"src/b|c,d.rs\" target=\"src/e#f.rs\">"));
    assert_eq!(text.matches("<node ").count(), 3);
    assert_eq!(text.matches("</node>").count(), 3);
    assert_eq!(text.matches("<edge ").count(), 2);
    assert!(text.ends_with("</graphml>\n"));
}

#[test]
fn markdown_and_json_carry_every_node_and_edge() {
    let text = graph(&view(), ExportFormat::Markdown);
    assert!(text.starts_with("# file graph of snap:7\n"));
    assert!(text.contains("```mermaid\nflowchart TD\n"));
    assert!(text.contains("| src/b\\|c,d.rs | file | 1 | 2 |"));
    assert!(text.contains("| src/b\\|c,d.rs | src/e#f.rs | 1 | 1 | CALLS:1 |"));

    let text = graph(&view(), ExportFormat::Json);
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(value["edges"][0]["weight"], 3);
    // Deterministic: the same view gives the same bytes.
    assert_eq!(text, graph(&view(), ExportFormat::Json));
}
