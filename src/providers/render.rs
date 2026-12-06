use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::Deserialize;
use url::Url;

use crate::config::AccountConfig;
use crate::domain::{
    CapabilityState, Deployment, DeploymentPage, DeploymentStatus, LogEntry, LogLevel, LogMode,
    LogPage, LogQuery, ProviderCapabilities, ProviderError, ProviderKind, ServiceSummary,
};
use crate::providers::{map_http_error, map_reqwest_error, require_token, BoxFuture, ProviderAdapter};

const RENDER_API_BASE: &str = "https://api.render.com/v1";

pub struct RenderAdapter {
    client: Client,
}

impl RenderAdapter {
    pub fn new(client: Client) -> Self {
        Self { client }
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
            let mut url = Url::parse(&format!("{RENDER_API_BASE}/services"))
                .map_err(|e| ProviderError::Other { message: e.to_string() })?;
            url.query_pairs_mut().append_pair("limit", "50");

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

            let items: Vec<RenderServiceWrapper> =
                serde_json::from_str(&text).map_err(|e| ProviderError::Other {
                    message: format!("invalid render services response: {e}"),
                })?;

            let now = Utc::now();
            let services = items
                .into_iter()
                .map(|w| {
                    let s = w.service;
                    let status = if s.suspended.as_deref() == Some("suspended") {
                        DeploymentStatus::Stopped
                    } else {
                        DeploymentStatus::Live
                    };
                    ServiceSummary {
                        id: s.id.clone(),
                        provider: ProviderKind::Render,
                        account: account.name.clone(),
                        project: s.owner_id.unwrap_or_else(|| "render".to_string()),
                        environment: s.environment_id.unwrap_or_else(|| "prod".to_string()),
                        name: s.name,
                        status,
                        raw_status: s.suspended,
                        commit_or_image: s
                            .branch
                            .unwrap_or_else(|| "-".to_string()),
                        deployment_id: None,
                        deployed_at: s.updated_at,
                        last_refresh: now,
                        dashboard_url: s
                            .dashboard_url
                            .unwrap_or_else(|| format!("https://dashboard.render.com/web/{}", s.id)),
                        stale: false,
                    }
                })
                .collect();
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
            .map_err(|e| ProviderError::Other { message: e.to_string() })?;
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
                            if s >= 0 { Some(s as u64) } else { None }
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
            let mut url = Url::parse(&format!("{RENDER_API_BASE}/logs"))
                .map_err(|e| ProviderError::Other { message: e.to_string() })?;
            let log_type = match mode {
                LogMode::Build => "build",
                LogMode::Runtime => "app",
                LogMode::Http => "request",
            };
            {
                let mut pairs = url.query_pairs_mut();
                pairs.append_pair("resource", &service.id);
                pairs.append_pair("type", log_type);
                pairs.append_pair("limit", &query.limit.to_string());
                pairs.append_pair(
                    "direction",
                    if query.is_backfill {
                        "backward"
                    } else {
                        "forward"
                    },
                );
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
                        .unwrap_or("info");
                    let source = l
                        .labels
                        .iter()
                        .find(|lbl| lbl.name == "type")
                        .map(|lbl| lbl.value.clone())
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
    message: String,
    #[serde(default)]
    labels: Vec<RenderLogLabel>,
}

#[derive(Deserialize)]
struct RenderLogLabel {
    name: String,
    value: String,
}
