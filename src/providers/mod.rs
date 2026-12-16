pub mod demo;
pub mod fly;
pub mod railway;
pub mod render;
pub mod vercel;

use chrono::Utc;
use reqwest::{header::HeaderMap, Client, StatusCode};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::backoff::parse_rate_limit_retry_after;
use crate::config::AccountConfig;
use crate::domain::{
    Deployment, DeploymentPage, LogMode, LogPage, LogQuery, ProviderCapabilities, ProviderError,
    ProviderKind, ServiceSummary,
};
use crate::env::EnvironmentVariable;
use crate::redact::redact_text;

#[derive(Debug, Deserialize)]
pub(crate) struct GraphQlResponse<T> {
    pub data: Option<T>,
    #[serde(default)]
    pub errors: Vec<GraphQlError>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct GraphQlError {
    pub message: String,
}

pub(crate) fn parse_json<T: DeserializeOwned>(
    provider: ProviderKind,
    operation: &str,
    body: &str,
) -> Result<T, ProviderError> {
    serde_json::from_str(body).map_err(|error| ProviderError::Other {
        message: format!(
            "{} {} response was invalid JSON: {}",
            provider.slug(),
            operation,
            error
        ),
    })
}

pub(crate) fn parse_graphql<T: DeserializeOwned>(
    provider: ProviderKind,
    operation: &str,
    body: &str,
) -> Result<T, ProviderError> {
    let response: GraphQlResponse<T> = parse_json(provider, operation, body)?;
    if !response.errors.is_empty() {
        let details = response
            .errors
            .iter()
            .map(|error| error.message.as_str())
            .take(3)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(ProviderError::Other {
            message: format!("{} {} failed: {}", provider.slug(), operation, details),
        });
    }
    response.data.ok_or_else(|| ProviderError::Other {
        message: format!("{} {} response omitted data", provider.slug(), operation),
    })
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Unified read-only adapter contract implemented by each PaaS provider.
pub trait ProviderAdapter: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn capabilities(&self) -> ProviderCapabilities;

    fn list_services<'a>(
        &'a self,
        account: &'a AccountConfig,
    ) -> BoxFuture<'a, Result<Vec<ServiceSummary>, ProviderError>>;

    fn list_deployments<'a>(
        &'a self,
        account: &'a AccountConfig,
        service: &'a ServiceSummary,
        cursor: Option<&'a str>,
        limit: usize,
    ) -> BoxFuture<'a, Result<DeploymentPage, ProviderError>>;

    fn fetch_logs<'a>(
        &'a self,
        account: &'a AccountConfig,
        service: &'a ServiceSummary,
        deployment: &'a Deployment,
        mode: LogMode,
        query: &'a LogQuery,
    ) -> BoxFuture<'a, Result<LogPage, ProviderError>>;

    fn list_environment_variables<'a>(
        &'a self,
        account: &'a AccountConfig,
        service_id: &'a str,
        environment: &'a str,
    ) -> BoxFuture<'a, Result<Vec<EnvironmentVariable>, ProviderError>> {
        let provider = self.kind().slug();
        let _ = (account, service_id, environment);
        Box::pin(async move {
            Err(ProviderError::Other {
                message: format!("{provider} environment-variable management is not supported yet"),
            })
        })
    }

    fn set_environment_variable<'a>(
        &'a self,
        account: &'a AccountConfig,
        service_id: &'a str,
        environment: &'a str,
        key: &'a str,
        value: &'a str,
    ) -> BoxFuture<'a, Result<(), ProviderError>> {
        let provider = self.kind().slug();
        let _ = (account, service_id, environment, key, value);
        Box::pin(async move {
            Err(ProviderError::Other {
                message: format!("{provider} environment-variable management is not supported yet"),
            })
        })
    }

    fn delete_environment_variable<'a>(
        &'a self,
        account: &'a AccountConfig,
        service_id: &'a str,
        environment: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<(), ProviderError>> {
        let provider = self.kind().slug();
        let _ = (account, service_id, environment, key);
        Box::pin(async move {
            Err(ProviderError::Other {
                message: format!("{provider} environment-variable management is not supported yet"),
            })
        })
    }
}

/// Registry resolving `ProviderKind` to its concrete adapter implementation.
#[derive(Clone)]
pub struct ProviderRegistry {
    adapters: HashMap<ProviderKind, Arc<dyn ProviderAdapter>>,
}

impl ProviderRegistry {
    pub fn live() -> Self {
        let client = build_http_client();
        let mut adapters: HashMap<ProviderKind, Arc<dyn ProviderAdapter>> = HashMap::new();
        adapters.insert(
            ProviderKind::Vercel,
            Arc::new(vercel::VercelAdapter::new(client.clone())),
        );
        adapters.insert(
            ProviderKind::Render,
            Arc::new(render::RenderAdapter::new(client.clone())),
        );
        adapters.insert(
            ProviderKind::Fly,
            Arc::new(fly::FlyAdapter::new(client.clone())),
        );
        adapters.insert(
            ProviderKind::Railway,
            Arc::new(railway::RailwayAdapter::new(client)),
        );
        Self { adapters }
    }

