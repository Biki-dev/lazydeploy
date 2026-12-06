use chrono::{DateTime, TimeZone, Utc};
use reqwest::Client;
use serde::Deserialize;
use url::Url;

use crate::config::AccountConfig;
use crate::domain::{
    CapabilityState, Deployment, DeploymentPage, DeploymentStatus, LogEntry, LogLevel, LogMode,
    LogPage, LogQuery, ProviderCapabilities, ProviderError, ProviderKind, ServiceSummary,
};
use crate::providers::{map_http_error, map_reqwest_error, require_token, BoxFuture, ProviderAdapter};

const VERCEL_API_BASE: &str = "https://api.vercel.com";

pub struct VercelAdapter {
    client: Client,
}

impl VercelAdapter {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

impl ProviderAdapter for VercelAdapter {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Vercel
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            build: CapabilityState::Supported,
            runtime: CapabilityState::Supported,
            http: CapabilityState::Unsupported {
                reason: "Vercel HTTP request logs require log drains",
            },
        }
    }

    fn list_services<'a>(
        &'a self,
        account: &'a AccountConfig,
    ) -> BoxFuture<'a, Result<Vec<ServiceSummary>, ProviderError>> {
        Box::pin(async move {
            let token = require_token(account)?;
            let mut url = Url::parse(&format!("{VERCEL_API_BASE}/v9/projects"))
                .map_err(|e| ProviderError::Other { message: e.to_string() })?;
            {
                let mut pairs = url.query_pairs_mut();
                pairs.append_pair("limit", "50");
                if let Some(team_id) = &account.team_id {
                    pairs.append_pair("teamId", team_id);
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

            let parsed: VercelProjectsResponse =
                serde_json::from_str(&text).map_err(|e| ProviderError::Other {
                    message: format!("invalid vercel projects response: {e}"),
                })?;

            let now = Utc::now();
            let services = parsed
                .projects
                .into_iter()
                .map(|p| {
                    let latest = p.latest_deployments.into_iter().next();
                    let (status, raw_status, commit, dep_id, deployed_at, env, url) =
                        if let Some(d) = latest {
                            let st = normalize_vercel_state(d.ready_state.as_deref());
                            let raw = d.ready_state.clone();
                            let commit = d
                                .meta
                                .as_ref()
                                .and_then(|m| m.github_commit_sha.clone())
                                .map(|s| s.chars().take(7).collect())
                                .unwrap_or_else(|| "-".to_string());
                            let ts = d.created_at.and_then(millis_to_utc);
                            let env = d.target.unwrap_or_else(|| "prod".to_string());
                            let dash = d
                                .inspector_url
                                .unwrap_or_else(|| format!("https://vercel.com/{}", p.name));
                            (st, raw, commit, Some(d.id), ts, env, dash)
                        } else {
                            (
                                DeploymentStatus::Stopped,
                                None,
                                "-".to_string(),
                                None,
                                None,
                                "prod".to_string(),
                                format!("https://vercel.com/{}", p.name),
                            )
                        };

                    ServiceSummary {
                        id: p.id,
                        provider: ProviderKind::Vercel,
                        account: account.name.clone(),
                        project: p.name.clone(),
                        environment: env,
                        name: p.name,
                        status,
                        raw_status,
                        commit_or_image: commit,
                        deployment_id: dep_id,
                        deployed_at,
                        last_refresh: now,
                        dashboard_url: url,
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
            let mut url = Url::parse(&format!("{VERCEL_API_BASE}/v6/deployments"))
                .map_err(|e| ProviderError::Other { message: e.to_string() })?;
            {
                let mut pairs = url.query_pairs_mut();
                pairs.append_pair("projectId", &service.id);
                pairs.append_pair("limit", &limit.to_string());
                if let Some(team_id) = &account.team_id {
                    pairs.append_pair("teamId", team_id);
                }
                if let Some(until) = cursor {
                    pairs.append_pair("until", until);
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

            let parsed: VercelDeploymentsResponse =
                serde_json::from_str(&text).map_err(|e| ProviderError::Other {
                    message: format!("invalid vercel deployments response: {e}"),
                })?;

            let mut items = Vec::with_capacity(parsed.deployments.len());
            for (idx, d) in parsed.deployments.into_iter().enumerate() {
                let st = normalize_vercel_state(d.state.as_deref().or(d.ready_state.as_deref()));
                let created_at = d.created.and_then(millis_to_utc).unwrap_or_else(Utc::now);
                let duration_secs = match (d.building_at, d.ready) {
                    (Some(start), Some(end)) if end >= start => Some(((end - start) / 1000) as u64),
                    _ => None,
                };
                let commit = d
                    .meta
                    .as_ref()
                    .and_then(|m| m.github_commit_sha.clone())
                    .map(|s| s.chars().take(7).collect())
                    .unwrap_or_else(|| "-".to_string());
                let trigger = d
                    .meta
                    .as_ref()
                    .and_then(|m| m.github_commit_ref.as_ref().map(|_| "push".to_string()))
                    .unwrap_or_else(|| "manual".to_string());
                let is_current = service.deployment_id.as_deref() == Some(d.uid.as_str())
                    || (cursor.is_none() && idx == 0 && st.is_active());

                items.push(Deployment {
                    id: d.uid.clone(),
                    provider: ProviderKind::Vercel,
                    service_id: service.id.clone(),
                    raw_status: d.state.or(d.ready_state),
                    status: st,
                    trigger,
                    commit_or_image: commit,
                    duration_secs,
                    created_at,
                    is_current,
                    dashboard_url: d
                        .inspector_url
                        .unwrap_or_else(|| service.dashboard_url.clone()),
                });
            }

            let next_cursor = parsed.pagination.and_then(|p| p.next.map(|n| n.to_string()));
            let has_more = next_cursor.is_some();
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
        _service: &'a ServiceSummary,
        deployment: &'a Deployment,
        mode: LogMode,
        query: &'a LogQuery,
    ) -> BoxFuture<'a, Result<LogPage, ProviderError>> {
        Box::pin(async move {
            if let Some(reason) = self.capabilities().for_mode(mode).reason() {
                return Err(ProviderError::Other {
                    message: reason.to_string(),
                });
            }
            let token = require_token(account)?;
            let mut url = Url::parse(&format!(
                "{VERCEL_API_BASE}/v3/deployments/{}/events",
                deployment.id
            ))
            .map_err(|e| ProviderError::Other { message: e.to_string() })?;
            {
                let mut pairs = url.query_pairs_mut();
                pairs.append_pair("builds", "1");
                pairs.append_pair("limit", &query.limit.to_string());
                pairs.append_pair(
                    "direction",
                    if query.is_backfill {
                        "backward"
                    } else {
                        "forward"
                    },
                );
                if let Some(team_id) = &account.team_id {
                    pairs.append_pair("teamId", team_id);
                }
                if let Some(since) = query.since {
                    pairs.append_pair("since", &since.timestamp_millis().to_string());
                }
                if let Some(until) = query.before {
                    pairs.append_pair("until", &until.timestamp_millis().to_string());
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

            let events: Vec<VercelEvent> =
                serde_json::from_str(&text).unwrap_or_default();

            let mut entries: Vec<LogEntry> = events
                .into_iter()
                .filter_map(|ev| {
                    let msg = ev
                        .payload
                        .as_ref()
                        .and_then(|p| p.text.clone())
                        .or(ev.text)?;
                    let ts = ev.created.and_then(millis_to_utc).unwrap_or_else(Utc::now);
                    let level = match ev.kind.as_deref() {
                        Some("stderr") | Some("error") => LogLevel::Error,
                        Some("warning") => LogLevel::Warn,
                        _ => LogLevel::Info,
                    };
                    Some(LogEntry {
                        event_id: ev.serial.or(ev.id),
                        timestamp: ts,
                        level,
                        provider_label: "vercel".to_string(),
                        source: mode.label().to_string(),
                        message: msg,
                    })
                })
                .collect();

            entries.sort_by_key(|e| e.timestamp);
            let has_older = entries.len() >= query.limit;
            Ok(LogPage {
                entries,
                next_cursor: None,
                has_older,
            })
        })
    }
}

fn normalize_vercel_state(raw: Option<&str>) -> DeploymentStatus {
    match raw.unwrap_or("UNKNOWN") {
        "READY" => DeploymentStatus::Live,
        "BUILDING" | "INITIALIZING" | "QUEUED" => DeploymentStatus::Building,
        "ERROR" => DeploymentStatus::Failed,
        "CANCELED" => DeploymentStatus::Canceled,
        other => DeploymentStatus::Unknown(other.to_string()),
    }
}

fn millis_to_utc(ms: i64) -> Option<DateTime<Utc>> {
    Utc.timestamp_millis_opt(ms).single()
}

#[derive(Deserialize)]
struct VercelProjectsResponse {
    #[serde(default)]
    projects: Vec<VercelProject>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VercelProject {
    id: String,
    name: String,
    #[serde(default)]
    latest_deployments: Vec<VercelLatestDeployment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VercelLatestDeployment {
    id: String,
    ready_state: Option<String>,
    created_at: Option<i64>,
    target: Option<String>,
    inspector_url: Option<String>,
    meta: Option<VercelCommitMeta>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VercelCommitMeta {
    github_commit_sha: Option<String>,
    github_commit_ref: Option<String>,
}

#[derive(Deserialize)]
struct VercelDeploymentsResponse {
    #[serde(default)]
    deployments: Vec<VercelDeploymentItem>,
    pagination: Option<VercelPagination>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VercelDeploymentItem {
    uid: String,
    state: Option<String>,
    ready_state: Option<String>,
    created: Option<i64>,
    building_at: Option<i64>,
    ready: Option<i64>,
    inspector_url: Option<String>,
    meta: Option<VercelCommitMeta>,
}

#[derive(Deserialize)]
struct VercelPagination {
    next: Option<i64>,
}

#[derive(Deserialize)]
struct VercelEvent {
    id: Option<String>,
    serial: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    created: Option<i64>,
    text: Option<String>,
    payload: Option<VercelEventPayload>,
}

#[derive(Deserialize)]
struct VercelEventPayload {
    text: Option<String>,
}
