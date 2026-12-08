//! Programming languages known to RepoMap and how files map to them.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::AnalysisLevel;

/// Support priority from the requirements (P0 first usable release, P1 1.0, P2 advanced).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Priority {
    /// Required for the first usable release.
    P0,
    /// Core of the 1.0 release.
    P1,
    /// Advanced, after 1.0.
    P2,
}

/// A programming language recognized by file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Rust.
    Rust,
    /// Python.
    Python,
    /// JavaScript (including JSX).
    JavaScript,
    /// TypeScript (including TSX).
    TypeScript,
    /// Go.
    Go,
    /// Java.
    Java,
    /// C#.
    CSharp,
    /// C.
    C,
    /// C++.
    Cpp,
    /// Kotlin.
    Kotlin,
    /// Swift.
    Swift,
    /// PHP.
    Php,
    /// Ruby.
    Ruby,
    /// SQL.
    Sql,
}

impl Language {
    /// Every known language.
    pub const ALL: &'static [Self] = &[
        Self::Rust,
        Self::Python,
        Self::JavaScript,
        Self::TypeScript,
        Self::Go,
        Self::Java,
        Self::CSharp,
        Self::C,
        Self::Cpp,
        Self::Kotlin,
        Self::Swift,
        Self::Php,
        Self::Ruby,
        Self::Sql,
    ];

    /// Detects the language of a path from its extension.
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        Self::from_extension(ext)
    }

    /// Detects the language from a file extension without the leading dot.
    pub fn from_extension(ext: &str) -> Option<Self> {
        let lang = match ext.to_ascii_lowercase().as_str() {
            "rs" => Self::Rust,
            "py" | "pyi" => Self::Python,
            "js" | "mjs" | "cjs" | "jsx" => Self::JavaScript,
            "ts" | "mts" | "cts" | "tsx" => Self::TypeScript,
            "go" => Self::Go,
            "java" => Self::Java,
            "cs" => Self::CSharp,
            "c" | "h" => Self::C,
            "cc" | "cpp" | "cxx" | "c++" | "hh" | "hpp" | "hxx" | "h++" => Self::Cpp,
            "kt" | "kts" => Self::Kotlin,
            "swift" => Self::Swift,
            "php" => Self::Php,
            "rb" => Self::Ruby,
            "sql" => Self::Sql,
            _ => return None,
        };
        Some(lang)
    }

    /// Stable lowercase identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::JavaScript => "javascript",
            Self::TypeScript => "typescript",
            Self::Go => "go",
            Self::Java => "java",
            Self::CSharp => "csharp",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Kotlin => "kotlin",
            Self::Swift => "swift",
            Self::Php => "php",
            Self::Ruby => "ruby",
            Self::Sql => "sql",
        }
    }

    /// Parses the stable identifier.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|l| l.as_str() == text)
    }

    /// Human-readable name.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::Python => "Python",
            Self::JavaScript => "JavaScript",
            Self::TypeScript => "TypeScript",
            Self::Go => "Go",
            Self::Java => "Java",
            Self::CSharp => "C#",
            Self::C => "C",
            Self::Cpp => "C++",
            Self::Kotlin => "Kotlin",
            Self::Swift => "Swift",
            Self::Php => "PHP",
            Self::Ruby => "Ruby",
            Self::Sql => "SQL",
        }
    }

    /// Support priority from the requirements.
    pub const fn priority(self) -> Priority {
        match self {
            Self::Rust | Self::Python | Self::JavaScript | Self::TypeScript => Priority::P0,
            Self::Go | Self::Java | Self::CSharp | Self::C | Self::Cpp => Priority::P1,
            Self::Kotlin | Self::Swift | Self::Php | Self::Ruby | Self::Sql => Priority::P2,
        }
    }

    /// The analysis level RepoMap targets for this language.
    pub const fn target_level(self) -> AnalysisLevel {
        match self.priority() {
            Priority::P0 => AnalysisLevel::Module,
            Priority::P1 | Priority::P2 => AnalysisLevel::Syntax,
        }
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_languages_by_extension() {
        assert_eq!(
            Language::from_path(Path::new("src/main.rs")),
            Some(Language::Rust)
        );
        assert_eq!(
            Language::from_path(Path::new("app.TSX")),
            Some(Language::TypeScript)
        );
        assert_eq!(
            Language::from_path(Path::new("lib/x.pyi")),
            Some(Language::Python)
        );
        assert_eq!(
            Language::from_path(Path::new("include/a.hpp")),
            Some(Language::Cpp)
        );
        assert_eq!(Language::from_path(Path::new("README.md")), None);
        assert_eq!(Language::from_path(Path::new("Makefile")), None);
    }

    #[test]
    fn identifiers_round_trip() {
        for lang in Language::ALL {
            assert_eq!(Language::parse(lang.as_str()), Some(*lang));
        }
    }

    #[test]
    fn p0_languages_target_module_resolution() {
        assert_eq!(Language::Rust.target_level(), AnalysisLevel::Module);
        assert_eq!(Language::Go.priority(), Priority::P1);
    }
}
