//! Python extractor.
//!
//! Declarations: functions, classes, methods, module-level assignments.
//! Imports: `import a.b [as c]`, `from .m import x [as y]`, `from m import *`.
//! References: calls (names and attribute calls), base classes, and names in
//! type annotations. Dynamic attributes and `getattr` are not followed.

use std::path::Path;

use repomap_core::{Language, SymbolKind};
use tree_sitter::Node;

use super::common::{Builder, named_children};
use crate::model::{Extraction, Import, ImportKind, ImportedName, ReferenceKind};
use crate::parse::{Ctx, Extractor, span};

/// Extractor for Python sources.
pub struct PythonExtractor;

impl Extractor for PythonExtractor {
    fn language(&self) -> Language {
        Language::Python
    }

    fn version(&self) -> u32 {
        3
    }

    fn grammar(&self, _path: &Path) -> tree_sitter::Language {
        tree_sitter_python::LANGUAGE.into()
    }

    fn extract(&self, ctx: &Ctx<'_>, root: Node<'_>) -> Extraction {
        let mut b = Builder::new(ctx, ".");
        visit_block(&mut b, root, Scope::Module);
        b.finish()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Module,
    Class,
    Function,
}

fn is_public(name: &str) -> bool {
    !name.starts_with('_') || (name.starts_with("__") && name.ends_with("__"))
}

fn visit_block(b: &mut Builder<'_, '_>, node: Node<'_>, scope: Scope) {
    for child in named_children(node) {
        visit_statement(b, child, scope);
    }
}

fn visit_statement(b: &mut Builder<'_, '_>, node: Node<'_>, scope: Scope) {
    let ctx = b.ctx;
    match node.kind() {
        "decorated_definition" => {
            for child in named_children(node) {
                if child.kind() == "decorator" {
                    visit_expressions(b, child);
                }
            }
            if let Some(def) = node.child_by_field_name("definition") {
                visit_statement(b, def, scope);
            }
        }
        "function_definition" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let kind = if scope == Scope::Class {
                SymbolKind::Method
            } else {
                SymbolKind::Function
            };
            let body = node.child_by_field_name("body");
            let exported = scope != Scope::Function && is_public(name);
            let decl = b.declare(node, name, kind, exported, body);
            b.within(decl, |b| {
                if let Some(params) = node.child_by_field_name("parameters") {
                    visit_annotations(b, params);
                }
                if let Some(ret) = node.child_by_field_name("return_type") {
                    visit_type(b, ret);
                }
                if let Some(body) = body {
                    visit_block(b, body, Scope::Function);
                }
            });
        }
        "class_definition" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let body = node.child_by_field_name("body");
            let exported = scope != Scope::Function && is_public(name);
            let decl = b.declare(node, name, SymbolKind::Class, exported, body);
            b.within(decl, |b| {
                if let Some(bases) = node.child_by_field_name("superclasses") {
                    for base in named_children(bases) {
                        if let Some(path) = dotted(ctx, base) {
                            b.reference(ReferenceKind::Inherit, path, None, base);
                        }
                    }
                }
                if let Some(body) = body {
                    visit_block(b, body, Scope::Class);
                }
            });
        }
        "import_statement" => {
            for name in named_children(node) {
                let (module, alias) = match name.kind() {
                    "aliased_import" => (
                        ctx.field_text(name, "name").unwrap_or_default().to_owned(),
                        ctx.field_text(name, "alias").map(str::to_owned),
                    ),
                    _ => (ctx.text(name).to_owned(), None),
                };
                if module.is_empty() {
                    continue;
                }
                // `import a.b` binds `a`; `import a.b as c` binds `c`.
                let local = alias
                    .clone()
                    .unwrap_or_else(|| module.split('.').next().unwrap_or_default().to_owned());
                b.import(Import {
                    module,
                    kind: ImportKind::Module,
                    names: vec![ImportedName {
                        name: local,
                        alias: None,
                    }],
                    reexport: false,
                    span: span(node),
                });
            }
        }
        "import_from_statement" => {
            let module = node
                .child_by_field_name("module_name")
                .map(|m| ctx.text(m).to_owned())
                .unwrap_or_default();
            let mut names = Vec::new();
            let mut glob = false;
            let module_node = node.child_by_field_name("module_name");
            for child in named_children(node) {
                if Some(child) == module_node {
                    continue;
                }
                match child.kind() {
                    "wildcard_import" => glob = true,
                    "aliased_import" => names.push(ImportedName {
                        name: ctx.field_text(child, "name").unwrap_or_default().to_owned(),
                        alias: ctx.field_text(child, "alias").map(str::to_owned),
                    }),
                    "dotted_name" | "identifier" => {
                        names.push(ImportedName {
                            name: ctx.text(child).to_owned(),
                            alias: None,
                        });
                    }
                    _ => {}
                }
            }
            b.import(Import {
                module,
                kind: if glob {
                    ImportKind::Glob
                } else {
                    ImportKind::Named
                },
                names,
                reexport: false,
                span: span(node),
            });
        }
        "expression_statement" if scope != Scope::Function => {
            for child in named_children(node) {
                if child.kind() == "assignment" {
                    declare_assignment(b, child, scope);
                } else {
                    visit_expressions(b, child);
                }
            }
        }
        "comment" => {}
        _ => {
            // Compound statements (if/for/while/try/with) contain blocks;
            // nested definitions inside them are still declarations.
            if matches!(
                node.kind(),
                "if_statement"
                    | "for_statement"
                    | "while_statement"
                    | "try_statement"
                    | "with_statement"
                    | "block"
                    | "else_clause"
                    | "elif_clause"
                    | "except_clause"
                    | "finally_clause"
            ) && scope != Scope::Function
            {
                for child in named_children(node) {
                    if child.kind() == "block" || child.kind().ends_with("_clause") {
                        visit_block(b, child, scope);
                    } else {
                        visit_expressions(b, child);
                    }
                }
            } else {
                visit_expressions(b, node);
            }
        }
    }
}

