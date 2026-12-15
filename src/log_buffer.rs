use sha2::{Digest, Sha256};
use std::collections::{HashSet, VecDeque};

use crate::domain::LogEntry;
use crate::redact::redact_entry;

/// Error returned when a backfill prepend would exceed the configured buffer capacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackfillBufferFull;

/// Summary of a live log batch ingestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BatchIngestResult {
    pub added: usize,
    pub deduped: usize,
    pub dropped: usize,
}

/// Bounded ring buffer for redacted logs with event-ID / hash deduplication.
#[derive(Debug, Clone)]
pub struct LogBuffer {
    max_lines: usize,
    entries: VecDeque<LogEntry>,
    seen_keys: HashSet<String>,
    seen_order: VecDeque<String>,
    max_seen_keys: usize,
    pub dropped_count: usize,
    pub dedup_count: usize,
    pub new_while_paused: usize,
}

impl LogBuffer {
    pub fn new(max_lines: usize) -> Self {
        let cap = max_lines.max(1);
        Self {
            max_lines: cap,
            entries: VecDeque::with_capacity(cap.min(1024)),
            seen_keys: HashSet::new(),
            seen_order: VecDeque::new(),
            max_seen_keys: (cap * 4).max(2000),
            dropped_count: 0,
            dedup_count: 0,
            new_while_paused: 0,
        }
    }

    pub fn max_lines(&self) -> usize {
        self.max_lines
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn is_full(&self) -> bool {
        self.entries.len() >= self.max_lines
    }

    pub fn entries(&self) -> &VecDeque<LogEntry> {
        &self.entries
    }

    pub fn get(&self, idx: usize) -> Option<&LogEntry> {
        self.entries.get(idx)
    }

    pub fn oldest_entry(&self) -> Option<&LogEntry> {
        self.entries.front()
    }

    pub fn newest_entry(&self) -> Option<&LogEntry> {
        self.entries.back()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.seen_keys.clear();
        self.seen_order.clear();
        self.dropped_count = 0;
        self.dedup_count = 0;
        self.new_while_paused = 0;
    }

    pub fn reset_new_while_paused(&mut self) {
        self.new_while_paused = 0;
    }

    /// Compute the deduplication key for an entry: provider event ID if available,
    /// otherwise a SHA-256 digest of timestamp, source, and redacted message.
    pub fn dedup_key(entry: &LogEntry) -> String {
        if let Some(id) = entry.event_id.as_deref().filter(|s| !s.is_empty()) {
            return format!("id:{id}");
        }
        let mut hasher = Sha256::new();
        hasher.update(
            entry
                .timestamp
                .timestamp_nanos_opt()
                .unwrap_or(0)
                .to_le_bytes(),
        );
        hasher.update(b"\0");
        hasher.update(entry.source.as_bytes());
        hasher.update(b"\0");
        hasher.update(entry.message.as_bytes());
        let digest = hasher.finalize();
        let digest_hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        format!("h:{digest_hex}")
    }

    fn record_seen(&mut self, key: String) -> bool {
        if self.seen_keys.contains(&key) {
            return false;
        }
        if self.seen_order.len() >= self.max_seen_keys {
            if let Some(old) = self.seen_order.pop_front() {
                self.seen_keys.remove(&old);
            }
        }
        self.seen_keys.insert(key.clone());
        self.seen_order.push_back(key);
        true
    }

    /// Append a batch of live/initial entries, redacting, deduplicating, and dropping oldest on overflow.
    pub fn push_live_batch(
        &mut self,
        incoming: Vec<LogEntry>,
        is_paused: bool,
        track_dedup: bool,
    ) -> BatchIngestResult {
        let mut res = BatchIngestResult::default();
        for raw in incoming {
            let entry = redact_entry(raw);
            let key = Self::dedup_key(&entry);
            if !self.record_seen(key) {
                if track_dedup {
                    self.dedup_count += 1;
                }
                res.deduped += 1;
                continue;
            }
            if self.entries.len() >= self.max_lines {
                self.entries.pop_front();
                self.dropped_count += 1;
                res.dropped += 1;
            }
            self.entries.push_back(entry);
            res.added += 1;
            if is_paused {
                self.new_while_paused += 1;
            }
        }
        res
    }

    /// Prepend older backfill entries (provided in chronological order oldest..newest).
    /// Refuses without mutating if prepending would exceed `max_lines`.
    pub fn try_prepend_older(
        &mut self,
        older: Vec<LogEntry>,
    ) -> Result<Vec<LogEntry>, BackfillBufferFull> {
        if self.entries.len() >= self.max_lines {
            return Err(BackfillBufferFull);
        }
        let mut unique = Vec::with_capacity(older.len());
        let mut batch_keys = HashSet::new();
        for raw in older {
            let entry = redact_entry(raw);
            let key = Self::dedup_key(&entry);
            if self.seen_keys.contains(&key) || !batch_keys.insert(key) {
                continue;
            }
            unique.push(entry);
        }
        if self.entries.len() + unique.len() > self.max_lines {
            return Err(BackfillBufferFull);
        }
        for entry in unique.iter().rev() {
            let key = Self::dedup_key(entry);
            self.record_seen(key);
            self.entries.push_front(entry.clone());
        }
        Ok(unique)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::LogLevel;
    use chrono::{Duration, Utc};

    fn make_entry(id: Option<&str>, secs_offset: i64, msg: &str) -> LogEntry {
        LogEntry {
            event_id: id.map(ToOwned::to_owned),
            timestamp: Utc::now() + Duration::seconds(secs_offset),
            level: LogLevel::Info,
            provider_label: "render".to_string(),
            source: "app".to_string(),
            message: msg.to_string(),
        }
    }

    #[test]
    fn bounds_capacity_and_counts_dropped() {
        let mut buf = LogBuffer::new(3);
        let batch = (0..5)
            .map(|i| make_entry(Some(&format!("e{i}")), i, &format!("line {i}")))
            .collect();
        let res = buf.push_live_batch(batch, false, true);
        assert_eq!(res.added, 5);
        assert_eq!(res.dropped, 2);
        assert_eq!(buf.len(), 3);
        assert_eq!(buf.dropped_count, 2);
        assert_eq!(buf.entries()[0].message, "line 2");
    }

    #[test]
    fn dedupes_by_event_id_and_hash() {
        let mut buf = LogBuffer::new(10);
        let t = make_entry(None, 0, "hello");
        buf.push_live_batch(
            vec![make_entry(Some("ev1"), 1, "first"), t.clone()],
            false,
            true,
        );
        let res = buf.push_live_batch(vec![make_entry(Some("ev1"), 1, "first"), t], false, true);
        assert_eq!(res.added, 0);
        assert_eq!(res.deduped, 2);
        assert_eq!(buf.dedup_count, 2);
        assert_eq!(buf.len(), 2);
    }

    #[test]
    fn refuses_backfill_when_exceeding_cap() {
        let mut buf = LogBuffer::new(4);
        buf.push_live_batch(
            vec![
                make_entry(Some("a"), 1, "a"),
                make_entry(Some("b"), 2, "b"),
                make_entry(Some("c"), 3, "c"),
            ],
            false,
            true,
        );
        let err = buf.try_prepend_older(vec![
            make_entry(Some("x"), -2, "x"),
            make_entry(Some("y"), -1, "y"),
        ]);
        assert!(err.is_err());
        assert_eq!(buf.len(), 3);
    }
}
