use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use crate::config::data_dir;
use crate::domain::{ProviderError, ProviderKind};
use crate::redact::redact_text;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentVariable {
    pub key: String,
    #[serde(skip_serializing)]
    pub value: String,
    #[serde(default)]
    pub sensitive: bool,
}

impl EnvironmentVariable {
    pub fn redacted(&self) -> RedactedEnvironmentVariable {
        RedactedEnvironmentVariable {
            key: self.key.clone(),
            value: redact_value(&self.value),
            sensitive: self.sensitive,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedEnvironmentVariable {
    pub key: String,
    pub value: String,
    pub sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EnvironmentChangeKind {
    Added,
    Removed,
    Changed,
    Unchanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentDifference {
    pub key: String,
    pub kind: EnvironmentChangeKind,
    pub from: String,
    pub to: String,
}

pub fn compare(
    from: &[EnvironmentVariable],
    to: &[EnvironmentVariable],
) -> Vec<EnvironmentDifference> {
    let left = from
        .iter()
        .map(|v| (v.key.as_str(), v))
        .collect::<BTreeMap<_, _>>();
    let right = to
        .iter()
        .map(|v| (v.key.as_str(), v))
        .collect::<BTreeMap<_, _>>();
    let keys = left
        .keys()
        .chain(right.keys())
        .copied()
        .collect::<BTreeSet<_>>();
    keys.into_iter()
        .filter_map(|key| match (left.get(key), right.get(key)) {
            (Some(a), Some(b)) if a.value == b.value => Some(EnvironmentDifference {
                key: key.to_string(),
                kind: EnvironmentChangeKind::Unchanged,
                from: redact_value(&a.value),
                to: redact_value(&b.value),
            }),
            (Some(a), Some(b)) => Some(EnvironmentDifference {
                key: key.to_string(),
                kind: EnvironmentChangeKind::Changed,
                from: redact_value(&a.value),
                to: redact_value(&b.value),
            }),
            (Some(a), None) => Some(EnvironmentDifference {
                key: key.to_string(),
                kind: EnvironmentChangeKind::Removed,
                from: redact_value(&a.value),
                to: "<missing>".to_string(),
            }),
            (None, Some(b)) => Some(EnvironmentDifference {
                key: key.to_string(),
                kind: EnvironmentChangeKind::Added,
                from: "<missing>".to_string(),
                to: redact_value(&b.value),
            }),
            (None, None) => None,
        })
        .collect()
}

pub fn redact_value(value: &str) -> String {
    let redacted = redact_text(value);
    if redacted != value || value.is_empty() {
        redacted
    } else {
        "[REDACTED]".to_string()
    }
}

pub fn export_json(vars: &[EnvironmentVariable]) -> Result<String> {
    Ok(serde_json::to_string_pretty(
        &vars
            .iter()
            .map(EnvironmentVariable::redacted)
            .collect::<Vec<_>>(),
    )? + "\n")
}

pub fn export_dotenv(vars: &[EnvironmentVariable]) -> String {
    let mut out = String::from("# lazydeploy environment export (values redacted)\n");
    for var in vars {
        out.push_str(&format!("{}={}\n", var.key, redact_value(&var.value)));
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditRecord {
    pub timestamp: DateTime<Utc>,
    pub action: String,
    pub provider: ProviderKind,
    pub account: String,
    pub service: String,
    pub environment: String,
    pub key: String,
    pub value: String,
}

pub fn append_audit(record: AuditRecord) -> Result<()> {
    let dir = data_dir();
    fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create audit directory {}", dir.display()))?;
    set_private_dir(&dir)?;
    let path = dir.join("audit.log");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("failed to open audit log {}", path.display()))?;
    set_private_file(&path)?;
    writeln!(file, "{}", serde_json::to_string(&record)?)
        .context("failed to append audit record")?;
    Ok(())
}

#[cfg(unix)]
fn set_private_dir(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_private_dir(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn set_private_file(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_private_file(_path: &Path) -> Result<()> {
    Ok(())
}

pub fn write_export(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content).with_context(|| format!("failed to write export {}", path.display()))
}

pub fn provider_error(message: impl Into<String>) -> ProviderError {
    ProviderError::Other {
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::{compare, redact_value, EnvironmentChangeKind, EnvironmentVariable};

    fn var(key: &str, value: &str) -> EnvironmentVariable {
        EnvironmentVariable {
            key: key.into(),
            value: value.into(),
            sensitive: true,
        }
    }

    #[test]
    fn compares_sorted_keys_without_exposing_values() {
        let diff = compare(
            &[var("Z", "same"), var("A", "old")],
            &[var("A", "new"), var("B", "added")],
        );
        assert_eq!(
            diff.iter().map(|d| d.key.as_str()).collect::<Vec<_>>(),
            ["A", "B", "Z"]
        );
        assert!(matches!(diff[0].kind, EnvironmentChangeKind::Changed));
        assert_eq!(diff[0].from, "[REDACTED]");
        assert!(matches!(diff[1].kind, EnvironmentChangeKind::Added));
        assert!(matches!(diff[2].kind, EnvironmentChangeKind::Removed));
    }

    #[test]
    fn redacts_plain_secret_values() {
        assert_eq!(redact_value("not-a-token"), "[REDACTED]");
        assert_eq!(redact_value("token=secret"), "token=[REDACTED]");
    }
}