fn declare_assignment(b: &mut Builder<'_, '_>, node: Node<'_>, scope: Scope) {
    let ctx = b.ctx;
    let left = node.child_by_field_name("left");
    if let Some(left) = left.filter(|l| l.kind() == "identifier") {
        let name = ctx.text(left);
        let kind = if name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
        {
            SymbolKind::Constant
        } else if scope == Scope::Class {
            SymbolKind::Field
        } else {
            SymbolKind::Variable
        };
        let right = node.child_by_field_name("right");
        let decl = b.declare(node, name, kind, is_public(name), right);
        b.within(decl, |b| {
            if let Some(t) = node.child_by_field_name("type") {
                visit_type(b, t);
            }
            if let Some(r) = right {
                visit_expressions(b, r);
            }
        });
    } else if let Some(right) = node.child_by_field_name("right") {
        visit_expressions(b, right);
    }
}

fn visit_annotations(b: &mut Builder<'_, '_>, params: Node<'_>) {
    for param in named_children(params) {
        if let Some(t) = param.child_by_field_name("type") {
            visit_type(b, t);
        }
        if let Some(v) = param.child_by_field_name("value") {
            visit_expressions(b, v);
        }
    }
}

fn visit_type(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "identifier" => {
                let name = ctx.text(n);
                if !is_builtin(name) {
                    b.reference(ReferenceKind::TypeUse, vec![name.to_owned()], None, n);
                }
            }
            "attribute" => {
                if let Some(path) = dotted(ctx, n) {
                    b.reference(ReferenceKind::TypeUse, path, None, n);
                }
            }
            "string" => {}
            _ => stack.extend(n.named_children(&mut cursor)),
        }
    }
}

