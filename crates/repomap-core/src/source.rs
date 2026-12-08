//! Reading source files as text without losing information about them.
//!
//! Files are opened read-only. A UTF-8 byte order mark is removed and
//! recorded; invalid UTF-8 is replaced lossily and flagged so that analysis
//! can lower its confidence instead of failing.

use std::path::Path;

use crate::error::{Error, Result};
use crate::hash::ContentHash;

/// Line ending style detected in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    /// No line break found.
    None,
    /// `\n` only.
    Lf,
    /// `\r\n` only.
    Crlf,
    /// Both styles appear.
    Mixed,
}

/// Decoded source text with facts about its encoding.
#[derive(Debug, Clone)]
pub struct SourceText {
    /// Text with any BOM removed.
    pub text: String,
    /// Hash of the raw bytes on disk.
    pub hash: ContentHash,
    /// A UTF-8 BOM was present.
    pub had_bom: bool,
    /// Invalid UTF-8 sequences were replaced with U+FFFD.
    pub lossy: bool,
    /// Detected line ending style.
    pub line_ending: LineEnding,
}

impl SourceText {
    /// Decodes raw bytes.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let hash = ContentHash::of(bytes);
        let (body, had_bom) = match bytes.strip_prefix(b"\xEF\xBB\xBF") {
            Some(rest) => (rest, true),
            None => (bytes, false),
        };
        let (text, lossy) = match std::str::from_utf8(body) {
            Ok(text) => (text.to_owned(), false),
            Err(_) => (String::from_utf8_lossy(body).into_owned(), true),
        };
        let line_ending = detect_line_ending(body);
        Self {
            text,
            hash,
            had_bom,
            lossy,
            line_ending,
        }
    }

    /// Reads and decodes a file.
    pub fn read(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(Self::from_bytes(&bytes))
    }

    /// Number of lines (a trailing newline does not start a new line).
    pub fn line_count(&self) -> usize {
        count_lines(&self.text)
    }
}

/// Counts lines the way editors display them.
pub fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let newlines = text.bytes().filter(|b| *b == b'\n').count();
    if text.ends_with('\n') {
        newlines
    } else {
        newlines + 1
    }
}

fn detect_line_ending(bytes: &[u8]) -> LineEnding {
    let mut lf = false;
    let mut crlf = false;
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'\n' {
            if i > 0 && bytes[i - 1] == b'\r' {
                crlf = true;
            } else {
                lf = true;
            }
            if lf && crlf {
                return LineEnding::Mixed;
            }
        }
    }
    match (lf, crlf) {
        (true, false) => LineEnding::Lf,
        (false, true) => LineEnding::Crlf,
        (true, true) => LineEnding::Mixed,
        (false, false) => LineEnding::None,
    }
}

/// Returns true when the sample looks like binary content (contains NUL).
pub fn looks_binary(sample: &[u8]) -> bool {
    sample.contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_bom_and_keeps_hash_of_raw_bytes() {
        let raw = b"\xEF\xBB\xBFfn main() {}\n";
        let src = SourceText::from_bytes(raw);
        assert!(src.had_bom);
        assert_eq!(src.text, "fn main() {}\n");
        assert_eq!(src.hash, ContentHash::of(raw));
        assert_eq!(src.line_ending, LineEnding::Lf);
    }

    #[test]
    fn detects_line_endings() {
        assert_eq!(
            SourceText::from_bytes(b"a\r\nb\r\n").line_ending,
            LineEnding::Crlf
        );
        assert_eq!(
            SourceText::from_bytes(b"a\r\nb\n").line_ending,
            LineEnding::Mixed
        );
        assert_eq!(SourceText::from_bytes(b"abc").line_ending, LineEnding::None);
    }

    #[test]
    fn invalid_utf8_is_lossy_not_fatal() {
        let src = SourceText::from_bytes(b"ok \xFF\xFE end");
        assert!(src.lossy);
        assert!(src.text.contains('\u{FFFD}'));
    }

    #[test]
    fn counts_lines_like_editors() {
        assert_eq!(count_lines(""), 0);
        assert_eq!(count_lines("a"), 1);
        assert_eq!(count_lines("a\n"), 1);
        assert_eq!(count_lines("a\nb"), 2);
        assert_eq!(count_lines("a\r\nb\r\n"), 2);
    }
}
