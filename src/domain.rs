use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Supported external PaaS providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    Vercel,
    Render,
    Fly,
    Railway,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 4] = [
        ProviderKind::Vercel,
        ProviderKind::Render,
        ProviderKind::Fly,
        ProviderKind::Railway,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            ProviderKind::Vercel => "Vercel",
            ProviderKind::Render => "Render",
            ProviderKind::Fly => "Fly.io",
            ProviderKind::Railway => "Railway",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            ProviderKind::Vercel => "vercel",
            ProviderKind::Render => "render",
            ProviderKind::Fly => "fly",
            ProviderKind::Railway => "railway",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            ProviderKind::Vercel => "▲",
            ProviderKind::Render => "◆",
            ProviderKind::Fly => "✦",
            ProviderKind::Railway => "⬢",
        }
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "vercel" => Some(ProviderKind::Vercel),
            "render" => Some(ProviderKind::Render),
            "fly" | "fly.io" | "flyio" => Some(ProviderKind::Fly),
            "railway" => Some(ProviderKind::Railway),
            _ => None,
        }
    }
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

/// Capability support status for a provider log mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityState {
    Supported,
    Unsupported { reason: &'static str },
}

impl CapabilityState {
    pub fn is_supported(self) -> bool {
        matches!(self, CapabilityState::Supported)
    }

    pub fn reason(self) -> Option<&'static str> {
        match self {
            CapabilityState::Supported => None,
            CapabilityState::Unsupported { reason } => Some(reason),
        }
    }
}

/// Log modes exposed by a provider adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCapabilities {
    pub build: CapabilityState,
    pub runtime: CapabilityState,
    pub http: CapabilityState,
}

impl ProviderCapabilities {
    pub fn for_mode(&self, mode: LogMode) -> CapabilityState {
        match mode {
            LogMode::Build => self.build,
            LogMode::Runtime => self.runtime,
            LogMode::Http => self.http,
        }
    }

    pub fn default_mode(&self) -> LogMode {
        if self.runtime.is_supported() {
            LogMode::Runtime
        } else if self.build.is_supported() {
            LogMode::Build
        } else {
            LogMode::Http
        }
    }
}

/// Normalized deployment lifecycle state retaining raw provider values when unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeploymentStatus {
    Live,
    Building,
    Failed,
    Canceled,
    Stopped,
    Unknown(String),
}

impl DeploymentStatus {
    pub fn label(&self) -> &str {
        match self {
            DeploymentStatus::Live => "Live",
            DeploymentStatus::Building => "Building",
            DeploymentStatus::Failed => "Failed",
            DeploymentStatus::Canceled => "Canceled",
            DeploymentStatus::Stopped => "Stopped",
            DeploymentStatus::Unknown(raw) => raw.as_str(),
        }
    }

    pub fn glyph(&self) -> &'static str {
        match self {
            DeploymentStatus::Live => "●",
            DeploymentStatus::Building => "◐",
            DeploymentStatus::Failed => "✖",
            DeploymentStatus::Canceled | DeploymentStatus::Stopped => "○",
            DeploymentStatus::Unknown(_) => "?",
        }
    }

    pub fn is_live(&self) -> bool {
        matches!(self, DeploymentStatus::Live)
    }

    pub fn is_building(&self) -> bool {
        matches!(self, DeploymentStatus::Building)
    }

    pub fn is_active(&self) -> bool {
        matches!(self, DeploymentStatus::Live | DeploymentStatus::Building)
    }

    pub fn never_went_live(&self) -> bool {
        matches!(self, DeploymentStatus::Failed | DeploymentStatus::Canceled)
    }
}

/// Log stream/query mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogMode {
    Build,
    Runtime,
    Http,
}

impl LogMode {
    pub const ALL: [LogMode; 3] = [LogMode::Build, LogMode::Runtime, LogMode::Http];

    pub fn number(self) -> u8 {
        match self {
            LogMode::Build => 1,
            LogMode::Runtime => 2,
            LogMode::Http => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LogMode::Build => "build",
            LogMode::Runtime => "runtime",
            LogMode::Http => "http",
        }
    }
}

/// Normalized log severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
    Debug,
}

