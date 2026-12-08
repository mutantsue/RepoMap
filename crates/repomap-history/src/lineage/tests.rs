use super::*;

fn h(s: &str) -> Option<ContentHash> {
    Some(ContentHash::of(s.as_bytes()))
}

fn file(path: &str, content: &str) -> Item {
    Item {
        key: format!("file:{path}"),
        kind: EntityKind::File,
        symbol_kind: None,
        name: path.rsplit('/').next().unwrap_or(path).to_owned(),
        qualified_name: path.to_owned(),
        path: Some(PathBuf::from(path)),
        content_hash: h(content),
        decl_fingerprint: None,
        body_fingerprint: None,
    }
}

fn sym(path: &str, qname: &str, body: &str) -> Item {
    Item {
        key: format!("sym:{path}#{qname}"),
        kind: EntityKind::Symbol,
        symbol_kind: Some(SymbolKind::Function),
        name: qname.rsplit("::").next().unwrap_or(qname).to_owned(),
        qualified_name: qname.to_owned(),
        path: Some(PathBuf::from(path)),
        content_hash: None,
        decl_fingerprint: h(qname),
        body_fingerprint: h(body),
    }
}

fn find<'a>(l: &'a Lineage, from: Option<&str>, to: Option<&str>) -> Option<&'a LineageRecord> {
    l.links
        .iter()
        .find(|r| r.from.as_deref() == from && r.to.as_deref() == to)
}

#[test]
fn unchanged_snapshot_has_no_links() {
    let items = vec![file("src/a.rs", "x"), sym("src/a.rs", "f", "1")];
    let l = map(&items, &items);
    assert!(l.links.is_empty());
    assert!(l.aliases.is_empty());
}

#[test]
fn edits_are_modified() {
    let old = vec![file("src/a.rs", "x"), sym("src/a.rs", "f", "1")];
    let new = vec![file("src/a.rs", "y"), sym("src/a.rs", "f", "2")];
    let l = map(&old, &new);
    assert_eq!(l.with(LineageRelation::Modified).count(), 2);
    assert!(l.aliases.is_empty());
}

#[test]
fn file_move_keeps_identity_of_file_and_symbols() {
    let old = vec![file("src/a.rs", "x"), sym("src/a.rs", "f", "1")];
    let new = vec![file("lib/a.rs", "x"), sym("lib/a.rs", "f", "1")];
    let l = map(&old, &new);
    let link = find(&l, Some("file:src/a.rs"), Some("file:lib/a.rs")).unwrap();
    assert_eq!(link.relation, LineageRelation::Moved);
    assert_eq!(link.confidence, Confidence::High);
    let link = find(&l, Some("sym:src/a.rs#f"), Some("sym:lib/a.rs#f")).unwrap();
    assert_eq!(link.relation, LineageRelation::Moved);
    assert_eq!(
        l.aliases.get("file:lib/a.rs").map(String::as_str),
        Some("file:src/a.rs")
    );
    assert_eq!(
        l.aliases.get("sym:lib/a.rs#f").map(String::as_str),
        Some("sym:src/a.rs#f")
    );
    assert_eq!(l.with(LineageRelation::Added).count(), 0);
    assert_eq!(l.with(LineageRelation::Deleted).count(), 0);
}

#[test]
fn rename_in_same_directory() {
    let old = vec![file("src/a.rs", "x")];
    let new = vec![file("src/b.rs", "x")];
    let l = map(&old, &new);
    assert_eq!(
        find(&l, Some("file:src/a.rs"), Some("file:src/b.rs"))
            .unwrap()
            .relation,
        LineageRelation::Renamed
    );
}

#[test]
fn copy_is_added_not_moved() {
    let old = vec![file("src/a.rs", "x"), sym("src/a.rs", "f", "1")];
    let new = vec![
        file("src/a.rs", "x"),
        sym("src/a.rs", "f", "1"),
        file("src/copy.rs", "x"),
        sym("src/copy.rs", "f", "1"),
    ];
    let l = map(&old, &new);
    assert!(
        find(&l, None, Some("file:src/copy.rs"))
            .is_some_and(|r| r.relation == LineageRelation::Added)
    );
    assert!(
        find(&l, None, Some("sym:src/copy.rs#f"))
            .is_some_and(|r| r.relation == LineageRelation::Added)
    );
    assert!(l.aliases.is_empty());
    assert_eq!(l.with(LineageRelation::Moved).count(), 0);
}

#[test]
fn identical_content_in_several_files_is_ambiguous() {
    let old = vec![file("src/a.rs", "x")];
    let new = vec![file("src/b.rs", "x"), file("lib/c.rs", "x")];
    let l = map(&old, &new);
    let link = l.with(LineageRelation::Ambiguous).next().unwrap();
    assert_eq!(link.from.as_deref(), Some("file:src/a.rs"));
    assert_eq!(link.to, None);
    assert_eq!(link.candidates.len(), 2);
    assert!(l.aliases.is_empty());
    assert_eq!(l.with(LineageRelation::Added).count(), 2);
}

