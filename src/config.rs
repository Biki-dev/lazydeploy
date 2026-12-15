use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::domain::ProviderKind;
use crate::theme::ThemeKind;

pub const DEFAULT_LOG_MAX_LINES: usize = 10_000;
pub const DEFAULT_SERVICES_POLL_SECS: u64 = 30;
pub const DEFAULT_LOGS_POLL_SECS: u64 = 2;

/// Root configuration serialized to `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: ThemeKind,
    pub log: LogConfig,
    pub polling: PollingConfig,
    pub accounts: Vec<AccountConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: ThemeKind::Green,
            log: LogConfig::default(),
            polling: PollingConfig::default(),
            accounts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LogConfig {
    pub max_lines: usize,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            max_lines: DEFAULT_LOG_MAX_LINES,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PollingConfig {
    pub services_interval_secs: u64,
    pub logs_interval_secs: u64,
}

impl Default for PollingConfig {
    fn default() -> Self {
        Self {
            services_interval_secs: DEFAULT_SERVICES_POLL_SECS,
            logs_interval_secs: DEFAULT_LOGS_POLL_SECS,
        }
    }
}

/// Configured provider account entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountConfig {
    pub provider: ProviderKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_slug: Option<String>,
}

impl AccountConfig {
    /// Resolve token from `token_env` first, falling back to inline `token`.
    pub fn resolve_token(&self) -> Option<String> {
        if let Some(env_name) = &self.token_env {
            if let Ok(val) = std::env::var(env_name) {
                let trimmed = val.trim().to_string();
                if !trimmed.is_empty() {
                    return Some(trimmed);
                }
            }
        }
        self.token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    }
}

#[cfg(windows)]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| {
            let drive = std::env::var_os("HOMEDRIVE")?;
            let path = std::env::var_os("HOMEPATH")?;
            Some(PathBuf::from(drive).join(path))
        })
}

#[cfg(not(windows))]
fn home_dir() -> Option<PathBuf> {
    dirs_sys::home_dir()
}

/// Resolve platform config directory (`$XDG_CONFIG_HOME/lazydeploy` or `~/.config/lazydeploy`).
pub fn config_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("lazydeploy");
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = home_dir() {
        return home
            .join("Library")
            .join("Application Support")
            .join("lazydeploy");
    }
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("lazydeploy");
    }
    home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
        .join("lazydeploy")
}

pub fn default_config_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// Resolve platform data directory for log exports.
pub fn data_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("lazydeploy");
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = home_dir() {
        return home
            .join("Library")
            .join("Application Support")
            .join("lazydeploy");
    }
    #[cfg(windows)]
    if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local_appdata).join("lazydeploy");
    }
    home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".local")
        .join("share")
        .join("lazydeploy")
}

pub fn load_config(path_override: Option<&Path>) -> Result<(Config, PathBuf)> {
    let path = path_override
        .map(PathBuf::from)
        .unwrap_or_else(default_config_path);
    if !path.exists() {
        return Ok((Config::default(), path));
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read config file {}", path.display()))?;
    let mut cfg: Config = toml::from_str(&raw)
        .with_context(|| format!("failed to parse config file {}", path.display()))?;
    if cfg.log.max_lines == 0 {
        cfg.log.max_lines = DEFAULT_LOG_MAX_LINES;
    }
    if cfg.polling.logs_interval_secs == 0 {
        cfg.polling.logs_interval_secs = DEFAULT_LOGS_POLL_SECS;
    }
    if cfg.polling.services_interval_secs == 0 {
        cfg.polling.services_interval_secs = DEFAULT_SERVICES_POLL_SECS;
    }
    Ok((cfg, path))
}

pub fn save_config(cfg: &Config, path: &Path) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("failed to create config directory {}", parent.display()))?;
    set_dir_permissions(parent)?;

    let serialized = toml::to_string_pretty(cfg).context("failed to serialize config")?;
    write_config_atomically(path, serialized.as_bytes())?;
    Ok(())
}

fn write_config_atomically(path: &Path, contents: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp_path = parent.join(format!(".config.toml.{stamp}.tmp"));

    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .with_context(|| {
                format!("failed to create temporary config {}", temp_path.display())
            })?;
        set_file_permissions(&temp_path)?;
        file.write_all(contents)
            .with_context(|| format!("failed to write temporary config {}", temp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("failed to sync temporary config {}", temp_path.display()))?;
        fs::rename(&temp_path, path)
            .with_context(|| format!("failed to replace config file {}", path.display()))?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

pub fn init_config(path_override: Option<&Path>, force: bool) -> Result<(PathBuf, bool)> {
    let path = path_override
        .map(PathBuf::from)
        .unwrap_or_else(default_config_path);
    if path.exists() && !force {
        set_file_permissions(&path)?;
        return Ok((path, false));
    }
    let cfg = Config::default();
    save_config(&cfg, &path)?;
    Ok((path, true))
}

pub fn add_account(path_override: Option<&Path>, account: AccountConfig) -> Result<PathBuf> {
    let (mut cfg, path) = load_config(path_override)?;
    if let Some(existing) = cfg
        .accounts
        .iter_mut()
        .find(|a| a.provider == account.provider && a.name == account.name)
    {
        *existing = account;
    } else {
        cfg.accounts.push(account);
    }
    save_config(&cfg, &path)?;
    Ok(path)
}

#[cfg(unix)]
fn set_dir_permissions(dir: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let perms = fs::Permissions::from_mode(0o700);
    fs::set_permissions(dir, perms)
        .with_context(|| format!("failed to set 0700 permissions on {}", dir.display()))
}

#[cfg(not(unix))]
fn set_dir_permissions(_dir: &Path) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn set_file_permissions(file: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let perms = fs::Permissions::from_mode(0o600);
    fs::set_permissions(file, perms)
        .with_context(|| format!("failed to set 0600 permissions on {}", file.display()))
}

#[cfg(not(unix))]
fn set_file_permissions(_file: &Path) -> Result<()> {
    Ok(())
}
