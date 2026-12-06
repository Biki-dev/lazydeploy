use regex_automata::{meta::Regex, util::syntax};
use std::collections::VecDeque;

use crate::domain::LogEntry;

pub const MAX_FILTER_LEN: usize = 200;

/// Lightweight cursor-aware text input for the filter bar.
#[derive(Debug, Clone, Default)]
pub struct FilterInput {
    text: String,
    cursor_chars: usize,
}

impl FilterInput {
    pub fn value(&self) -> &str {
        &self.text
    }

    pub fn cursor_chars(&self) -> usize {
        self.cursor_chars
    }

    pub fn set_value(&mut self, value: impl Into<String>) {
        let mut s = value.into();
        if s.chars().count() > MAX_FILTER_LEN {
            s = s.chars().take(MAX_FILTER_LEN).collect();
        }
        self.cursor_chars = s.chars().count();
        self.text = s;
    }

    pub fn insert_char(&mut self, c: char) -> bool {
        if c.is_control() || self.text.chars().count() >= MAX_FILTER_LEN {
            return false;
        }
        let byte_idx = self.byte_index_of(self.cursor_chars);
        self.text.insert(byte_idx, c);
        self.cursor_chars += 1;
        true
    }

    pub fn backspace(&mut self) -> bool {
        if self.cursor_chars == 0 {
            return false;
        }
        let end = self.byte_index_of(self.cursor_chars);
        let start = self.byte_index_of(self.cursor_chars - 1);
        self.text.replace_range(start..end, "");
        self.cursor_chars -= 1;
        true
    }

    pub fn delete(&mut self) -> bool {
        let len = self.text.chars().count();
        if self.cursor_chars >= len {
            return false;
        }
        let start = self.byte_index_of(self.cursor_chars);
        let end = self.byte_index_of(self.cursor_chars + 1);
        self.text.replace_range(start..end, "");
        true
    }

    pub fn clear(&mut self) -> bool {
        if self.text.is_empty() {
            return false;
        }
        self.text.clear();
        self.cursor_chars = 0;
        true
    }

    pub fn move_left(&mut self) {
        self.cursor_chars = self.cursor_chars.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        let len = self.text.chars().count();
        if self.cursor_chars < len {
            self.cursor_chars += 1;
        }
    }

    pub fn move_home(&mut self) {
        self.cursor_chars = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor_chars = self.text.chars().count();
    }

    fn byte_index_of(&self, char_pos: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_pos)
            .map(|(idx, _)| idx)
            .unwrap_or(self.text.len())
    }
}

#[derive(Debug, Clone)]
enum CompiledMatcher {
    All,
    Regex(Regex),
    Plain {
        needle: String,
        needle_lower: String,
        case_sensitive: bool,
    },
    Invalid,
}

/// Safe non-backtracking regex & plain-text log filter.
#[derive(Debug, Clone)]
pub struct LogFilter {
    pub pattern: String,
    pub case_sensitive: bool,
    pub is_regex: bool,
    pub invert: bool,
    pub error: Option<String>,
    matcher: CompiledMatcher,
}

impl Default for LogFilter {
    fn default() -> Self {
        Self {
            pattern: String::new(),
            case_sensitive: false,
            is_regex: true,
            invert: false,
            error: None,
            matcher: CompiledMatcher::All,
        }
    }
}

impl LogFilter {
    pub fn update_pattern(&mut self, pattern: &str) {
        self.pattern = pattern.to_string();
        self.recompile();
    }

    pub fn toggle_case_sensitive(&mut self) {
        self.case_sensitive = !self.case_sensitive;
        self.recompile();
    }

    pub fn toggle_regex(&mut self) {
        self.is_regex = !self.is_regex;
        self.recompile();
    }

    pub fn toggle_invert(&mut self) {
        self.invert = !self.invert;
    }

    pub fn is_active(&self) -> bool {
        !self.pattern.is_empty() && self.error.is_none()
    }

    pub fn mode_summary(&self) -> String {
        let mut parts = vec![if self.is_regex { "regex" } else { "plain" }];
        if self.case_sensitive {
            parts.push("case");
        }
        if self.invert {
            parts.push("invert");
        }
        parts.join(" · ")
    }

    fn recompile(&mut self) {
        self.error = None;
        if self.pattern.is_empty() {
            self.matcher = CompiledMatcher::All;
            return;
        }
        if self.pattern.chars().count() > MAX_FILTER_LEN {
            self.error = Some("pattern too long".to_string());
            self.matcher = CompiledMatcher::Invalid;
            return;
        }
        if self.is_regex {
            let result = Regex::builder()
                .syntax(syntax::Config::new().case_insensitive(!self.case_sensitive))
                .build(&self.pattern);
            match result {
                Ok(re) => self.matcher = CompiledMatcher::Regex(re),
                Err(_) => {
                    self.error = Some("invalid regex".to_string());
                    self.matcher = CompiledMatcher::Invalid;
                }
            }
        } else {
            self.matcher = CompiledMatcher::Plain {
                needle: self.pattern.clone(),
                needle_lower: self.pattern.to_lowercase(),
                case_sensitive: self.case_sensitive,
            };
        }
    }