#[test]
fn symbol_rename_by_body() {
    let old = vec![file("src/a.rs", "x"), sym("src/a.rs", "old_name", "body")];
    let new = vec![file("src/a.rs", "y"), sym("src/a.rs", "new_name", "body")];
    let l = map(&old, &new);
    let link = find(
        &l,
        Some("sym:src/a.rs#old_name"),
        Some("sym:src/a.rs#new_name"),
    )
    .unwrap();
    assert_eq!(link.relation, LineageRelation::Renamed);
    assert!(l.aliases.contains_key("sym:src/a.rs#new_name"));
}

#[test]
fn symbol_moved_with_new_body_is_medium_and_not_aliased() {
    let old = vec![
        file("src/a.rs", "x"),
        sym("src/a.rs", "keep", "k"),
        sym("src/a.rs", "f", "1"),
        file("src/b.rs", "z"),
    ];
    let new = vec![
        file("src/a.rs", "y"),
        sym("src/a.rs", "keep", "k"),
        file("src/b.rs", "w"),
        sym("src/b.rs", "f", "2"),
    ];
    let l = map(&old, &new);
    let link = find(&l, Some("sym:src/a.rs#f"), Some("sym:src/b.rs#f")).unwrap();
    assert_eq!(link.relation, LineageRelation::Moved);
    assert_eq!(link.confidence, Confidence::Medium);
    assert!(!l.aliases.contains_key("sym:src/b.rs#f"));
}

#[test]
fn split_and_merge_are_candidates() {
    let old = vec![
        file("src/big.rs", "big"),
        sym("src/big.rs", "a", "a"),
        sym("src/big.rs", "b", "b"),
        file("src/x.rs", "x"),
        sym("src/x.rs", "x", "x"),
        file("src/y.rs", "y"),
        sym("src/y.rs", "y", "y"),
    ];
    let new = vec![
        file("src/one.rs", "1"),
        sym("src/one.rs", "a", "a"),
        file("src/two.rs", "2"),
        sym("src/two.rs", "b", "b"),
        file("src/xy.rs", "xy"),
        sym("src/xy.rs", "x", "x"),
        sym("src/xy.rs", "y", "y"),
    ];
    let l = map(&old, &new);
    let split = l.with(LineageRelation::Split).next().unwrap();
    assert_eq!(split.from.as_deref(), Some("file:src/big.rs"));
    assert_eq!(split.candidates.len(), 2);
    let merged: Vec<_> = l
        .with(LineageRelation::Merged)
        .filter_map(|r| r.from.as_deref())
        .collect();
    assert_eq!(merged, ["file:src/x.rs", "file:src/y.rs"]);
    // Split and merged files keep no identity.
    assert!(!l.aliases.keys().any(|k| k.starts_with("file:")));
}

#[test]
fn deterministic() {
    let old = vec![
        file("src/a.rs", "x"),
        file("src/b.rs", "x"),
        sym("src/a.rs", "f", "1"),
    ];
    let new = vec![
        file("lib/a.rs", "x"),
        file("lib/b.rs", "x"),
        sym("lib/a.rs", "f", "1"),
    ];
    let first = map(&old, &new);
    for _ in 0..10 {
        let again = map(&old, &new);
        assert_eq!(format!("{:?}", first.links), format!("{:?}", again.links));
    }
}

#[test]
fn git_rename_hints_link_edited_files() {
    let old = vec![file("src/a.rs", "x"), sym("src/a.rs", "f", "1")];
    let new = vec![file("lib/b.rs", "y"), sym("lib/b.rs", "f", "2")];
    let hints = [RenameHint {
        from: PathBuf::from("src/a.rs"),
        to: PathBuf::from("lib/b.rs"),
        similarity: 0.85,
    }];
    let l = map_with_hints(&old, &new, &hints);
    let link = find(&l, Some("file:src/a.rs"), Some("file:lib/b.rs")).unwrap();
    assert_eq!(link.relation, LineageRelation::Moved);
    assert_eq!(link.confidence, Confidence::High);
    assert!(link.evidence.starts_with("git rename"));
    // The symbol follows its file.
    let link = find(&l, Some("sym:src/a.rs#f"), Some("sym:lib/b.rs#f")).unwrap();
    assert_eq!(link.relation, LineageRelation::Moved);
    assert!(l.aliases.contains_key("sym:lib/b.rs#f"));
    // Without the hint the files are unrelated.
    let plain = map(&old, &new);
    assert!(find(&plain, Some("file:src/a.rs"), Some("file:lib/b.rs")).is_none());
}
