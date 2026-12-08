//! Per-declaration code metrics computed from the syntax tree.
//!
//! Cyclomatic complexity is `1 + decisions`, where a decision is a branch
//! point: `if`/`else if`, loops, each extra `match`/`switch` arm, `catch`
//! clauses, conditional expressions, and short-circuit `&&`/`||`/`??`
//! operators. Nesting is the deepest stack of control structures; an
//! `else if` chain counts as one level. Nested functions and classes that
//! are declarations of their own are measured separately, not as part of
//! the enclosing body. Closures and lambdas are not declarations, so they
//! count toward the function that contains them.

use repomap_core::{Language, SymbolKind};
use serde::{Deserialize, Serialize};
use tree_sitter::Node;

/// Complexity of one function or method.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Complexity {
    /// Cyclomatic complexity (1 for straight-line code).
    pub cyclomatic: u32,
    /// Deepest nesting of control structures (0 for straight-line code).
    pub nesting: u32,
}

/// Whether metrics are computed for declarations of this kind.
pub fn measured(kind: SymbolKind) -> bool {
    matches!(kind, SymbolKind::Function | SymbolKind::Method)
}

/// Node kinds of one grammar that matter for complexity.
struct Rules {
    /// Each occurrence adds one decision.
    decisions: &'static [&'static str],
    /// Arms of a multi-way branch: each arm after the first adds one.
    arms: &'static [&'static str],
    /// Containers of those arms.
    arm_parents: &'static [&'static str],
    /// Binary expression kinds whose operator may short-circuit.
    binary: &'static [&'static str],
    /// Short-circuit operators.
    logical: &'static [&'static str],
    /// Control structures that add a nesting level.
    nesting: &'static [&'static str],
    /// The `else` wrapper: an `if` directly inside it continues a chain.
    else_clause: &'static str,
    /// Declarations measured on their own, skipped inside a body.
    separate: &'static [&'static str],
}

const RUST: Rules = Rules {
    decisions: &["if_expression", "while_expression", "for_expression"],
    arms: &["match_arm"],
    arm_parents: &["match_block"],
    binary: &["binary_expression"],
    logical: &["&&", "||"],
    nesting: &[
        "if_expression",
        "match_expression",
        "while_expression",
        "for_expression",
        "loop_expression",
    ],
    else_clause: "else_clause",
    separate: &["function_item", "impl_item", "trait_item", "mod_item"],
};

const PYTHON: Rules = Rules {
    decisions: &[
        "if_statement",
        "elif_clause",
        "for_statement",
        "while_statement",
        "except_clause",
        "conditional_expression",
        "for_in_clause",
        "if_clause",
    ],
    arms: &["case_clause"],
    arm_parents: &["block"],
    binary: &["boolean_operator"],
    logical: &["and", "or"],
    nesting: &[
        "if_statement",
        "for_statement",
        "while_statement",
        "try_statement",
        "with_statement",
        "match_statement",
    ],
    else_clause: "else_clause",
    separate: &[
        "function_definition",
        "class_definition",
        "decorated_definition",
    ],
};

const ECMASCRIPT: Rules = Rules {
    decisions: &[
        "if_statement",
        "for_statement",
        "for_in_statement",
        "while_statement",
        "do_statement",
        "catch_clause",
        "ternary_expression",
    ],
    arms: &["switch_case"],
    arm_parents: &["switch_body"],
    binary: &["binary_expression"],
    logical: &["&&", "||", "??"],
    nesting: &[
        "if_statement",
        "for_statement",
        "for_in_statement",
        "while_statement",
        "do_statement",
        "switch_statement",
        "try_statement",
    ],
    else_clause: "else_clause",
    separate: &[
        "function_declaration",
        "generator_function_declaration",
        "method_definition",
        "class_declaration",
        "abstract_class_declaration",
    ],
};

const GO: Rules = Rules {
    decisions: &["if_statement", "for_statement"],
    arms: &["expression_case", "type_case", "communication_case"],
    arm_parents: &[
        "expression_switch_statement",
        "type_switch_statement",
        "select_statement",
    ],
    binary: &["binary_expression"],
    logical: &["&&", "||"],
    nesting: &[
        "if_statement",
        "for_statement",
        "expression_switch_statement",
        "type_switch_statement",
        "select_statement",
    ],
    // `else if` is an `if_statement` directly inside its `if_statement`.
    else_clause: "if_statement",
    separate: &["function_declaration", "method_declaration"],
};