impl LogLevel {
    pub fn label_5col(self) -> &'static str {
        match self {
            LogLevel::Info => "info ",
            LogLevel::Warn => "warn ",
            LogLevel::Error => "error",
            LogLevel::Debug => "debug",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
            LogLevel::Debug => "debug",
        }
    }

    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "warn" | "warning" => LogLevel::Warn,
            "error" | "err" | "fatal" | "critical" => LogLevel::Error,
            "debug" | "trace" => LogLevel::Debug,
            _ => LogLevel::Info,
        }
    }
}

/// A service/project row displayed in the Stage 0 inventory table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSummary {
    pub id: String,
    pub provider: ProviderKind,
    pub account: String,
    pub project: String,
    pub environment: String,
    pub name: String,
    pub status: DeploymentStatus,
    pub raw_status: Option<String>,
    pub commit_or_image: String,
    pub deployment_id: Option<String>,
    pub deployed_at: Option<DateTime<Utc>>,
    pub last_refresh: DateTime<Utc>,
    pub dashboard_url: String,
    pub stale: bool,
}

/// A historical or active deployment entry for Stage 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployment {
    pub id: String,
    pub provider: ProviderKind,
    pub service_id: String,
    pub status: DeploymentStatus,
    pub raw_status: Option<String>,
    pub trigger: String,
    pub commit_or_image: String,
    pub duration_secs: Option<u64>,
    pub created_at: DateTime<Utc>,
    pub is_current: bool,
    pub dashboard_url: String,
}

/// A paginated deployment history response.
#[derive(Debug, Clone)]
pub struct DeploymentPage {
    pub items: Vec<Deployment>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

/// One log line after provider parsing and redaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub event_id: Option<String>,
    pub timestamp: DateTime<Utc>,
    pub level: LogLevel,
    pub provider_label: String,
    pub source: String,
    pub message: String,
}

/// Query parameters for fetching live or backfill log slices.
#[derive(Debug, Clone)]
pub struct LogQuery {
    pub cursor: Option<String>,
    pub since: Option<DateTime<Utc>>,
    pub before: Option<DateTime<Utc>>,
    pub limit: usize,
    pub is_backfill: bool,
}

/// Paginated log fetch result.
#[derive(Debug, Clone)]
pub struct LogPage {
    pub entries: Vec<LogEntry>,
    pub next_cursor: Option<String>,
    pub has_older: bool,
}

/// Provider-scoped failure surfaced without breaking other providers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    #[error("rate limited: {message}")]
    RateLimited {
        retry_after_secs: Option<u64>,
        message: String,
    },
    #[error("provider timeout: {message}")]
    Timeout { message: String },
    #[error("authentication failed: {message}")]
    Unauthorized { message: String },
    #[error("http {status}: {message}")]
    Http { status: u16, message: String },
    #[error("network error: {message}")]
    Network { message: String },
    #[error("{message}")]
    Other { message: String },
}

impl ProviderError {
    pub fn short_label(&self) -> &'static str {
        match self {
            ProviderError::RateLimited { .. } => "rate limited",
            ProviderError::Timeout { .. } => "provider timeout",
            ProviderError::Unauthorized { .. } => "auth failed",
            ProviderError::Http { .. } | ProviderError::Network { .. } | ProviderError::Other { .. } => {
                "provider error"
            }
        }
    }
}

/// Monotonic identifier used to discard stale async responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId(pub u64);

/// Target tuple identifying which deployment/mode a log request belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRequestTarget {
    pub provider: ProviderKind,
    pub account: String,
    pub service_id: String,
    pub deployment_id: String,
    pub mode: LogMode,
}

/// Format a deployment duration (or `running` when building).
pub fn format_duration(status: &DeploymentStatus, duration_secs: Option<u64>) -> String {
    if status.is_building() {
        return "running".to_string();
    }
    match duration_secs {
        Some(secs) => {
            let mins = secs / 60;
            let rem = secs % 60;
            format!("{mins}m{rem:02}s")
        }
        None => "-".to_string(),
    }
}

/// Format a relative age (`now`, `2m`, `2h`, `1d`) against `now`.
pub fn format_age(ts: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let delta = now.signed_duration_since(ts).num_seconds();
    if delta <= 45 {
        "now".to_string()
    } else if delta < 3600 {
        format!("{}m", delta / 60)
    } else if delta < 86_400 {
        format!("{}h", delta / 3600)
    } else {
        format!("{}d", delta / 86_400)
    }
}