    /// Test whether a log entry passes this filter.
    /// Tests `level + source + message` as specified in Stage 1 UI spec section 4.5.
    pub fn matches(&self, entry: &LogEntry) -> bool {
        match &self.matcher {
            CompiledMatcher::All | CompiledMatcher::Invalid => true,
            CompiledMatcher::Regex(re) => {
                let haystack = format!("{} {} {}", entry.level.text(), entry.source, entry.message);
                let hit = re.find(haystack.as_bytes()).is_some();
                if self.invert {
                    !hit
                } else {
                    hit
                }
            }
            CompiledMatcher::Plain {
                needle,
                needle_lower,
                case_sensitive,
            } => {
                let haystack = format!("{} {} {}", entry.level.text(), entry.source, entry.message);
                let hit = if *case_sensitive {
                    haystack.contains(needle.as_str())
                } else {
                    haystack.to_lowercase().contains(needle_lower.as_str())
                };
                if self.invert {
                    !hit
                } else {
                    hit
                }
            }
        }
    }

    /// Return byte match spans within `message` for highlighting.
    /// Disabled when inverted, empty, or invalid.
    pub fn message_match_spans(&self, message: &str) -> Vec<(usize, usize)> {
        if self.invert || self.pattern.is_empty() || self.error.is_some() {
            return Vec::new();
        }
        match &self.matcher {
            CompiledMatcher::All | CompiledMatcher::Invalid => Vec::new(),
            CompiledMatcher::Regex(re) => re
                .find_iter(message.as_bytes())
                .filter(|m| m.start() < m.end())
                .map(|m| (m.start(), m.end()))
                .collect(),
            CompiledMatcher::Plain {
                needle,
                needle_lower,
                case_sensitive,
            } => {
                let mut spans = Vec::new();
                if *case_sensitive {
                    let mut start = 0;
                    while let Some(pos) = message[start..].find(needle.as_str()) {
                        let abs = start + pos;
                        spans.push((abs, abs + needle.len()));
                        start = abs + needle.len().max(1);
                    }
                } else {
                    // Only map byte spans directly when lowercase preserves byte offsets (ASCII/same-len UTF-8).
                    let lower = message.to_lowercase();
                    if lower.len() == message.len() {
                        let mut start = 0;
                        while let Some(pos) = lower[start..].find(needle_lower.as_str()) {
                            let abs = start + pos;
                            spans.push((abs, abs + needle_lower.len()));
                            start = abs + needle_lower.len().max(1);
                        }
                    }
                }
                spans
            }
        }
    }

    pub fn rebuild_indices(&self, entries: &VecDeque<LogEntry>) -> Vec<usize> {
        entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| if self.matches(e) { Some(i) } else { None })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::LogLevel;
    use chrono::Utc;

    fn sample_entry(level: LogLevel, source: &str, msg: &str) -> LogEntry {
        LogEntry {
            event_id: None,
            timestamp: Utc::now(),
            level,
            provider_label: "vercel".to_string(),
            source: source.to_string(),
            message: msg.to_string(),
        }
    }

    #[test]
    fn regex_and_invert_and_case_work() {
        let mut f = LogFilter::default();
        f.update_pattern("error|502");
        assert!(f.error.is_none());

        let e1 = sample_entry(LogLevel::Info, "app", "upstream 502 bad gateway");
        let e2 = sample_entry(LogLevel::Info, "app", "healthy 200");
        assert!(f.matches(&e1));
        assert!(!f.matches(&e2));
        assert_eq!(f.message_match_spans(&e1.message), vec![(9, 12)]);

        f.toggle_invert();
        assert!(!f.matches(&e1));
        assert!(f.matches(&e2));
        assert!(f.message_match_spans(&e1.message).is_empty());
    }

    #[test]
    fn invalid_regex_does_not_panic_and_applies_no_filter() {
        let mut f = LogFilter::default();
        f.update_pattern("[unclosed(");
        assert_eq!(f.error.as_deref(), Some("invalid regex"));
        let e = sample_entry(LogLevel::Info, "app", "anything");
        assert!(f.matches(&e));
    }

    #[test]
    fn pathological_regex_runs_fast_without_backtracking() {
        let mut f = LogFilter::default();
        f.update_pattern("(a+)+b");
        assert!(f.error.is_none());
        let e = sample_entry(LogLevel::Info, "app", &"a".repeat(5000));
        assert!(!f.matches(&e));
    }
}
