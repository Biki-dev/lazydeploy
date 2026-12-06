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

const RAILWAY_GQL_URL: &str = "https://backboard.railway.app/graphql/v2";

pub struct RailwayAdapter {
    client: Client,
}

impl RailwayAdapter {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

impl ProviderAdapter for RailwayAdapter {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Railway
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
            let query = r#"
                query ListProjects {
                    projects {
                        edges {
                            node {
                                id
                                name
                                environments { edges { node { id name } } }
                                services {
                                    edges {
                                        node {
                                            id
                                            name
                                            serviceInstances {
                                                edges {
                                                    node {
                                                        environmentId
                                                        latestDeployment {
                                                            id
                                                            status
                                                            createdAt
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            "#;

            let resp = self
                .client
                .post(RAILWAY_GQL_URL)
                .bearer_auth(token)
                .json(&json!({ "query": query }))
                .send()
                .await
                .map_err(map_reqwest_error)?;
            let status = resp.status();
            let headers = resp.headers().clone();
            let text = resp.text().await.map_err(map_reqwest_error)?;
            if !status.is_success() {
                return Err(map_http_error(status, &headers, &text));
            }

            let parsed: RailwayProjectsGql =
                serde_json::from_str(&text).map_err(|e| ProviderError::Other {
                    message: format!("invalid railway projects response: {e}"),
                })?;

            let now = Utc::now();
            let mut out = Vec::new();
            let edges = parsed
                .data
                .and_then(|d| d.projects)
                .map(|p| p.edges)
                .unwrap_or_default();

            for pe in edges {
                let proj = pe.node;
                let env_map: std::collections::HashMap<String, String> = proj
                    .environments
                    .edges
                    .into_iter()
                    .map(|e| (e.node.id, e.node.name))
                    .collect();

                for se in proj.services.edges {
                    let svc = se.node;
                    for ie in svc.service_instances.edges {
                        let inst = ie.node;
                        let env_name = env_map
                            .get(&inst.environment_id)
                            .cloned()
                            .unwrap_or_else(|| inst.environment_id.clone());
                        let (st, raw, dep_id, deployed_at) = match inst.latest_deployment {
                            Some(d) => (
                                normalize_railway_status(d.status.as_deref()),
                                d.status,
                                Some(d.id),
                                d.created_at,
                            ),
                            None => (DeploymentStatus::Stopped, None, None, None),
                        };
                        out.push(ServiceSummary {
                            id: format!("{}:{}", svc.id, inst.environment_id),
                            provider: ProviderKind::Railway,
                            account: account.name.clone(),
                            project: proj.name.clone(),
                            environment: env_name,
                            name: svc.name.clone(),
                            status: st,
                            raw_status: raw,
                            commit_or_image: "-".to_string(),
                            deployment_id: dep_id,
                            deployed_at,
                            last_refresh: now,
                            dashboard_url: format!("https://railway.app/project/{}", proj.id),
                            stale: false,
                        });
                    }
                }
            }
            Ok(out)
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
            let mut parts = service.id.splitn(2, ':');
            let service_id = parts.next().unwrap_or(&service.id);
            let env_id = parts.next();

            let query = r#"
                query Deployments($input: DeploymentListInput!, $first: Int!, $after: String) {
                    deployments(input: $input, first: $first, after: $after) {
                        pageInfo { hasNextPage endCursor }
                        edges {
                            node {
                                id
                                status
                                createdAt
                                staticUrl
                            }
                        }
                    }
                }
            "#;

            let input = match env_id {
                Some(eid) => json!({ "serviceId": service_id, "environmentId": eid }),
                None => json!({ "serviceId": service_id }),
            };

            let resp = self
                .client
                .post(RAILWAY_GQL_URL)
                .bearer_auth(token)
                .json(&json!({
                    "query": query,
                    "variables": { "input": input, "first": limit, "after": cursor }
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

            let parsed: RailwayDeploymentsGql =
                serde_json::from_str(&text).map_err(|e| ProviderError::Other {
                    message: format!("invalid railway deployments response: {e}"),
                })?;

            let conn = parsed.data.and_then(|d| d.deployments);
            let (edges, has_more, next_cursor) = match conn {
                Some(c) => (
                    c.edges,
                    c.page_info.as_ref().map(|p| p.has_next_page).unwrap_or(false),
                    c.page_info.and_then(|p| p.end_cursor),
                ),
                None => (Vec::new(), false, None),
            };

            let items = edges
                .into_iter()
                .enumerate()
                .map(|(idx, edge)| {
                    let d = edge.node;
                    let st = normalize_railway_status(d.status.as_deref());
                    let is_current = service.deployment_id.as_deref() == Some(d.id.as_str())
                        || (cursor.is_none() && idx == 0 && st.is_active());
                    Deployment {
                        id: d.id,
                        provider: ProviderKind::Railway,
                        service_id: service.id.clone(),
                        raw_status: d.status,
                        status: st,
                        trigger: "push".to_string(),
                        commit_or_image: "-".to_string(),
                        duration_secs: None,
                        created_at: d.created_at.unwrap_or_else(Utc::now),
                        is_current,
                        dashboard_url: service.dashboard_url.clone(),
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
        _service: &'a ServiceSummary,
        deployment: &'a Deployment,
        mode: LogMode,
        query: &'a LogQuery,
    ) -> BoxFuture<'a, Result<LogPage, ProviderError>> {
        Box::pin(async move {
            let token = require_token(account)?;
            let field = match mode {
                LogMode::Build => "buildLogs",
                LogMode::Runtime => "deploymentLogs",
                LogMode::Http => "httpLogs",
            };

            let gql = if mode == LogMode::Http {
                format!(
                    r#"query Logs($deploymentId: String!, $limit: Int) {{
                        {field}(deploymentId: $deploymentId, limit: $limit) {{
                            timestamp
                            method
                            path
                            httpStatus
                            totalDuration
                        }}
                    }}"#
                )
            } else {
                format!(
                    r#"query Logs($deploymentId: String!, $limit: Int) {{
                        {field}(deploymentId: $deploymentId, limit: $limit) {{
                            timestamp
                            message
                            severity
                        }}
                    }}"#
                )
            };

            let resp = self
                .client
                .post(RAILWAY_GQL_URL)
                .bearer_auth(token)
                .json(&json!({
                    "query": gql,
                    "variables": { "deploymentId": deployment.id, "limit": query.limit }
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

            let val: serde_json::Value =
                serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
            let arr = val
                .get("data")
                .and_then(|d| d.get(field))
                .and_then(|a| a.as_array())
                .cloned()
                .unwrap_or_default();

            let mut entries: Vec<LogEntry> = arr
                .into_iter()
                .map(|item| {
                    let ts = item
                        .get("timestamp")
                        .and_then(|v| v.as_str())
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|dt| dt.with_timezone(&Utc))
                        .unwrap_or_else(Utc::now);

                    if mode == LogMode::Http {
                        let method = item.get("method").and_then(|v| v.as_str()).unwrap_or("GET");
                        let path = item.get("path").and_then(|v| v.as_str()).unwrap_or("/");
                        let code = item.get("httpStatus").and_then(|v| v.as_u64()).unwrap_or(200);
                        let dur = item.get("totalDuration").and_then(|v| v.as_u64()).unwrap_or(0);
                        let level = if code >= 500 {
                            LogLevel::Error
                        } else if code >= 400 {
                            LogLevel::Warn
                        } else {
                            LogLevel::Info
                        };
                        LogEntry {
                            event_id: None,
                            timestamp: ts,
                            level,
                            provider_label: "railway".to_string(),
                            source: "http".to_string(),
                            message: format!("{method} {path} {code} {dur}ms"),
                        }
                    } else {
                        let msg = item
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let sev = item
                            .get("severity")
                            .and_then(|v| v.as_str())
                            .unwrap_or("info");
                        LogEntry {
                            event_id: None,
                            timestamp: ts,
                            level: LogLevel::from_str_loose(sev),
                            provider_label: "railway".to_string(),
                            source: mode.label().to_string(),
                            message: msg,
                        }
                    }
                })
                .collect();
            entries.sort_by_key(|e| e.timestamp);
            Ok(LogPage {
                entries,
                next_cursor: None,
                has_older: false,
            })
        })
    }
}

fn normalize_railway_status(raw: Option<&str>) -> DeploymentStatus {
    match raw.unwrap_or("UNKNOWN").to_ascii_uppercase().as_str() {
        "SUCCESS" => DeploymentStatus::Live,
        "BUILDING" | "DEPLOYING" | "INITIALIZING" | "QUEUED" | "WAITING" => {
            DeploymentStatus::Building
        }
        "FAILED" | "CRASHED" => DeploymentStatus::Failed,
        "CANCELLED" | "CANCELED" => DeploymentStatus::Canceled,
        "REMOVED" | "SLEEPING" => DeploymentStatus::Stopped,
        other => DeploymentStatus::Unknown(other.to_string()),
    }
}

#[derive(Deserialize)]
struct RailwayProjectsGql {
    data: Option<RailwayProjectsData>,
}

#[derive(Deserialize)]
struct RailwayProjectsData {
    projects: Option<RailwayEdges<RailwayProjectNode>>,
}

#[derive(Deserialize)]
#[serde(bound(deserialize = "T: serde::Deserialize<'de>"))]
struct RailwayEdges<T> {
    #[serde(default)]
    edges: Vec<RailwayEdge<T>>,
}

#[derive(Deserialize)]
struct RailwayEdge<T> {
    node: T,
}

#[derive(Deserialize)]
struct RailwayProjectNode {
    id: String,
    name: String,
    environments: RailwayEdges<RailwayEnvNode>,
    services: RailwayEdges<RailwayServiceNode>,
}

#[derive(Deserialize)]
struct RailwayEnvNode {
    id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RailwayServiceNode {
    id: String,
    name: String,
    service_instances: RailwayEdges<RailwayServiceInstance>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RailwayServiceInstance {
    environment_id: String,
    latest_deployment: Option<RailwayLatestDeployment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RailwayLatestDeployment {
    id: String,
    status: Option<String>,
    created_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct RailwayDeploymentsGql {
    data: Option<RailwayDeploymentsData>,
}

#[derive(Deserialize)]
struct RailwayDeploymentsData {
    deployments: Option<RailwayDeploymentsConn>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RailwayDeploymentsConn {
    #[serde(default)]
    edges: Vec<RailwayEdge<RailwayDeploymentNode>>,
    page_info: Option<RailwayPageInfo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RailwayPageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RailwayDeploymentNode {
    id: String,
    status: Option<String>,
    created_at: Option<DateTime<Utc>>,
}
