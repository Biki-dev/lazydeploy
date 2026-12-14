use chrono::{DateTime, Utc};
use rand::RngExt;
use reqwest::header::HeaderMap;
use std::time::{Duration, Instant};

pub const BACKOFF_CAP_SECS: u64 = 32;

/// Polling & backoff state rendered in the Stage 1 status line and header.
#[derive(Debug, Clone)]
pub enum PollState {
    Ok {
        poll_interval_secs: u64,
        last_success_at: Option<DateTime<Utc>>,
    },
    RateLimited {
        attempt: u32,
        backoff_secs: u64,
        retry_at: Instant,
        message: String,
    },
    ProviderError {
        attempt: u32,
        backoff_secs: u64,
        retry_at: Instant,
        is_timeout: bool,
        message: String,
    },
    Historical,
}

impl PollState {
    pub fn is_in_backoff(&self) -> bool {
        matches!(
            self,
            PollState::RateLimited { .. } | PollState::ProviderError { .. }
        )
    }

    pub fn retry_due(&self, now: Instant) -> bool {
        match self {
            PollState::RateLimited { retry_at, .. } | PollState::ProviderError { retry_at, .. } => {
                now >= *retry_at
            }
            PollState::Ok { .. } | PollState::Historical => false,
        }
    }

    pub fn remaining_secs(&self, now: Instant) -> u64 {
        match self {
            PollState::RateLimited { retry_at, .. } | PollState::ProviderError { retry_at, .. }
                if *retry_at > now =>
            {
                let rem = retry_at.duration_since(now);
                rem.as_secs() + u64::from(rem.subsec_millis() > 0)
            }
            _ => 0,
        }
    }

    pub fn next_attempt(&self) -> u32 {
        match self {
            PollState::RateLimited { attempt, .. } | PollState::ProviderError { attempt, .. } => {
                attempt.saturating_add(1)
            }
            _ => 1,
        }
    }

    pub fn status_line_text(&self, now_utc: DateTime<Utc>, now_inst: Instant) -> String {
        match self {
            PollState::Ok {
                poll_interval_secs,
                last_success_at,
            } => {
                let ago = match last_success_at {
                    Some(ts) => {
                        let secs = now_utc.signed_duration_since(*ts).num_seconds().max(0);
                        format!("{secs}s ago")
                    }
                    None => "pending".to_string(),
                };
                format!("● polling every {poll_interval_secs}s · last {ago}")
            }
            PollState::RateLimited {
                attempt,
                backoff_secs,
                ..
            } => {
                let rem = self.remaining_secs(now_inst);
                if rem == 0 {
                    format!(
                        "⏸ rate limited · backoff {backoff_secs}s · retrying… · attempt {attempt}"
                    )
                } else {
                    format!(
                        "⏸ rate limited · backoff {backoff_secs}s · retry in {rem}s · attempt {attempt}"
                    )
                }
            }
            PollState::ProviderError { is_timeout, .. } => {
                let rem = self.remaining_secs(now_inst);
                let label = if *is_timeout {
                    "provider timeout"
                } else {
                    "provider error"
                };
                if rem == 0 {
                    format!("✖ {label} · showing buffered lines · retrying…")
                } else {
                    format!("✖ {label} · showing buffered lines · retry in {rem}s")
                }
            }
            PollState::Historical => "○ historical · polling stopped".to_string(),
        }
    }
}

/// Compute exponential backoff (2, 4, 8, 16, 32s cap) plus small jitter, honoring
/// `retry_after_hint` from HTTP headers when present.
pub fn compute_backoff_secs(attempt: u32, retry_after_hint: Option<u64>, with_jitter: bool) -> u64 {
    if let Some(hint) = retry_after_hint {
        return hint.max(1);
    }
    let exp = attempt.clamp(1, 5);
    let base = 2u64.saturating_pow(exp).min(BACKOFF_CAP_SECS);
    if !with_jitter {
        return base;
    }
    let max_jitter = (base / 4).max(1);
    let jitter = rand::rng().random_range(0..=max_jitter);
    (base + jitter).min(BACKOFF_CAP_SECS)
}

pub fn backoff_duration(
    attempt: u32,
    retry_after_hint: Option<u64>,
    with_jitter: bool,
) -> Duration {
    Duration::from_secs(compute_backoff_secs(attempt, retry_after_hint, with_jitter))
}

/// Parse `Retry-After` or `X-RateLimit-Reset` / `RateLimit-Reset` headers into seconds.
pub fn parse_rate_limit_retry_after(headers: &HeaderMap, now: DateTime<Utc>) -> Option<u64> {
    if let Some(val) = headers.get("retry-after").and_then(|v| v.to_str().ok()) {
        let trimmed = val.trim();
        if let Ok(secs) = trimmed.parse::<u64>() {
            return Some(secs.max(1));
        }
        if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
            let delta = dt
                .with_timezone(&Utc)
                .signed_duration_since(now)
                .num_seconds();
            return Some(delta.max(1) as u64);
        }
    }

    for name in ["x-ratelimit-reset", "ratelimit-reset"] {
        if let Some(val) = headers.get(name).and_then(|v| v.to_str().ok()) {
            if let Ok(num) = val.trim().parse::<i64>() {
                // Treat large numbers as epoch seconds; smaller ones as relative delta seconds.
                if num > 1_000_000_000 {
                    let delta = num - now.timestamp();
                    return Some(delta.max(1) as u64);
                } else if num > 0 {
                    return Some(num as u64);
                }
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    #[test]
    fn exponential_backoff_sequence_caps_at_32() {
        assert_eq!(compute_backoff_secs(1, None, false), 2);
        assert_eq!(compute_backoff_secs(2, None, false), 4);
        assert_eq!(compute_backoff_secs(3, None, false), 8);
        assert_eq!(compute_backoff_secs(4, None, false), 16);
        assert_eq!(compute_backoff_secs(5, None, false), 32);
        assert_eq!(compute_backoff_secs(8, None, false), 32);
    }

    #[test]
    fn prefers_retry_after_header() {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_static("12"));
        assert_eq!(parse_rate_limit_retry_after(&headers, Utc::now()), Some(12));
        assert_eq!(compute_backoff_secs(1, Some(12), true), 12);
    }
}
