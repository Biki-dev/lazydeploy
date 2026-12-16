use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;
use url::Url;

use crate::config::AccountConfig;
use crate::domain::{
    CapabilityState, Deployment, DeploymentPage, DeploymentStatus, LogEntry, LogLevel, LogMode,
    LogPage, LogQuery, ProviderCapabilities, ProviderError, ProviderKind, ServiceSummary,
};
use crate::env::EnvironmentVariable;
use crate::providers::{
    map_http_error, map_reqwest_error, parse_json, require_token, BoxFuture, ProviderAdapter,
};

const RENDER_API_BASE: &str = "https://api.render.com/v1";

pub struct RenderAdapter {
    client: Client,
    owner_cache: Arc<Mutex<HashMap<String, String>>>,
}

impl RenderAdapter {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            owner_cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl ProviderAdapter for RenderAdapter {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Render
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            build: CapabilityState::Supported,
            runtime: CapabilityState::Supported,
            http: CapabilityState::Supported,
        }
    }

    fn list_services<'a>(
        &'a self,
        account: &'a AccountConfig,
    ) -> BoxFuture<'a, Result<Vec<ServiceSummary>, ProviderError>> {
        Box::pin(async move {
            let token = require_token(account)?;
            let mut url = Url::parse(&format!("{RENDER_API_BASE}/services")).map_err(|e| {
                ProviderError::Other {
                    message: e.to_string(),
                }
            })?;
            url.query_pairs_mut().append_pair("limit", "50");

            let resp = self
                .client
                .get(url)
                .bearer_auth(&token)
                .send()
                .await
                .map_err(map_reqwest_error)?;
            let status = resp.status();
            let headers = resp.headers().clone();
            let text = resp.text().await.map_err(map_reqwest_error)?;
            if !status.is_success() {
                return Err(map_http_error(status, &headers, &text));
            }

            let items: Vec<RenderServiceWrapper> =
                serde_json::from_str(&text).map_err(|e| ProviderError::Other {
                    message: format!("invalid render services response: {e}"),
                })?;

            // Concurrently fetch the latest deploy (limit=1) per active service so
            // Building / Failed / Live status and commit SHA stay accurate in Services view.
            let mut handles = Vec::with_capacity(items.len());
            for w in items {
                let s = w.service;
                let client = self.client.clone();
                let tok = token.clone();
                handles.push(tokio::spawn(async move {
                    let latest = if s.suspended.as_deref() == Some("suspended") {
                        None
                    } else {
                        fetch_latest_render_deploy(&client, &tok, &s.id).await
                    };
                    (s, latest)
                }));
            }

            let now = Utc::now();
            let mut services = Vec::with_capacity(handles.len());
            for h in handles {
                let Ok((s, latest)) = h.await else {
                    continue;
                };
                let (status, raw_status, commit, dep_id, deployed_at) =
                    if s.suspended.as_deref() == Some("suspended") {
                        (
                            DeploymentStatus::Stopped,
                            s.suspended.clone(),
                            s.branch.clone().unwrap_or_else(|| "-".to_string()),
                            None,
                            s.updated_at,
                        )
                    } else if let Some(d) = latest {
                        let st = normalize_render_status(d.status.as_deref());
                        let commit = d
                            .commit
                            .and_then(|c| c.id)
                            .map(|sha| sha.chars().take(7).collect())
                            .or_else(|| s.branch.clone())
                            .unwrap_or_else(|| "-".to_string());
                        (
                            st,
                            d.status,
                            commit,
                            Some(d.id),
                            d.created_at.or(s.updated_at),
                        )
                    } else {
                        (
                            DeploymentStatus::Live,
                            s.suspended.clone(),
                            s.branch.clone().unwrap_or_else(|| "-".to_string()),
                            None,
                            s.updated_at,
                        )
                    };

                services.push(ServiceSummary {
                    id: s.id.clone(),
                    provider: ProviderKind::Render,
                    account: account.name.clone(),
                    project: s.owner_id.unwrap_or_else(|| "render".to_string()),
                    environment: s.environment_id.unwrap_or_else(|| "prod".to_string()),
                    name: s.name,
                    status,
                    raw_status,
                    commit_or_image: commit,
                    deployment_id: dep_id,
                    deployed_at,
                    last_refresh: now,
                    dashboard_url: s
                        .dashboard_url
                        .unwrap_or_else(|| format!("https://dashboard.render.com/web/{}", s.id)),
                    stale: false,
                });
            }
            Ok(services)
        })
    }

    fn list_deployments<'a>(
        &'a self,
        account: &'a AccountConfig,
        service: &'a ServiceSummary,
        cursor: Option<&'a str>,
        limit: usize,
    ) -> BoxFuture<'a, Result<DeploymentPage, ProviderError>> {
        Box::pin(async move {
            let token = require_token(account)?;
            let mut url = Url::parse(&format!(
                "{RENDER_API_BASE}/services/{}/deploys",
                service.id
            ))
            .map_err(|e| ProviderError::Other {
                message: e.to_string(),
            })?;
            {
                let mut pairs = url.query_pairs_mut();
                pairs.append_pair("limit", &limit.to_string());
                if let Some(c) = cursor {
                    pairs.append_pair("cursor", c);
                }
            }

            let resp = self
                .client
                .get(url)
                .bearer_auth(token)
                .send()
                .await
                .map_err(map_reqwest_error)?;
            let status = resp.status();
            let headers = resp.headers().clone();
            let text = resp.text().await.map_err(map_reqwest_error)?;
            if !status.is_success() {
                return Err(map_http_error(status, &headers, &text));
            }

            let wrappers: Vec<RenderDeployWrapper> =
                serde_json::from_str(&text).map_err(|e| ProviderError::Other {
                    message: format!("invalid render deploys response: {e}"),
                })?;

            let next_cursor = wrappers.last().and_then(|w| w.cursor.clone());
            let has_more = wrappers.len() >= limit && next_cursor.is_some();

            let items = wrappers
                .into_iter()
                .enumerate()
                .map(|(idx, w)| {
                    let d = w.deploy;
                    let st = normalize_render_status(d.status.as_deref());
                    let created_at = d.created_at.unwrap_or_else(Utc::now);
                    let duration_secs = match (d.created_at, d.finished_at) {
                        (Some(start), Some(end)) => {
                            let s = end.signed_duration_since(start).num_seconds();
                            if s >= 0 {
                                Some(s as u64)
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };
                    let commit = d
                        .commit
                        .and_then(|c| c.id)
                        .map(|s| s.chars().take(7).collect())
                        .unwrap_or_else(|| "-".to_string());
                    let is_current = cursor.is_none() && idx == 0 && st.is_active();
                    Deployment {
                        id: d.id.clone(),
                        provider: ProviderKind::Render,
                        service_id: service.id.clone(),
                        raw_status: d.status,
                        status: st,
                        trigger: d.trigger.unwrap_or_else(|| "push".to_string()),
                        commit_or_image: commit,
                        duration_secs,
                        created_at,
                        is_current,
                        dashboard_url: format!(
                            "https://dashboard.render.com/web/{}/deploys/{}",
                            service.id, d.id
                        ),
                    }
                })
                .collect();

            Ok(DeploymentPage {
                items,
                next_cursor,
                has_more,
            })
        })
    }

    fn fetch_logs<'a>(
        &'a self,
        account: &'a AccountConfig,
        service: &'a ServiceSummary,
        _deployment: &'a Deployment,
        mode: LogMode,
        query: &'a LogQuery,
    ) -> BoxFuture<'a, Result<LogPage, ProviderError>> {
        Box::pin(async move {
            let token = require_token(account)?;
            let owner_id =
                if service.project.starts_with("tea-") || service.project.starts_with("usr-") {
                    Some(service.project.clone())
                } else {
                    self.cached_default_owner_id(account, &token).await
                };

            let mut url = Url::parse(&format!("{RENDER_API_BASE}/logs")).map_err(|e| {
                ProviderError::Other {
                    message: e.to_string(),
                }
            })?;
            let log_type = match mode {
                LogMode::Build => "build",
                LogMode::Runtime => "app",
                LogMode::Http => "request",
            };
            {
                let mut pairs = url.query_pairs_mut();
                if let Some(oid) = &owner_id {
                    pairs.append_pair("ownerId", oid);
                }
                pairs.append_pair("resource", &service.id);
                pairs.append_pair("type", log_type);
                pairs.append_pair("limit", &query.limit.min(100).to_string());
                let direction = if query.is_backfill || query.since.is_none() {
                    "backward"
                } else {
                    "forward"
                };
                pairs.append_pair("direction", direction);
                if let Some(since) = query.since {
                    pairs.append_pair("startTime", &since.to_rfc3339());
                }
                if let Some(before) = query.before {
                    pairs.append_pair("endTime", &before.to_rfc3339());
                }
            }

            let resp = self
                .client
                .get(url)
                .bearer_auth(token)
                .send()
                .await
                .map_err(map_reqwest_error)?;
            let status = resp.status();
            let headers = resp.headers().clone();
            let text = resp.text().await.map_err(map_reqwest_error)?;
            if !status.is_success() {
                return Err(map_http_error(status, &headers, &text));
            }

            let parsed: RenderLogsResponse =
                serde_json::from_str(&text).map_err(|e| ProviderError::Other {
                    message: format!("invalid render logs response: {e}"),
                })?;

            let mut entries: Vec<LogEntry> = parsed
                .logs
                .into_iter()
                .map(|l| {
                    let level_str = l
                        .labels
                        .iter()
                        .find(|lbl| lbl.name == "level")
                        .map(|lbl| lbl.value.as_str())
                        .or_else(|| l.attributes.as_ref().and_then(|a| a.level.as_deref()))
                        .unwrap_or("info");
                    let source = l
                        .labels
                        .iter()
                        .find(|lbl| lbl.name == "type")
                        .map(|lbl| lbl.value.clone())
                        .or(l.log_type)
                        .unwrap_or_else(|| log_type.to_string());
                    LogEntry {
                        event_id: Some(l.id),
                        timestamp: l.timestamp.unwrap_or_else(Utc::now),
                        level: LogLevel::from_str_loose(level_str),
                        provider_label: "render".to_string(),
                        source,
                        message: l.message,
                    }
                })
                .collect();

            entries.sort_by_key(|e| e.timestamp);
            let has_older = parsed.has_more.unwrap_or(false);
            Ok(LogPage {
                entries,
                next_cursor: parsed.next_start_time,
                has_older,
            })
        })
    }

    fn list_environment_variables<'a>(
        &'a self,
        account: &'a AccountConfig,
        service_id: &'a str,
        _environment: &'a str,
    ) -> BoxFuture<'a, Result<Vec<EnvironmentVariable>, ProviderError>> {
        Box::pin(async move {
            let token = require_token(account)?;
            let url = Url::parse(&format!("{RENDER_API_BASE}/services/{service_id}/env-vars"))
                .map_err(|e| ProviderError::Other {
                    message: e.to_string(),
                })?;
            let resp = self
                .client
                .get(url)
                .bearer_auth(token)
                .send()
                .await
                .map_err(map_reqwest_error)?;
            let status = resp.status();
            let headers = resp.headers().clone();
            let text = resp.text().await.map_err(map_reqwest_error)?;
            if !status.is_success() {
                return Err(map_http_error(status, &headers, &text));
            }
            let raw: Vec<RenderEnvironmentVariable> =
                parse_json(ProviderKind::Render, "list environment variables", &text)?;
            Ok(raw
                .into_iter()
                .map(|v| EnvironmentVariable {
                    key: v.key,
                    value: v.value.unwrap_or_default(),
                    sensitive: v.is_secret.unwrap_or(true),
                })
                .collect())
        })
    }

    fn set_environment_variable<'a>(
        &'a self,
        account: &'a AccountConfig,
        service_id: &'a str,
        _environment: &'a str,
        key: &'a str,
        value: &'a str,
    ) -> BoxFuture<'a, Result<(), ProviderError>> {
        Box::pin(async move {
            let token = require_token(account)?;
            let base = format!("{RENDER_API_BASE}/services/{service_id}/env-vars");
            let list = self
                .client
                .get(&base)
                .bearer_auth(&token)
                .send()
                .await
                .map_err(map_reqwest_error)?;
            let list_status = list.status();
            let list_headers = list.headers().clone();
            let list_text = list.text().await.map_err(map_reqwest_error)?;
            if !list_status.is_success() {
                return Err(map_http_error(list_status, &list_headers, &list_text));
            }
            let existing: Vec<RenderEnvironmentVariable> = parse_json(
                ProviderKind::Render,
                "list environment variables",
                &list_text,
            )?;
            let (method, url) = if existing.iter().any(|item| item.key == key) {
                ("update", format!("{base}/{key}"))
            } else {
                ("create", base)
            };
            let resp = if method == "update" {
                self.client
                    .put(url)
                    .bearer_auth(&token)
                    .json(&serde_json::json!({"value": value}))
                    .send()
                    .await
            } else {
                self.client
                    .post(url)
                    .bearer_auth(&token)
                    .json(&serde_json::json!({"key": key, "value": value}))
                    .send()
                    .await
            }
            .map_err(map_reqwest_error)?;
            let status = resp.status();
            if status.is_success() {
                return Ok(());
            }
            let headers = resp.headers().clone();
            let text = resp.text().await.map_err(map_reqwest_error)?;
            Err(map_http_error(status, &headers, &text))
        })
    }

    fn delete_environment_variable<'a>(
        &'a self,
        account: &'a AccountConfig,
        service_id: &'a str,
        _environment: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<(), ProviderError>> {
        Box::pin(async move {
            let token = require_token(account)?;
            let url = Url::parse(&format!(
                "{RENDER_API_BASE}/services/{service_id}/env-vars/{key}"
            ))
            .map_err(|e| ProviderError::Other {
                message: e.to_string(),
            })?;
            let resp = self
                .client
                .delete(url)
                .bearer_auth(token)
                .send()
                .await
                .map_err(map_reqwest_error)?;
            let status = resp.status();
            if status.is_success() {
                return Ok(());
            }
            let headers = resp.headers().clone();
            let text = resp.text().await.map_err(map_reqwest_error)?;
            Err(map_http_error(status, &headers, &text))
        })
    }
}

