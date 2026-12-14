use chrono::{DateTime, TimeZone, Utc};
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashMap;
use url::Url;

use crate::config::AccountConfig;
use crate::domain::{
    CapabilityState, Deployment, DeploymentPage, DeploymentStatus, LogEntry, LogLevel, LogMode,
    LogPage, LogQuery, ProviderCapabilities, ProviderError, ProviderKind, ServiceSummary,
};
use crate::providers::{
    map_http_error, map_reqwest_error, parse_json, require_token, BoxFuture, ProviderAdapter,
};

const VERCEL_API_BASE: &str = "https://api.vercel.com";

pub struct VercelAdapter {
    client: Client,
}

impl VercelAdapter {
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    async fn fetch_team_slugs(&self, token: &str) -> HashMap<String, String> {
        let Ok(url) = Url::parse(&format!("{VERCEL_API_BASE}/v2/teams?limit=100")) else {
            return HashMap::new();
        };
        let Ok(resp) = self.client.get(url).bearer_auth(token).send().await else {
            return HashMap::new();
        };
        if !resp.status().is_success() {
            return HashMap::new();
        }
        let Ok(parsed) = resp.json::<VercelTeamsResponse>().await else {
            return HashMap::new();
        };
        parsed.teams.into_iter().map(|t| (t.id, t.slug)).collect()
    }

    async fn fetch_user_scope(&self, token: &str) -> (Option<String>, Option<String>) {
        let Ok(url) = Url::parse(&format!("{VERCEL_API_BASE}/v2/user")) else {
            return (None, None);
        };
        let Ok(resp) = self.client.get(url).bearer_auth(token).send().await else {
            return (None, None);
        };
        if !resp.status().is_success() {
            return (None, None);
        }
        let Ok(parsed) = resp.json::<VercelUserResponse>().await else {
            return (None, None);
        };
        (parsed.user.username, parsed.user.default_team_id)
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
            let mut url = Url::parse(&format!("{VERCEL_API_BASE}/v9/projects")).map_err(|e| {
                ProviderError::Other {
                    message: e.to_string(),
                }
            })?;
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

            let parsed: VercelProjectsResponse =
                serde_json::from_str(&text).map_err(|e| ProviderError::Other {
                    message: format!("invalid vercel projects response: {e}"),
                })?;

            let (team_slugs, (username, default_team_id)) = if parsed.projects.is_empty() {
                (HashMap::new(), (None, None))
            } else {
                let c1 = self.client.clone();
                let t1 = token.clone();
                let teams_fut =
                    tokio::spawn(async move { VercelAdapter::new(c1).fetch_team_slugs(&t1).await });
                let c2 = self.client.clone();
                let t2 = token.clone();
                let user_fut =
                    tokio::spawn(async move { VercelAdapter::new(c2).fetch_user_scope(&t2).await });
                let teams = teams_fut.await.unwrap_or_default();
                let user = user_fut.await.unwrap_or((None, None));
                (teams, user)
            };

            let now = Utc::now();
            let services = parsed
                .projects
                .into_iter()
                .map(|p| {
                    let latest = p.latest_deployments.first();
                    let inspector_url = latest.and_then(|d| d.inspector_url.as_deref());
                    let dash = resolve_project_dashboard_url(
                        &p.name,
                        p.account_id.as_deref(),
                        account.team_id.as_deref(),
                        &team_slugs,
                        username.as_deref(),
                        default_team_id.as_deref(),
                        inspector_url,
                    );

                    let latest = p.latest_deployments.into_iter().next();
                    let (status, raw_status, commit, dep_id, deployed_at, env) =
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
                            (st, raw, commit, Some(d.id), ts, env)
                        } else {
                            (
                                DeploymentStatus::Stopped,
                                None,
                                "-".to_string(),
                                None,
                                None,
                                "prod".to_string(),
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
                        dashboard_url: dash,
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
            let mut url =
                Url::parse(&format!("{VERCEL_API_BASE}/v6/deployments")).map_err(|e| {
                    ProviderError::Other {
                        message: e.to_string(),
                    }
                })?;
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

            let next_cursor = parsed
                .pagination
                .and_then(|p| p.next.map(|n| n.to_string()));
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
            .map_err(|e| ProviderError::Other {
                message: e.to_string(),
            })?;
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

            let events: Vec<VercelEvent> = parse_json(ProviderKind::Vercel, "fetch logs", &text)?;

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

fn resolve_project_dashboard_url(
    project_name: &str,
    project_account_id: Option<&str>,
    configured_team_id: Option<&str>,
    team_slugs: &HashMap<String, String>,
    username: Option<&str>,
    default_team_id: Option<&str>,
    inspector_url: Option<&str>,
) -> String {
    let scope = project_account_id
        .and_then(|id| team_slugs.get(id).cloned())
        .or_else(|| configured_team_id.and_then(|id| team_slugs.get(id).cloned()))
        .or_else(|| {
            let is_team_owner = project_account_id
                .map(|id| id.starts_with("team_"))
                .unwrap_or(false);
            if !is_team_owner {
                username.map(ToOwned::to_owned)
            } else {
                None
            }
        })
        .or_else(|| default_team_id.and_then(|id| team_slugs.get(id).cloned()))
        .or_else(|| inspector_url.and_then(extract_vercel_scope))
        .or_else(|| username.map(ToOwned::to_owned));

    match scope {
        Some(s) if !s.is_empty() => format!("https://vercel.com/{s}/{project_name}"),
        _ => format!("https://vercel.com/{project_name}"),
    }
}

fn extract_vercel_scope(url_str: &str) -> Option<String> {
    let parsed = Url::parse(url_str).ok()?;
    let mut segments = parsed.path_segments()?;
    let first = segments.next()?.trim();
    if first.is_empty() {
        None
    } else {
        Some(first.to_string())
    }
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
    account_id: Option<String>,
    #[serde(default)]
    latest_deployments: Vec<VercelLatestDeployment>,
}

#[derive(Deserialize)]
struct VercelTeamsResponse {
    #[serde(default)]
    teams: Vec<VercelTeam>,
}

#[derive(Deserialize)]
struct VercelTeam {
    id: String,
    slug: String,
}

#[derive(Deserialize)]
struct VercelUserResponse {
    user: VercelUser,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VercelUser {
    username: Option<String>,
    default_team_id: Option<String>,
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
