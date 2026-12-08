//! Analysis depth levels reported for every language and result.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// How deeply a piece of code has been analyzed.
///
/// Results are never presented with more confidence than the level of the
/// analyzer that produced them. Tree-sitter alone provides [`AnalysisLevel::Syntax`];
/// higher levels require language-specific resolvers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum AnalysisLevel {
    /// L1: the file is identified (language, size, hash, line count).
    File = 1,
    /// L2: syntax tree, declarations, ranges, and imports/exports.
    Syntax = 2,
    /// L3: imports and statically resolvable calls are resolved to targets.
    Module = 3,
    /// L4: type-aware reference resolution.
    Types = 4,
    /// L5: compiler-grade semantic analysis.
    Semantic = 5,
}

impl AnalysisLevel {
    /// All levels in ascending order.
    pub const ALL: [Self; 5] = [
        Self::File,
        Self::Syntax,
        Self::Module,
        Self::Types,
        Self::Semantic,
    ];

    /// Returns the numeric level (1 to 5).
    pub const fn number(self) -> u8 {
        self as u8
    }

    /// Returns the level for a number from 1 to 5.
    pub const fn from_number(n: u8) -> Option<Self> {
        match n {
            1 => Some(Self::File),
            2 => Some(Self::Syntax),
            3 => Some(Self::Module),
            4 => Some(Self::Types),
            5 => Some(Self::Semantic),
            _ => None,
        }
    }

    /// Returns a short human-readable description.
    pub const fn description(self) -> &'static str {
        match self {
            Self::File => "file identification",
            Self::Syntax => "syntax and symbols",
            Self::Module => "module resolution",
            Self::Types => "types and references",
            Self::Semantic => "precise semantics",
        }
    }
}

impl fmt::Display for AnalysisLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "L{}", self.number())
    }
}

impl Serialize for AnalysisLevel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for AnalysisLevel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.strip_prefix('L')
            .and_then(|n| n.parse::<u8>().ok())
            .and_then(Self::from_number)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid analysis level `{text}`")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_round_trip() {
        for level in AnalysisLevel::ALL {
            assert_eq!(AnalysisLevel::from_number(level.number()), Some(level));
        }
        assert_eq!(AnalysisLevel::from_number(0), None);
        assert_eq!(AnalysisLevel::from_number(6), None);
    }

    #[test]
    fn levels_are_ordered_by_depth() {
        assert!(AnalysisLevel::File < AnalysisLevel::Syntax);
        assert!(AnalysisLevel::Types < AnalysisLevel::Semantic);
        assert_eq!(AnalysisLevel::Module.to_string(), "L3");
    }
}
