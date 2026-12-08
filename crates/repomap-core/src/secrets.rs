//! Detecting and redacting secrets in text before it leaves RepoMap.
//!
//! Secret *files* are never scanned (see [`crate::scan`]). This module looks
//! for credentials inside ordinary source text, for example before code is
//! put into an AI context bundle. Detection is pattern based and errs on the
//! side of redacting: a false positive costs a few characters of context, a
//! false negative leaks a credential.

use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;

/// One redacted value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Redaction {
    /// 1-based line in the scanned text.
    pub line: usize,
    /// What was found, for example `aws-access-key`.
    pub kind: &'static str,
}

struct Rule {
    kind: &'static str,
    pattern: Regex,
    /// Capture group holding the secret value (0 = whole match).
    group: usize,
}

#[allow(clippy::expect_used)]
fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let rule = |kind, pattern: &str, group| Rule {
            kind,
            pattern: Regex::new(pattern).expect("built-in secret pattern compiles"),
            group,
        };
        vec![
            rule(
                "private-key",
                r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|\z)",
                0,
            ),
            rule("aws-access-key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b", 0),
            rule("github-token", r"\b(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{40,})\b", 0),
            rule("slack-token", r"\bxox[abposr]-[A-Za-z0-9-]{10,}\b", 0),
            rule("stripe-key", r"\b[sr]k_(?:live|test)_[A-Za-z0-9]{16,}\b", 0),
            rule("google-api-key", r"\bAIza[0-9A-Za-z_\-]{35}\b", 0),
            rule(
                "jwt",
                r"\beyJ[A-Za-z0-9_\-]{8,}\.eyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}\b",
                0,
            ),
            rule(
                "url-credentials",
                r"[a-zA-Z][a-zA-Z0-9+.\-]*://[^/\s:@]+:([^/\s@]{3,})@",
                1,
            ),
            rule(
                "assigned-secret",
                r#"(?i)\b[a-z0-9_\-]*(?:password|passwd|pwd|secret|token|api[_\-]?key|access[_\-]?key|private[_\-]?key|client[_\-]?secret)[a-z0-9_\-]*["']?\s*[:=]\s*["']([^"'\s]{8,})["']"#,
                1,
            ),
        ]
    })
}

/// Replaces every detected secret in `text` with `[REDACTED:<kind>]` and
/// reports where. Text without secrets is returned unchanged.
pub fn redact(text: &str) -> (String, Vec<Redaction>) {
    // Collect non-overlapping spans, earliest first.
    let mut spans: Vec<(usize, usize, &'static str)> = Vec::new();
    for rule in rules() {
        for caps in rule.pattern.captures_iter(text) {
            let Some(m) = caps.get(rule.group) else {
                continue;
            };
            if !spans.iter().any(|&(s, e, _)| m.start() < e && s < m.end()) {
                spans.push((m.start(), m.end(), rule.kind));
            }
        }
    }
    if spans.is_empty() {
        return (text.to_owned(), Vec::new());
    }
    spans.sort_unstable_by_key(|&(start, ..)| start);
    let mut out = String::with_capacity(text.len());
    let mut redactions = Vec::with_capacity(spans.len());
    let mut last = 0;
    for (start, end, kind) in spans {
        out.push_str(&text[last..start]);
        out.push_str("[REDACTED:");
        out.push_str(kind);
        out.push(']');
        redactions.push(Redaction {
            line: text[..start].matches('\n').count() + 1,
            kind,
        });
        last = end;
    }
    out.push_str(&text[last..]);
    (out, redactions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_known_credentials() {
        let text = "\
const AWS = \"AKIAABCDEFGHIJKLMNOP\";
password = \"hunter2hunter2\"
url = \"postgres://app:s3cretpass@db.local/app\"
token: 'ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
-----BEGIN RSA PRIVATE KEY-----
MIIabc
-----END RSA PRIVATE KEY-----
ok = 1
";
        let (clean, found) = redact(text);
        let kinds: Vec<_> = found.iter().map(|r| (r.line, r.kind)).collect();
        assert_eq!(
            kinds,
            [
                (1, "aws-access-key"),
                (2, "assigned-secret"),
                (3, "url-credentials"),
                (4, "github-token"),
                (5, "private-key"),
            ]
        );
        assert!(!clean.contains("AKIAABCDEFGHIJKLMNOP"));
        assert!(!clean.contains("hunter2hunter2"));
        assert!(!clean.contains("s3cretpass"));
        assert!(!clean.contains("MIIabc"));
        assert!(clean.contains("password = \"[REDACTED:assigned-secret]\""));
        assert!(clean.contains("postgres://app:[REDACTED:url-credentials]@db.local"));
        assert!(clean.ends_with("ok = 1\n"));
    }

    #[test]
    fn leaves_ordinary_code_alone() {
        let text = "def get_token(user):\n    password = read_input()\n    return hash(password)\n";
        let (clean, found) = redact(text);
        assert!(found.is_empty());
        assert_eq!(clean, text);
    }
}