/// Records calls inside expressions; nested function and class definitions
/// become declarations.
fn visit_expressions(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "call" => {
                if let Some(function) = n.child_by_field_name("function") {
                    match function.kind() {
                        "identifier" => b.reference(
                            ReferenceKind::Call,
                            vec![ctx.text(function).to_owned()],
                            None,
                            n,
                        ),
                        "attribute" => {
                            let attr = ctx.field_text(function, "attribute").unwrap_or_default();
                            let object = function.child_by_field_name("object");
                            let receiver = object.map(|o| ctx.text(o).to_owned());
                            // `module.func()` keeps the dotted path so the
                            // resolver can follow module imports.
                            let path = match object.and_then(|o| dotted(ctx, o)) {
                                Some(mut p) if p[0] != "self" && p[0] != "cls" => {
                                    p.push(attr.to_owned());
                                    p
                                }
                                _ => vec![attr.to_owned()],
                            };
                            b.reference(ReferenceKind::Call, path, receiver, n);
                            if let Some(o) = object {
                                stack.push(o);
                            }
                        }
                        _ => stack.push(function),
                    }
                }
                if let Some(args) = n.child_by_field_name("arguments") {
                    stack.push(args);
                }
            }
            "function_definition" | "class_definition" | "decorated_definition" => {
                visit_statement(b, n, Scope::Function);
            }
            // f-string interpolations are code; the literal parts are not.
            "string" => {
                let parts: Vec<_> = n
                    .named_children(&mut cursor)
                    .filter(|c| c.kind() == "interpolation")
                    .collect();
                stack.extend(parts.into_iter().rev());
            }
            "lambda" | "comment" => {}
            _ => {
                let children: Vec<_> = n.named_children(&mut cursor).collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
}

/// `a.b.c` attribute chains of plain identifiers as path segments.
fn dotted(ctx: &Ctx<'_>, node: Node<'_>) -> Option<Vec<String>> {
    match node.kind() {
        "identifier" => Some(vec![ctx.text(node).to_owned()]),
        "attribute" => {
            let mut path = dotted(ctx, node.child_by_field_name("object")?)?;
            path.push(ctx.field_text(node, "attribute")?.to_owned());
            Some(path)
        }
        _ => None,
    }
}

fn is_builtin(name: &str) -> bool {
    matches!(
        name,
        "int"
            | "str"
            | "float"
            | "bool"
            | "bytes"
            | "None"
            | "list"
            | "dict"
            | "set"
            | "tuple"
            | "object"
            | "type"
            | "Any"
            | "Optional"
            | "List"
            | "Dict"
            | "Set"
            | "Tuple"
            | "Union"
            | "Callable"
            | "Iterable"
            | "Iterator"
            | "self"
            | "cls"
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use repomap_core::{Language, SourceText};

    use crate::languages::tests::summary;
    use crate::parse::parse_file;

    const SAMPLE: &str = r#"
import os
import app.models as models
from . import helpers
from ..core.service import UserService, Cache as C
from .utils import *

MAX_RETRIES = 3
_private = 1

class AuthService(BaseService, mixins.Logging):
    timeout = 5

    def __init__(self, store: Store):
        self.store = store

    @cached
    def login(self, name: str) -> User:
        user = UserService().find(name)
        helpers.audit(name)
        return self._check(user)

    def _check(self, user):
        def inner():
            return validate(user)
        return inner()

def main():
    service = AuthService(models.Store())
    service.login("x")
"#;

    #[test]
    fn extracts_python() {
        let file = parse_file(
            Path::new("app/auth.py"),
            Language::Python,
            &SourceText::from_bytes(SAMPLE.as_bytes()),
        )
        .unwrap();
        assert!(file.errors.is_empty());
        insta::assert_snapshot!(summary(&file));
    }

    #[test]
    fn calls_inside_f_string_interpolations_are_references() {
        let file = parse_file(
            Path::new("app/greet.py"),
            Language::Python,
            &SourceText::from_bytes(
                b"def greet(n):\n    return f\"Hi {format_name(n)}, not call_me()\"\n",
            ),
        )
        .unwrap();
        let names: Vec<_> = file.references.iter().map(|r| r.name()).collect();
        assert_eq!(names, vec!["format_name"]);
    }
}