    pub fn demo() -> Self {
        let sim = Arc::new(demo::DemoState::new());
        let mut adapters: HashMap<ProviderKind, Arc<dyn ProviderAdapter>> = HashMap::new();
        for kind in ProviderKind::ALL {
            adapters.insert(kind, Arc::new(demo::DemoAdapter::new(kind, sim.clone())));
        }
        Self { adapters }
    }

    pub fn from_map(adapters: HashMap<ProviderKind, Arc<dyn ProviderAdapter>>) -> Self {
        Self { adapters }
    }

    pub fn get(&self, kind: ProviderKind) -> Option<&Arc<dyn ProviderAdapter>> {
        self.adapters.get(&kind)
    }

    pub fn capabilities(&self, kind: ProviderKind) -> ProviderCapabilities {
        self.adapters
            .get(&kind)
            .map(|a| a.capabilities())
            .unwrap_or(ProviderCapabilities {
                build: crate::domain::CapabilityState::Unsupported {
                    reason: "adapter unavailable",
                },
                runtime: crate::domain::CapabilityState::Unsupported {
                    reason: "adapter unavailable",
                },
                http: crate::domain::CapabilityState::Unsupported {
                    reason: "adapter unavailable",
                },
            })
    }
}

pub fn build_http_client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(12))
        .connect_timeout(Duration::from_secs(5))
        .user_agent("lazydeploy/0.1.0")
        .build()
        .unwrap_or_else(|_| Client::new())
}

pub fn require_token(account: &AccountConfig) -> Result<String, ProviderError> {
    account.resolve_token().ok_or_else(|| {
        let message = match &account.token_env {
            Some(env_name) => format!(
                "env var '{env_name}' is not set for {} account '{}'",
                account.provider, account.name
            ),
            None => format!(
                "missing token for {} account '{}'",
                account.provider, account.name
            ),
        };
        ProviderError::Unauthorized { message }
    })
}

pub fn map_reqwest_error(err: reqwest::Error) -> ProviderError {
    if err.is_timeout() {
        ProviderError::Timeout {
            message: err.to_string(),
        }
    } else {
        ProviderError::Network {
            message: err.to_string(),
        }
    }
}

pub fn map_http_error(status: StatusCode, headers: &HeaderMap, body: &str) -> ProviderError {
    let snippet = safe_body_snippet(body);
    if status == StatusCode::TOO_MANY_REQUESTS {
        let retry_after_secs = parse_rate_limit_retry_after(headers, Utc::now());
        return ProviderError::RateLimited {
            retry_after_secs,
            message: if snippet.is_empty() {
                "HTTP 429 Too Many Requests".to_string()
            } else {
                snippet
            },
        };
    }
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return ProviderError::Unauthorized {
            message: if snippet.is_empty() {
                format!("HTTP {}", status.as_u16())
            } else {
                snippet
            },
        };
    }
    if status == StatusCode::GATEWAY_TIMEOUT || status == StatusCode::REQUEST_TIMEOUT {
        return ProviderError::Timeout {
            message: if snippet.is_empty() {
                format!("HTTP {}", status.as_u16())
            } else {
                snippet
            },
        };
    }
    ProviderError::Http {
        status: status.as_u16(),
        message: if snippet.is_empty() {
            status.to_string()
        } else {
            snippet
        },
    }
}

fn safe_body_snippet(body: &str) -> String {
    let compact = body
        .chars()
        .filter(|character| !character.is_control() || matches!(character, '\n' | '\t'))
        .collect::<String>();
    redact_text(&compact).chars().take(160).collect()
}

#[cfg(test)]
mod tests {
    use super::{map_http_error, parse_graphql, parse_json};
    use crate::domain::ProviderKind;
    use reqwest::{header::HeaderMap, StatusCode};
    use serde::Deserialize;

    #[derive(Debug, Deserialize, PartialEq)]
    struct Payload {
        value: String,
    }

    #[test]
    fn http_error_body_is_redacted_and_bounded() {
        let body = format!("token=secret-value {}", "x".repeat(300));
        let error = map_http_error(StatusCode::BAD_REQUEST, &HeaderMap::new(), &body);
        let text = error.to_string();

        assert!(!text.contains("secret-value"));
        assert!(text.contains("[REDACTED]"));
        assert!(text.len() < 220);
    }

    #[test]
    fn malformed_json_is_reported_as_provider_error() {
        let error = parse_json::<Payload>(ProviderKind::Vercel, "fetch logs", "not-json")
            .expect_err("malformed JSON must not become an empty success");

        assert!(error
            .to_string()
            .contains("vercel fetch logs response was invalid JSON"));
    }

    #[test]
    fn graphql_errors_are_reported_even_with_http_200_payload_shape() {
        let body = r#"{
            "data": null,
            "errors": [{"message": "field is not available"}]
        }"#;

        let error = parse_graphql::<Payload>(ProviderKind::Railway, "fetch logs", body)
            .expect_err("GraphQL errors must not become an empty success");

        assert!(error.to_string().contains("railway fetch logs failed"));
        assert!(error.to_string().contains("field is not available"));
    }
}
