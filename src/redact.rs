use regex_automata::meta::Regex;
use std::sync::OnceLock;

use crate::domain::LogEntry;

struct RedactRule {
    regex: Regex,
    replacement: &'static str,
}

fn rules() -> &'static [RedactRule] {
    static RULES: OnceLock<Vec<RedactRule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let specs = [
            (r"(?i)(authorization:\s*bearer\s+)[^\s,;]+", "${1}[REDACTED]"),
            (r"(?i)(bearer\s+)[A-Za-z0-9._\-+/=]{8,}", "${1}[REDACTED]"),
            (r"(?i)(flyv1\s+)[A-Za-z0-9._\-+/=]{8,}", "${1}[REDACTED]"),
            (
                r"(?i)((?:api_?key|token|secret|password|passwd|access_token|refresh_token|private_key)[=:]\s*)[^\s&,;]+",
                "${1}[REDACTED]",
            ),
            (
                r"\b(?:rnd|vcp|vercel|fo1|rw|ghp|gho|ghu|ghs|sk_live|sk_test|xoxb|xoxp)_[A-Za-z0-9_\-]{8,}\b",
                "[REDACTED]",
            ),
            (r"\bAKIA[0-9A-Z]{16}\b", "[REDACTED]"),
        ];

        specs
            .into_iter()
            .filter_map(|(pat, replacement)| {
                Regex::new(pat)
                    .ok()
                    .map(|regex| RedactRule { regex, replacement })
            })
            .collect()
    })
}

/// Redact secrets and bearer credentials from log text before buffering or exporting.
pub fn redact_text(input: &str) -> String {
    let mut current = input.to_string();
    for rule in rules() {
        let mut out = String::with_capacity(current.len());
        let mut last = 0;
        let mut matched = false;
        let mut caps = rule.regex.create_captures();
        for m in rule.regex.find_iter(current.as_bytes()) {
            matched = true;
            out.push_str(&current[last..m.start()]);
            if rule.replacement.contains("${1}") {
                rule.regex.captures(
                    regex_automata::Input::new(&current).range(m.start()..m.end()),
                    &mut caps,
                );
                if let Some(g1) = caps.get_group(1) {
                    out.push_str(&current[g1.start..g1.end]);
                    out.push_str("[REDACTED]");
                } else {
                    out.push_str("[REDACTED]");
                }
            } else {
                out.push_str(rule.replacement);
            }
            last = m.end();
        }
        if matched {
            out.push_str(&current[last..]);
            current = out;
        }
    }
    current
}

/// Redact a `LogEntry` in-place.
pub fn redact_entry(mut entry: LogEntry) -> LogEntry {
    entry.message = redact_text(&entry.message);
    entry
}

#[cfg(test)]
mod tests {
    use super::redact_text;

    #[test]
    fn redacts_bearer_and_kv_secrets() {
        let line = "Authorization: Bearer supersecret12345 token=abc_123456 rnd_1234567890ab ok";
        let redacted = redact_text(line);
        assert!(!redacted.contains("supersecret12345"));
        assert!(!redacted.contains("abc_123456"));
        assert!(!redacted.contains("rnd_1234567890ab"));
        assert!(redacted.contains("[REDACTED]"));
        assert!(redacted.ends_with(" ok"));
    }
}
