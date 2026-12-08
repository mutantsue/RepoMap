//! Language registry: which extractor handles which language.

mod common;
pub mod ecmascript;
pub mod python;
pub mod rust;

use repomap_core::{AnalysisLevel, Language};

use crate::parse::Extractor;

static RUST: rust::RustExtractor = rust::RustExtractor;
static PYTHON: python::PythonExtractor = python::PythonExtractor;
static JAVASCRIPT: ecmascript::EcmaExtractor = ecmascript::EcmaExtractor::JAVASCRIPT;
static TYPESCRIPT: ecmascript::EcmaExtractor = ecmascript::EcmaExtractor::TYPESCRIPT;

/// Returns the extractor for a language, if this build has one.
pub fn extractor(language: Language) -> Option<&'static dyn Extractor> {
    match language {
        Language::Rust => Some(&RUST),
        Language::Python => Some(&PYTHON),
        Language::JavaScript => Some(&JAVASCRIPT),
        Language::TypeScript => Some(&TYPESCRIPT),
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

#[cfg(test)]
pub(crate) mod tests {
    use crate::model::ParsedFile;

    /// Stable, human-readable rendering of an extraction for snapshots.
    pub(crate) fn summary(file: &ParsedFile) -> String {
        let mut out = String::new();
        for d in &file.declarations {
            out.push_str(&format!(
                "decl {} {} {}{}\n",
                d.kind,
                d.qualified_name,
                d.span,
                if d.exported { " pub" } else { "" }
            ));
        }
        for i in &file.imports {
            let names: Vec<String> = i.names.iter().map(|n| n.local().to_owned()).collect();
            out.push_str(&format!(
                "import {:?} {} [{}]{}\n",
                i.kind,
                i.module,
                names.join(", "),
                if i.reexport { " reexport" } else { "" }
            ));
        }
        for r in &file.references {
            let from = r.enclosing.map_or("<file>".to_owned(), |e| {
                file.declarations[e as usize].qualified_name.clone()
            });
            out.push_str(&format!(
                "ref {:?} {} from {} {}{}\n",
                r.kind,
                r.path.join("::"),
                from,
                r.span,
                r.receiver
                    .as_ref()
                    .map(|x| format!(" recv={x}"))
                    .unwrap_or_default()
            ));
        }
        out
    }
}
