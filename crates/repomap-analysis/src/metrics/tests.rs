use std::path::Path;

use repomap_core::{Language, SourceText};

use super::Complexity;
use crate::parse_file;

fn measure(path: &str, language: Language, src: &str) -> Vec<(String, Option<Complexity>)> {
    let parsed = parse_file(
        Path::new(path),
        language,
        &SourceText::from_bytes(src.as_bytes()),
    )
    .unwrap();
    parsed
        .declarations
        .into_iter()
        .map(|d| (d.qualified_name, d.complexity))
        .collect()
}

fn of(found: &[(String, Option<Complexity>)], name: &str) -> (u32, u32) {
    let c = found
        .iter()
        .find(|(n, _)| n == name)
        .and_then(|(_, c)| *c)
        .unwrap_or_else(|| panic!("no metrics for {name}: {found:?}"));
    (c.cyclomatic, c.nesting)
}

#[test]
fn rust_branches_arms_and_short_circuits() {
    let found = measure(
        "src/lib.rs",
        Language::Rust,
        r#"
pub struct S;

pub fn straight() -> u32 { 1 }

pub fn branchy(x: u32, y: bool) -> u32 {
    if x > 1 && y {
        for i in 0..x {
            while i > 2 {
                return 1;
            }
        }
    } else if x == 0 || !y {
        return 2;
    } else {
        return 3;
    }
    match x {
        0 => 0,
        1 => 1,
        _ => 2,
    }
}

impl S {
    fn method(&self, v: Option<u32>) -> u32 {
        let f = |a: u32| if a > 0 { a } else { 0 };
        fn inner(z: u32) -> u32 { if z > 0 { 1 } else { 0 } }
        f(v.unwrap_or(0)) + inner(1)
    }
}
"#,
    );
    // 1 + if + && + for + while + else-if + || + 2 extra arms
    assert_eq!(of(&found, "branchy"), (9, 3));
    assert_eq!(of(&found, "straight"), (1, 0));
    // The closure counts; the nested function does not.
    assert_eq!(of(&found, "S::method"), (2, 1));
    assert!(found.iter().any(|(n, c)| n == "S" && c.is_none()));
}

#[test]
fn python_elif_comprehensions_and_handlers() {
    let found = measure(
        "app/m.py",
        Language::Python,
        r#"
def f(items, flag):
    if flag and items:
        return [x for x in items if x]
    elif flag or not items:
        try:
            with open("p") as h:
                return 1 if h else 2
        except OSError:
            return 3
    else:
        return 0

class C:
    def m(self, v):
        match v:
            case 1:
                return "a"
            case 2:
                return "b"
            case _:
                return "c"
"#,
    );
    // 1 + if + and + for_in + if_clause + elif + or + conditional + except
    assert_eq!(of(&found, "f"), (9, 3));
    // 1 + two extra cases
    assert_eq!(of(&found, "C.m"), (3, 1));
}

#[test]
fn ecmascript_switch_ternary_and_nullish() {
    let found = measure(
        "src/a.ts",
        Language::TypeScript,
        r#"
export function g(a: number, b?: string): string {
    switch (a) {
        case 1: return "one";
        case 2: return b ?? "two";
        default: return a > 3 ? "many" : "few";
    }
}

export class K {
    run(x: number[]) {
        for (const v of x) {
            if (v) {
                try { v.toString(); } catch (e) { return; }
            } else if (v === 0) {
                return;
            }
        }
    }
}
"#,
    );
    // 1 + one extra case + ?? + ternary
    assert_eq!(of(&found, "g"), (4, 1));
    // 1 + for + if + catch + else-if
    assert_eq!(of(&found, "K.run"), (5, 3));
}
