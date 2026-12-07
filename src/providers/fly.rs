use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::Deserialize;
use serde_json::json;

use crate::config::AccountConfig;
use crate::domain::{
    CapabilityState, Deployment, DeploymentPage, DeploymentStatus, LogEntry, LogLevel, LogMode,
    LogPage, LogQuery, ProviderCapabilities, ProviderError, ProviderKind, ServiceSummary,
};
use crate::providers::{map_http_error, map_reqwest_error, require_token, BoxFuture, ProviderAdapter};

const FLY_GQL_URL: &str = "https://api.fly.io/graphql";
const FLY_LOGS_BASE: &str = "https://api.fly.io/api/v1";

pub struct FlyAdapter {
    client: Client,
}

impl FlyAdapter {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

impl ProviderAdapter for FlyAdapter {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Fly
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            build: CapabilityState::Unsupported {
                reason: "Fly.io does not expose separate build logs via this adapter",
            },
            runtime: CapabilityState::Supported,
            http: CapabilityState::Unsupported {
                reason: "Fly.io HTTP request logs are not supported in Stage 1",
            },
        }
    }

    fn list_services<'a>(
        &'a self,
        account: &'a AccountConfig,
    ) -> BoxFuture<'a, Result<Vec<ServiceSummary>, ProviderError>> {
        Box::pin(async move {
            let token = require_token(account)?;
            let query = r#"
                query ListApps {
                    apps {
                        nodes {
                            id
                            name
                            status
                            organization { slug }
                            currentRelease {
                                id
                                version
                                status
                                createdAt
                                imageRef
                            }
                        }
                    }
                }
            "#;

            let req = apply_fly_auth(self.client.post(FLY_GQL_URL), &token)
                .json(&json!({ "query": query }));
            let resp = req
                .send()
                .await
                .map_err(map_reqwest_error)?;
            let status = resp.status();
            let headers = resp.headers().clone();
            let text = resp.text().await.map_err(map_reqwest_error)?;
            if !status.is_success() {
                return Err(map_http_error(status, &headers, &text));
            }

            let parsed: FlyAppsGqlResponse =
                serde_json::from_str(&text).map_err(|e| ProviderError::Other {
                    message: format!("invalid fly apps response: {e}"),
                })?;

            let now = Utc::now();
            let nodes = parsed
                .data
                .and_then(|d| d.apps)
                .map(|a| a.nodes)
                .unwrap_or_default();

            let services = nodes
                .into_iter()
                .map(|app| {
                    let st = normalize_fly_status(app.status.as_deref());
                    let rel = app.current_release;
                    let image = rel
                        .as_ref()
                        .and_then(|r| r.image_ref.clone())
                        .unwrap_or_else(|| "-".to_string());
                    let dep_id = rel.as_ref().map(|r| r.id.clone());
                    let deployed_at = rel.as_ref().and_then(|r| r.created_at);
                    let org = app
                        .organization
                        .map(|o| o.slug)
                        .unwrap_or_else(|| "personal".to_string());

                    ServiceSummary {
                        id: app.name.clone(),
                        provider: ProviderKind::Fly,
                        account: account.name.clone(),
                        project: org,
                        environment: "prod".to_string(),
                        name: app.name.clone(),
                        status: st,
                        raw_status: app.status,
                        commit_or_image: image,
                        deployment_id: dep_id,
                        deployed_at,
                        last_refresh: now,
                        dashboard_url: format!("https://fly.io/apps/{}", app.name),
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
            let query = r#"
                query AppReleases($name: String!, $first: Int!, $after: String) {
                    app(name: $name) {
                        releases(first: $first, after: $after) {
                            pageInfo { hasNextPage endCursor }
                            nodes {
                                id
                                version
                                status
                                reason
                                stable
                                createdAt
                                imageRef
                            }
                        }
                    }
                }
            "#;

            let resp = apply_fly_auth(self.client.post(FLY_GQL_URL), &token)
                .json(&json!({
                    "query": query,
                    "variables": {
                        "name": service.id,
                        "first": limit,
                        "after": cursor,
                    }
                }))
                .send()
                .await
                .map_err(map_reqwest_error)?;
            let status = resp.status();
            let headers = resp.headers().clone();
            let text = resp.text().await.map_err(map_reqwest_error)?;
            if !status.is_success() {
                return Err(map_http_error(status, &headers, &text));
            }

            let parsed: FlyReleasesGqlResponse =
                serde_json::from_str(&text).map_err(|e| ProviderError::Other {
                    message: format!("invalid fly releases response: {e}"),
                })?;

            let releases = parsed.data.and_then(|d| d.app).and_then(|a| a.releases);
            let (nodes, has_more, next_cursor) = match releases {
                Some(r) => (
                    r.nodes,
                    r.page_info.as_ref().map(|p| p.has_next_page).unwrap_or(false),
                    r.page_info.and_then(|p| p.end_cursor),
                ),
                None => (Vec::new(), false, None),
            };

            let items = nodes
                .into_iter()
                .enumerate()
                .map(|(idx, r)| {
                    let st = normalize_fly_status(r.status.as_deref());
                    let is_current = service.deployment_id.as_deref() == Some(r.id.as_str())
                        || (cursor.is_none() && idx == 0 && st.is_active());
                    Deployment {
                        id: format!("v{}", r.version),
                        provider: ProviderKind::Fly,
                        service_id: service.id.clone(),
                        raw_status: r.status,
                        status: st,
                        trigger: r.reason.unwrap_or_else(|| "release".to_string()),
                        commit_or_image: r.image_ref.unwrap_or_else(|| format!("v{}", r.version)),
                        duration_secs: None,
                        created_at: r.created_at.unwrap_or_else(Utc::now),
                        is_current,
                        dashboard_url: format!("https://fly.io/apps/{}/releases", service.id),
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
            if let Some(reason) = self.capabilities().for_mode(mode).reason() {
                return Err(ProviderError::Other {
                    message: reason.to_string(),
                });
            }
            let token = require_token(account)?;
            let mut url = url::Url::parse(&format!(
                "{FLY_LOGS_BASE}/apps/{}/logs",
                service.id
            ))
            .map_err(|e| ProviderError::Other { message: e.to_string() })?;
            if let Some(next) = &query.cursor {
                url.query_pairs_mut().append_pair("next_token", next);
            }

            let resp = apply_fly_auth(self.client.get(url), &token)
                .send()
                .await
                .map_err(map_reqwest_error)?;
            let status = resp.status();
            let headers = resp.headers().clone();
            let text = resp.text().await.map_err(map_reqwest_error)?;
            if !status.is_success() {
                return Err(map_http_error(status, &headers, &text));
            }

            let parsed: FlyLogsResponse = serde_json::from_str(&text).unwrap_or_default();
            let mut entries: Vec<LogEntry> = parsed
                .data
                .into_iter()
                .filter_map(|item| {
                    let attrs = item.attributes.as_ref();
                    let message = item
                        .message
                        .or_else(|| attrs.and_then(|a| a.message.clone()))?;
                    let timestamp = item
                        .timestamp
                        .or_else(|| attrs.and_then(|a| a.timestamp))
                        .unwrap_or_else(Utc::now);
                    let level = attrs
                        .and_then(|a| a.level.as_deref())
                        .map(LogLevel::from_str_loose)
                        .unwrap_or(LogLevel::Info);
                    let source = attrs
                        .and_then(|a| a.region.clone())
                        .unwrap_or_else(|| "machine".to_string());
                    Some(LogEntry {
                        event_id: item.id,
                        timestamp,
                        level,
                        provider_label: "fly".to_string(),
                        source,
                        message,
                    })
                })
                .collect();
            entries.sort_by_key(|e| e.timestamp);
            let next_cursor = parsed.meta.and_then(|m| m.next_token);
            let has_older = next_cursor.is_some();
            Ok(LogPage {
                entries,
                next_cursor,
                has_older,
            })
        })
    }
}

fn apply_fly_auth(req: reqwest::RequestBuilder, token: &str) -> reqwest::RequestBuilder {
    let trimmed = token.trim();
    if trimmed.starts_with("FlyV1 ") {
        req.header("Authorization", trimmed)
    } else {
        req.bearer_auth(trimmed)
    }
}

fn normalize_fly_status(raw: Option<&str>) -> DeploymentStatus {
    match raw.unwrap_or("unknown").to_ascii_lowercase().as_str() {
        "deployed" | "running" | "complete" | "succeeded" => DeploymentStatus::Live,
        "pending" | "in_progress" | "deploying" => DeploymentStatus::Building,
        "failed" | "error" => DeploymentStatus::Failed,
        "canceled" | "cancelled" => DeploymentStatus::Canceled,
        "suspended" | "stopped" => DeploymentStatus::Stopped,
        other => DeploymentStatus::Unknown(other.to_string()),
    }
}

#[derive(Deserialize)]
struct FlyAppsGqlResponse {
    data: Option<FlyAppsData>,
}

#[derive(Deserialize)]
struct FlyAppsData {
    apps: Option<FlyAppsNodes>,
}

#[derive(Deserialize)]
struct FlyAppsNodes {
    #[serde(default)]
    nodes: Vec<FlyAppNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FlyAppNode {
    name: String,
    status: Option<String>,
    organization: Option<FlyOrg>,
    current_release: Option<FlyRelease>,
}

#[derive(Deserialize)]
struct FlyOrg {
    slug: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FlyRelease {
    id: String,
    version: u64,
    status: Option<String>,
    reason: Option<String>,
    created_at: Option<DateTime<Utc>>,
    image_ref: Option<String>,
}

#[derive(Deserialize)]
struct FlyReleasesGqlResponse {
    data: Option<FlyReleasesData>,
}

#[derive(Deserialize)]
struct FlyReleasesData {
    app: Option<FlyAppReleases>,
}

#[derive(Deserialize)]
struct FlyAppReleases {
    releases: Option<FlyReleasesConn>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FlyReleasesConn {
    #[serde(default)]
    nodes: Vec<FlyRelease>,
    page_info: Option<FlyPageInfo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FlyPageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize, Default)]
struct FlyLogsResponse {
    #[serde(default)]
    data: Vec<FlyLogItem>,
    meta: Option<FlyLogMeta>,
}

#[derive(Deserialize)]
struct FlyLogItem {
    id: Option<String>,
    timestamp: Option<DateTime<Utc>>,
    message: Option<String>,
    attributes: Option<FlyLogAttrs>,
}

#[derive(Deserialize)]
struct FlyLogAttrs {
    timestamp: Option<DateTime<Utc>>,
    message: Option<String>,
    level: Option<String>,
    region: Option<String>,
}

#[derive(Deserialize)]
struct FlyLogMeta {
    next_token: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fly_json_api_logs() {
        let json = r#"{
            "data": [
                {
                    "id": "log_1",
                    "type": "logs",
                    "attributes": {
                        "timestamp": "2026-12-07T16:00:00Z",
                        "message": "listening on [::]:8080",
                        "level": "info",
                        "region": "iad"
                    }
                }
            ],
            "meta": {
                "next_token": "1796659200000000000"
            }
        }"#;
        let parsed: FlyLogsResponse = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.data.len(), 1);
        assert_eq!(
            parsed.data[0].attributes.as_ref().unwrap().message.as_deref(),
            Some("listening on [::]:8080")
        );
        assert_eq!(
            parsed.meta.as_ref().unwrap().next_token.as_deref(),
            Some("1796659200000000000")
        );
    }
}
