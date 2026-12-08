//! Domain vocabulary shared by every layer: entities, relationships,
//! resolution evidence, snapshots, and lineage.
//!
//! Each enum has a stable lowercase (or uppercase, for relations) string form
//! used in the database and in JSON output. Changing a string form is a
//! breaking change to the data model and the CLI schema.

use std::fmt;

use serde::{Deserialize, Serialize};

macro_rules! string_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident { $( $(#[$vmeta:meta])* $variant:ident => $text:literal ),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub enum $name {
            $( $(#[$vmeta])* #[serde(rename = $text)] $variant ),+
        }

        impl $name {
            /// Every variant, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// Returns the stable string form.
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }

            /// Parses the stable string form.
            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)+ _ => None }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

string_enum! {
    /// The broad category of a logical entity.
    pub enum EntityKind {
        /// A source file.
        File => "file",
        /// A language module or namespace (Rust `mod`, Python module, TS module).
        Module => "module",
        /// A package, crate, or workspace member.
        Package => "package",
        /// A declared symbol inside a file.
        Symbol => "symbol",
    }
}

string_enum! {
    /// The kind of a declared symbol.
    pub enum SymbolKind {
        /// Free function.
        Function => "function",
        /// Function attached to a type.
        Method => "method",
        /// Class (Python, JS/TS, Java, C#, C++).
        Class => "class",
        /// Struct or record.
        Struct => "struct",
        /// Enumeration.
        Enum => "enum",
        /// Enum variant.
        Variant => "variant",
        /// Trait.
        Trait => "trait",
        /// Interface.
        Interface => "interface",
        /// Implementation block (Rust `impl`).
        Impl => "impl",
        /// Type alias.
        TypeAlias => "type_alias",
        /// Constant or static.
        Constant => "constant",
        /// Module-level variable.
        Variable => "variable",
        /// Field or property.
        Field => "field",
        /// Inline module or namespace declared inside a file.
        Module => "module",
        /// Macro definition.
        Macro => "macro",
    }
}

string_enum! {
    /// The kind of a relationship between entities.
    pub enum EdgeKind {
        /// A call site invokes the target.
        Calls => "CALLS",
        /// A non-call reference (type use, value use).
        References => "REFERENCES",
        /// An import or `use` of the target.
        Imports => "IMPORTS",
        /// The source exports or re-exports the target.
        Exports => "EXPORTS",
        /// Class inheritance.
        Inherits => "INHERITS",
        /// Interface or trait implementation.
        Implements => "IMPLEMENTS",
        /// Structural containment (file contains symbol, class contains method).
        Contains => "CONTAINS",
        /// Package or module level dependency.
        DependsOn => "DEPENDS_ON",
    }
}

string_enum! {
    /// How a reference was resolved to its target.
    pub enum Resolution {
        /// Resolved to exactly one target.
        Resolved => "resolved",
        /// Several plausible targets exist; the edge points at the best one and
        /// records the candidate count.
        Candidates => "candidates",
        /// No target could be found inside the project.
        Unresolved => "unresolved",
        /// The target is outside the project (standard library, dependency).
        External => "external",
    }
}

string_enum! {
    /// Confidence grade attached to a resolved relationship or a lineage link.
    pub enum Confidence {
        /// Proven by the language rules the analyzer implements.
        Exact => "exact",
        /// Very likely; a rare dynamic construct could break it.
        High => "high",
        /// Plausible; based on naming heuristics.
        Medium => "medium",
        /// Weak; shown only as a candidate.
        Low => "low",
    }
}

impl Confidence {
    /// Returns the weaker of two grades, used for the confidence of a path.
    pub fn min(self, other: Self) -> Self {
        // Variants are declared from strongest to weakest.
        if self >= other { self } else { other }
    }
}

string_enum! {
    /// What a snapshot captures.
    pub enum SnapshotKind {
        /// The tree of a Git commit.
        GitCommit => "git_commit",
        /// The working state of a Git project (staged, unstaged, untracked).
        Worktree => "worktree",
        /// The file set of a project without Git.
        Local => "local",
    }
}

string_enum! {
    /// Lifecycle state of a snapshot. Only `Complete` snapshots are visible.
    pub enum SnapshotStatus {
        /// Rows are being written.
        Staging => "staging",
        /// Published and immutable.
        Complete => "complete",
        /// The run failed; rows are discarded.
        Failed => "failed",
        /// The run was cancelled; rows are discarded.
        Cancelled => "cancelled",
    }
}

string_enum! {
    /// How a version in an earlier snapshot maps to a later one.
    pub enum LineageRelation {
        /// Unchanged.
        Same => "SAME",
        /// Same entity with changed content.
        Modified => "MODIFIED",
        /// Same entity under a new name.
        Renamed => "RENAMED",
        /// Same entity at a new location.
        Moved => "MOVED",
        /// Split into several entities (candidate).
        Split => "SPLIT",
        /// Merged from several entities (candidate).
        Merged => "MERGED",
        /// Newly created.
        Added => "ADDED",
        /// Removed.
        Deleted => "DELETED",
        /// Several candidates; not linked as the same entity.
        Ambiguous => "AMBIGUOUS",
    }
}

/// A source range. Bytes are offsets into the file; lines are 1-based and
/// inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Span {
    /// Byte offset of the first byte.
    pub start_byte: u32,
    /// Byte offset one past the last byte.
    pub end_byte: u32,
    /// First line (1-based).
    pub start_line: u32,
    /// Last line (1-based, inclusive).
    pub end_line: u32,
}

impl Span {
    /// Creates a span.
    pub const fn new(start_byte: u32, end_byte: u32, start_line: u32, end_line: u32) -> Self {
        Self {
            start_byte,
            end_byte,
            start_line,
            end_line,
        }
    }

    /// Returns true when `line` lies inside this span.
    pub const fn contains_line(&self, line: u32) -> bool {
        self.start_line <= line && line <= self.end_line
    }

    /// Returns true when the line ranges of the two spans intersect.
    pub const fn overlaps_lines(&self, start: u32, end: u32) -> bool {
        self.start_line <= end && start <= self.end_line
    }

    /// Number of lines covered.
    pub const fn line_count(&self) -> u32 {
        self.end_line.saturating_sub(self.start_line) + 1
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.start_line == self.end_line {
            write!(f, "L{}", self.start_line)
        } else {
            write!(f, "L{}-L{}", self.start_line, self.end_line)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_forms_round_trip() {
        for kind in EdgeKind::ALL {
            assert_eq!(EdgeKind::parse(kind.as_str()), Some(*kind));
        }
        for rel in LineageRelation::ALL {
            assert_eq!(LineageRelation::parse(rel.as_str()), Some(*rel));
        }
        assert_eq!(SymbolKind::parse("type_alias"), Some(SymbolKind::TypeAlias));
        assert_eq!(Resolution::parse("nope"), None);
    }

    #[test]
    fn confidence_min_is_weakest() {
        assert_eq!(Confidence::Exact.min(Confidence::Low), Confidence::Low);
        assert_eq!(Confidence::Medium.min(Confidence::High), Confidence::Medium);
    }

    #[test]
    fn span_line_helpers() {
        let span = Span::new(0, 10, 3, 5);
        assert!(span.contains_line(3));
        assert!(span.contains_line(5));
        assert!(!span.contains_line(6));
        assert!(span.overlaps_lines(5, 9));
        assert!(!span.overlaps_lines(6, 9));
        assert_eq!(span.line_count(), 3);
        assert_eq!(span.to_string(), "L3-L5");
    }
}