const JAVA: Rules = Rules {
    decisions: &[
        "if_statement",
        "for_statement",
        "enhanced_for_statement",
        "while_statement",
        "do_statement",
        "catch_clause",
        "ternary_expression",
    ],
    arms: &["switch_block_statement_group", "switch_rule"],
    arm_parents: &["switch_block"],
    binary: &["binary_expression"],
    logical: &["&&", "||"],
    nesting: &[
        "if_statement",
        "for_statement",
        "enhanced_for_statement",
        "while_statement",
        "do_statement",
        "switch_expression",
        "try_statement",
        "try_with_resources_statement",
    ],
    else_clause: "if_statement",
    separate: &[
        "class_declaration",
        "interface_declaration",
        "enum_declaration",
        "record_declaration",
        "method_declaration",
        "constructor_declaration",
    ],
};

const CSHARP: Rules = Rules {
    decisions: &[
        "if_statement",
        "for_statement",
        "foreach_statement",
        "while_statement",
        "do_statement",
        "catch_clause",
        "conditional_expression",
    ],
    arms: &["switch_section", "switch_expression_arm"],
    arm_parents: &["switch_body", "switch_expression"],
    binary: &["binary_expression"],
    logical: &["&&", "||", "??"],
    nesting: &[
        "if_statement",
        "for_statement",
        "foreach_statement",
        "while_statement",
        "do_statement",
        "switch_statement",
        "switch_expression",
        "try_statement",
    ],
    else_clause: "if_statement",
    separate: &[
        "class_declaration",
        "struct_declaration",
        "interface_declaration",
        "record_declaration",
        "method_declaration",
        "constructor_declaration",
    ],
};

const CFAMILY: Rules = Rules {
    decisions: &[
        "if_statement",
        "for_statement",
        "for_range_loop",
        "while_statement",
        "do_statement",
        "catch_clause",
        "conditional_expression",
    ],
    arms: &["case_statement"],
    arm_parents: &["compound_statement"],
    binary: &["binary_expression"],
    logical: &["&&", "||", "and", "or"],
    nesting: &[
        "if_statement",
        "for_statement",
        "for_range_loop",
        "while_statement",
        "do_statement",
        "switch_statement",
        "try_statement",
    ],
    else_clause: "else_clause",
    separate: &[
        "function_definition",
        "class_specifier",
        "struct_specifier",
        "union_specifier",
    ],
};

fn rules(language: Language) -> Option<&'static Rules> {
    match language {
        Language::Rust => Some(&RUST),
        Language::Python => Some(&PYTHON),
        Language::JavaScript | Language::TypeScript => Some(&ECMASCRIPT),
        Language::Go => Some(&GO),
        Language::Java => Some(&JAVA),
        Language::CSharp => Some(&CSHARP),
        Language::C | Language::Cpp => Some(&CFAMILY),
        _ => None,
    }
}

/// Measures the body of a declaration. Returns `None` for languages
/// without rules.
pub fn measure(language: Language, body: Node<'_>) -> Option<Complexity> {
    let rules = rules(language)?;
    let mut decisions = 0u32;
    let mut deepest = 0u32;
    let mut cursor = body.walk();
    // (node, nesting depth of the node's parent)
    let mut stack = vec![(body, 0u32)];
    while let Some((node, depth)) = stack.pop() {
        let kind = node.kind();
        if node.id() != body.id() && rules.separate.contains(&kind) {
            continue;
        }
        if rules.decisions.contains(&kind) {
            decisions += 1;
        }
        if rules.arms.contains(&kind)
            && node
                .parent()
                .is_some_and(|p| rules.arm_parents.contains(&p.kind()))
            && node.prev_named_sibling().is_some_and(|s| s.kind() == kind)
        {
            decisions += 1;
        }
        if rules.binary.contains(&kind)
            && node
                .child_by_field_name("operator")
                .is_some_and(|op| rules.logical.contains(&op.kind()))
        {
            decisions += 1;
        }
        let chained = node.parent().is_some_and(|p| p.kind() == rules.else_clause);
        let depth = if rules.nesting.contains(&kind) && !chained {
            depth + 1
        } else {
            depth
        };
        deepest = deepest.max(depth);
        let children: Vec<_> = node.children(&mut cursor).collect();
        stack.extend(children.into_iter().rev().map(|c| (c, depth)));
    }
    Some(Complexity {
        cyclomatic: decisions + 1,
        nesting: deepest,
    })
}

#[cfg(test)]
mod tests;