impl RenderAdapter {
    async fn cached_default_owner_id(
        &self,
        account: &AccountConfig,
        token: &str,
    ) -> Option<String> {
        let mut cache = self.owner_cache.lock().await;
        let key = owner_cache_key(account, token);
        if let Some(owner_id) = cache.get(&key) {
            return Some(owner_id.clone());
        }

        let owner_id = self.fetch_default_owner_id(token).await;
        if let Some(owner_id) = &owner_id {
            cache.insert(key, owner_id.clone());
        }
        owner_id
    }

    async fn fetch_default_owner_id(&self, token: &str) -> Option<String> {
        let url = Url::parse(&format!("{RENDER_API_BASE}/owners?limit=1")).ok()?;
        let resp = self.client.get(url).bearer_auth(token).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let items: Vec<RenderOwnerWrapper> = resp.json().await.ok()?;
        items.into_iter().next().map(|w| w.owner.id)
    }
}

fn owner_cache_key(account: &AccountConfig, token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    let fingerprint = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("{}:{fingerprint}", account.name)
}

async fn fetch_latest_render_deploy(
    client: &Client,
    token: &str,
    service_id: &str,
) -> Option<RenderDeploy> {
    let url = Url::parse(&format!(
        "{RENDER_API_BASE}/services/{service_id}/deploys?limit=1"
    ))
    .ok()?;
    let resp = client.get(url).bearer_auth(token).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let wrappers: Vec<RenderDeployWrapper> = resp.json().await.ok()?;
    wrappers.into_iter().next().map(|w| w.deploy)
}

