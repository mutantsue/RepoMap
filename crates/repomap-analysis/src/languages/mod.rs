//! Language registry: which extractor handles which language.

mod common;
pub mod rust;

use repomap_core::{AnalysisLevel, Language};

use crate::parse::Extractor;

static RUST: rust::RustExtractor = rust::RustExtractor;

/// Returns the extractor for a language, if this build has one.
pub fn extractor(language: Language) -> Option<&'static dyn Extractor> {
    match language {
        Language::Rust => Some(&RUST),
        _ => None,
    }
}

/// Highest analysis level this build reaches for a language.
pub fn available_level(language: Language) -> AnalysisLevel {
    if extractor(language).is_some() {
        AnalysisLevel::Syntax
    } else {
        AnalysisLevel::File
    }
}
