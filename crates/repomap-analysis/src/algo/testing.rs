//! Recognizing tests by path and name conventions.

use std::path::Path;

use repomap_core::{EntityKind, Node};

const TEST_DIRS: [&str; 5] = ["test", "tests", "__tests__", "spec", "specs"];
const SCRIPT_EXTENSIONS: [&str; 7] = ["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts"];

fn split(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, ext),
        _ => (name, ""),
    }
}

/// Whether `path` follows a common test file convention: a `tests`-like
/// directory, `test_*.py`, `*_test.py`, `*_test.rs`, `*_test.go`,
/// `*.test.ts`, `*.spec.js`, or `conftest.py`.
pub fn is_test_path(path: &Path) -> bool {
    let mut components: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let Some(file) = components.pop() else {
        return false;
    };
    if components.iter().any(|c| TEST_DIRS.contains(&c.as_str())) {
        return true;
    }
    test_subject_of(&file).is_some() || file == "conftest.py"
}

fn test_subject_of(file: &str) -> Option<String> {
    let (stem, ext) = split(file);
    match ext {
        "py" => stem
            .strip_prefix("test_")
            .or_else(|| stem.strip_suffix("_test"))
            .map(str::to_owned),
        "rs" | "go" => stem.strip_suffix("_test").map(str::to_owned),
        e if SCRIPT_EXTENSIONS.contains(&e) => {
            let (inner, marker) = split(stem);
            matches!(marker, "test" | "spec").then(|| inner.to_owned())
        }
        _ => None,
    }
}

/// The name of the module a test file is about (`test_service.py` and
/// `service.spec.ts` are about `service`), when the file name says so. Files
/// inside test directories without a marker are about their own stem.
pub fn test_subject(path: &Path) -> Option<String> {
    let file = path.file_name()?.to_string_lossy();
    test_subject_of(&file).or_else(|| is_test_path(path).then(|| split(&file).0.to_owned()))
}

/// Whether a node is a test: it lives in a test file, inside a `tests`
/// module, or is a function named like a test.
pub fn is_test_symbol(node: &Node<'_>) -> bool {
    if node.path.is_some_and(is_test_path) {
        return true;
    }
    if node.kind != EntityKind::Symbol {
        return false;
    }
    let in_tests_module = node
        .qualified_name
        .split(['.', ':'])
        .filter(|s| !s.is_empty())
        .rev()
        .skip(1)
        .any(|s| s == "tests" || s == "test");
    in_tests_module || node.name.starts_with("test_")
}

#[cfg(test)]
mod tests {
    use super::*;
    use repomap_core::{EntityId, SymbolKind};

    #[test]
    fn test_paths() {
        for yes in [
            "tests/cli.rs",
            "pkg/tests/helpers.py",
            "test_service.py",
            "app/service_test.py",
            "src/auth_test.rs",
            "web/button.test.tsx",
            "web/button.spec.js",
            "src/__tests__/x.js",
            "conftest.py",
        ] {
            assert!(is_test_path(Path::new(yes)), "{yes}");
        }
        for no in [
            "src/service.py",
            "src/testing.rs",
            "latest.py",
            "web/button.tsx",
            "tests",
        ] {
            assert!(!is_test_path(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn subjects() {
        assert_eq!(
            test_subject(Path::new("tests/test_service.py")).as_deref(),
            Some("service")
        );
        assert_eq!(
            test_subject(Path::new("a/button.spec.ts")).as_deref(),
            Some("button")
        );
        assert_eq!(
            test_subject(Path::new("tests/auth.rs")).as_deref(),
            Some("auth")
        );
        assert_eq!(test_subject(Path::new("src/auth.rs")), None);
    }

    #[test]
    fn test_symbols() {
        let node = |name: &'static str, qualified: &'static str| Node {
            id: EntityId::new(1),
            kind: EntityKind::Symbol,
            symbol_kind: Some(SymbolKind::Function),
            name,
            qualified_name: qualified,
            path: Some(Path::new("src/lib.rs")),
            line: None,
            parent: None,
        };
        assert!(is_test_symbol(&node("parses", "parser::tests::parses")));
        assert!(is_test_symbol(&node("test_load", "test_load")));
        assert!(!is_test_symbol(&node("tests", "parser::tests")));
        assert!(!is_test_symbol(&node("load", "service.load")));
    }
}