fn normalize_render_status(raw: Option<&str>) -> DeploymentStatus {
    match raw.unwrap_or("unknown") {
        "live" => DeploymentStatus::Live,
        "build_in_progress" | "update_in_progress" | "pre_deploy_in_progress" | "created" => {
            DeploymentStatus::Building
        }
        "build_failed" | "update_failed" | "pre_deploy_failed" => DeploymentStatus::Failed,
        "canceled" => DeploymentStatus::Canceled,
        "deactivated" => DeploymentStatus::Stopped,
        other => DeploymentStatus::Unknown(other.to_string()),
    }
}

#[derive(Deserialize)]
struct RenderServiceWrapper {
    service: RenderService,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenderService {
    id: String,
    name: String,
    owner_id: Option<String>,
    environment_id: Option<String>,
    suspended: Option<String>,
    branch: Option<String>,
    updated_at: Option<DateTime<Utc>>,
    dashboard_url: Option<String>,
}

#[derive(Deserialize)]
struct RenderDeployWrapper {
    deploy: RenderDeploy,
    cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenderDeploy {
    id: String,
    status: Option<String>,
    trigger: Option<String>,
    commit: Option<RenderCommit>,
    created_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct RenderCommit {
    id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenderLogsResponse {
    #[serde(default)]
    logs: Vec<RenderLogItem>,
    has_more: Option<bool>,
    next_start_time: Option<String>,
}

#[derive(Deserialize)]
struct RenderLogItem {
    id: String,
    timestamp: Option<DateTime<Utc>>,
    #[serde(alias = "text", default)]
    message: String,
    #[serde(rename = "type")]
    log_type: Option<String>,
    #[serde(default)]
    labels: Vec<RenderLogLabel>,
    attributes: Option<RenderLogAttributes>,
}

#[derive(Deserialize)]
struct RenderLogLabel {
    name: String,
    value: String,
}

#[derive(Deserialize)]
struct RenderLogAttributes {
    level: Option<String>,
}

#[derive(Deserialize)]
struct RenderOwnerWrapper {
    owner: RenderOwner,
}

#[derive(Deserialize)]
struct RenderOwner {
    id: String,
}

#[derive(Deserialize)]
struct RenderEnvironmentVariable {
    key: String,
    value: Option<String>,
    #[serde(rename = "isSecret")]
    is_secret: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_render_logs_message_and_text_formats() {
        let json = r#"{
            "hasMore": true,
            "nextStartTime": "2026-12-07T15:00:00Z",
            "logs": [
                {
                    "id": "log_1",
                    "timestamp": "2026-12-07T15:01:00Z",
                    "message": "listening on 8080",
                    "labels": [{"name": "level", "value": "info"}, {"name": "type", "value": "app"}]
                },
                {
                    "id": "log_2",
                    "timestamp": "2026-12-07T15:02:00Z",
                    "text": "upstream timeout",
                    "type": "app",
                    "attributes": {"level": "warn"}
                }
            ]
        }"#;
        let parsed: RenderLogsResponse = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.logs.len(), 2);
        assert_eq!(parsed.logs[0].message, "listening on 8080");
        assert_eq!(parsed.logs[1].message, "upstream timeout");
        assert_eq!(
            parsed.logs[1].attributes.as_ref().unwrap().level.as_deref(),
            Some("warn")
        );
    }

    #[test]
    fn owner_cache_key_is_scoped_to_account_and_token() {
        let account = AccountConfig {
            provider: ProviderKind::Render,
            name: "render-prod".to_string(),
            token: None,
            token_env: None,
            team_id: None,
            org_slug: None,
        };
        let same_account = owner_cache_key(&account, "token-a");
        assert_eq!(same_account, owner_cache_key(&account, "token-a"));
        assert_ne!(same_account, owner_cache_key(&account, "token-b"));

        let other_account = AccountConfig {
            name: "render-staging".to_string(),
            ..account
        };
        assert_ne!(same_account, owner_cache_key(&other_account, "token-a"));
    }
}
