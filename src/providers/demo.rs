use chrono::{DateTime, Duration, Utc};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::config::AccountConfig;
use crate::domain::{
    CapabilityState, Deployment, DeploymentPage, DeploymentStatus, LogEntry, LogLevel, LogMode,
    LogPage, LogQuery, ProviderCapabilities, ProviderError, ProviderKind, ServiceSummary,
};
use crate::env::EnvironmentVariable;
use crate::providers::{BoxFuture, ProviderAdapter};

pub fn demo_accounts() -> Vec<AccountConfig> {
    vec![
        AccountConfig {
            provider: ProviderKind::Render,
            name: "acme-prod".to_string(),
            token: Some("demo".to_string()),
            token_env: None,
            team_id: None,
            org_slug: None,
        },
        AccountConfig {
            provider: ProviderKind::Vercel,
            name: "personal".to_string(),
            token: Some("demo".to_string()),
            token_env: None,
            team_id: None,
            org_slug: None,
        },
        AccountConfig {
            provider: ProviderKind::Fly,
            name: "acme-edge".to_string(),
            token: Some("demo".to_string()),
            token_env: None,
            team_id: None,
            org_slug: Some("acme".to_string()),
        },
        AccountConfig {
            provider: ProviderKind::Railway,
            name: "acme-core".to_string(),
            token: Some("demo".to_string()),
            token_env: None,
            team_id: None,
            org_slug: None,
        },
    ]
}

#[derive(Debug, Default)]
pub struct DemoState {
    poll_ticks: Mutex<HashMap<String, usize>>,
}

impl DemoState {
    pub fn new() -> Self {
        Self::default()
    }

    fn next_tick(&self, key: &str) -> usize {
        let mut guard = self.poll_ticks.lock().expect("demo mutex poisoned");
        let counter = guard.entry(key.to_string()).or_insert(0);
        let current = *counter;
        *counter += 1;
        current
    }

    fn current_tick(&self, key: &str) -> usize {
        let guard = self.poll_ticks.lock().expect("demo mutex poisoned");
        *guard.get(key).unwrap_or(&0)
    }
}

pub struct DemoAdapter {
    kind: ProviderKind,
    state: Arc<DemoState>,
}

impl DemoAdapter {
    pub fn new(kind: ProviderKind, state: Arc<DemoState>) -> Self {
        Self { kind, state }
    }
}

impl ProviderAdapter for DemoAdapter {
    fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn capabilities(&self) -> ProviderCapabilities {
        capabilities_for(self.kind)
    }

    fn list_services<'a>(
        &'a self,
        account: &'a AccountConfig,
    ) -> BoxFuture<'a, Result<Vec<ServiceSummary>, ProviderError>> {
        Box::pin(async move {
            let now = Utc::now();
            Ok(build_demo_services(self.kind, &account.name, now))
        })
    }

    fn list_deployments<'a>(
        &'a self,
        _account: &'a AccountConfig,
        service: &'a ServiceSummary,
        cursor: Option<&'a str>,
        limit: usize,
    ) -> BoxFuture<'a, Result<DeploymentPage, ProviderError>> {
        Box::pin(async move {
            let now = Utc::now();
            let ticks = self.state.current_tick(&format!("build:{}", service.id));
            let all = build_demo_deployments(self.kind, &service.id, now, ticks >= 3);
            let offset = cursor.and_then(|c| c.parse::<usize>().ok()).unwrap_or(0);
            let end = (offset + limit).min(all.len());
            let items = all[offset..end].to_vec();
            let has_more = end < all.len();
            let next_cursor = if has_more {
                Some(end.to_string())
            } else {
                None
            };
            Ok(DeploymentPage {
                items,
                next_cursor,
                has_more,
            })
        })
    }

    fn fetch_logs<'a>(
        &'a self,
        _account: &'a AccountConfig,
        service: &'a ServiceSummary,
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

            let now = Utc::now();
            let prefix = format!("{}:{}", service.id, deployment.id);

            if query.is_backfill {
                let page_idx = query
                    .cursor
                    .as_deref()
                    .and_then(|c| c.parse::<usize>().ok())
                    .unwrap_or(0);
                if page_idx >= 2 {
                    return Ok(LogPage {
                        entries: Vec::new(),
                        next_cursor: None,
                        has_older: false,
                    });
                }
                let base_time = query.before.unwrap_or(now) - Duration::seconds(60);
                let mut entries = Vec::with_capacity(query.limit);
                for i in 0..query.limit {
                    let offset = (query.limit - i) as i64;
                    let seq = page_idx * query.limit + i + 1;
                    let ts = base_time - Duration::seconds(offset);
                    entries.push(LogEntry {
                        event_id: Some(format!("{prefix}-backfill-{page_idx}-{seq}")),
                        timestamp: ts,
                        level: if i % 11 == 0 {
                            LogLevel::Warn
                        } else {
                            LogLevel::Info
                        },
                        provider_label: self.kind.slug().to_string(),
                        source: mode_source(mode),
                        message: format!(
                            "historical {} line #{seq} worker-pool={} latency={}ms",
                            mode.label(),
                            (seq % 4) + 1,
                            18 + (seq % 37)
                        ),
                    });
                }
                return Ok(LogPage {
                    entries,
                    next_cursor: Some((page_idx + 1).to_string()),
                    has_older: page_idx + 1 < 2,
                });
            }

            // Initial or live poll
            if deployment.status.never_went_live() && mode != LogMode::Build {
                return Ok(LogPage {
                    entries: Vec::new(),
                    next_cursor: None,
                    has_older: false,
                });
            }

            if deployment.status.is_building() {
                let tick = self.state.next_tick(&format!("build:{}", service.id));
                let step = (tick + 12).min(22);
                let entries = if query.since.is_none() {
                    (12..=step)
                        .map(|n| LogEntry {
                            event_id: Some(format!("{prefix}-bld-{n}")),
                            timestamp: now - Duration::seconds((22 - n) as i64 * 2),
                            level: LogLevel::Info,
                            provider_label: self.kind.slug().to_string(),
                            source: "build".to_string(),
                            message: format!("resolving dependency {n}/22"),
                        })
                        .collect()
                } else if step <= 22 {
                    vec![LogEntry {
                        event_id: Some(format!("{prefix}-bld-{step}")),
                        timestamp: now,
                        level: LogLevel::Info,
                        provider_label: self.kind.slug().to_string(),
                        source: "build".to_string(),
                        message: if step == 22 {
                            "build finished · compiled in 16.2s".to_string()
                        } else {
                            format!("compiling module {step}/22")
                        },
                    }]
                } else {
                    Vec::new()
                };
                return Ok(LogPage {
                    entries,
                    next_cursor: Some("0".to_string()),
                    has_older: true,
                });
            }

            // Failed build logs end with errors
            if matches!(deployment.status, DeploymentStatus::Failed) && mode == LogMode::Build {
                let entries = vec![
                    LogEntry {
                        event_id: Some(format!("{prefix}-fail-1")),
                        timestamp: deployment.created_at + Duration::seconds(10),
                        level: LogLevel::Info,
                        provider_label: self.kind.slug().to_string(),
                        source: "build".to_string(),
                        message: "installing dependencies (lockfile verified)".to_string(),
                    },
                    LogEntry {
                        event_id: Some(format!("{prefix}-fail-2")),
                        timestamp: deployment.created_at + Duration::seconds(24),
                        level: LogLevel::Warn,
                        provider_label: self.kind.slug().to_string(),
                        source: "build".to_string(),
                        message: "deprecated engine field in package.json".to_string(),
                    },
                    LogEntry {
                        event_id: Some(format!("{prefix}-fail-3")),
                        timestamp: deployment.created_at + Duration::seconds(41),
                        level: LogLevel::Error,
                        provider_label: self.kind.slug().to_string(),
                        source: "build".to_string(),
                        message: "error[E0308]: mismatched types in src/billing.rs:142".to_string(),
                    },
                ];
                return Ok(LogPage {
                    entries,
                    next_cursor: None,
                    has_older: false,
                });
            }

            let tick = if deployment.is_current && deployment.status.is_live() {
                self.state
                    .next_tick(&format!("live:{prefix}:{}", mode.label()))
            } else {
                0
            };

            if query.since.is_none() {
                let mut entries = seed_logs(self.kind, &prefix, mode, deployment.created_at);
                if deployment.is_current && deployment.status.is_live() {
                    entries.push(live_tick_entry(self.kind, &prefix, mode, tick, now));
                }
                return Ok(LogPage {
                    entries,
                    next_cursor: Some("0".to_string()),
                    has_older: true,
                });
            }

            // Incremental live poll for active current deployment
            if deployment.is_current && deployment.status.is_live() {
                let entry = live_tick_entry(self.kind, &prefix, mode, tick, now);
                Ok(LogPage {
                    entries: vec![entry],
                    next_cursor: Some("0".to_string()),
                    has_older: true,
                })
            } else {
                Ok(LogPage {
                    entries: Vec::new(),
                    next_cursor: None,
                    has_older: false,
                })
            }
        })
    }

    fn list_environment_variables<'a>(
        &'a self,
        _account: &'a AccountConfig,
        _service_id: &'a str,
        environment: &'a str,
    ) -> BoxFuture<'a, Result<Vec<EnvironmentVariable>, ProviderError>> {
        Box::pin(async move {
            Ok(vec![
                EnvironmentVariable {
                    key: "APP_ENV".to_string(),
                    value: environment.to_string(),
                    sensitive: false,
                },
                EnvironmentVariable {
                    key: "DEMO_TOKEN".to_string(),
                    value: "demo-token-value".to_string(),
                    sensitive: true,
                },
            ])
        })
    }
}

pub fn capabilities_for(kind: ProviderKind) -> ProviderCapabilities {
    match kind {
        ProviderKind::Render => ProviderCapabilities {
            build: CapabilityState::Supported,
            runtime: CapabilityState::Supported,
            http: CapabilityState::Supported,
        },
        ProviderKind::Railway => ProviderCapabilities {
            build: CapabilityState::Supported,
            runtime: CapabilityState::Supported,
            http: CapabilityState::Supported,
        },
        ProviderKind::Fly => ProviderCapabilities {
            build: CapabilityState::Unsupported {
                reason: "Fly.io does not expose separate build logs via this adapter",
            },
            runtime: CapabilityState::Supported,
            http: CapabilityState::Unsupported {
                reason: "Fly.io HTTP request logs are not supported in Stage 1",
            },
        },
        ProviderKind::Vercel => ProviderCapabilities {
            build: CapabilityState::Supported,
            runtime: CapabilityState::Supported,
            http: CapabilityState::Unsupported {
                reason: "Vercel HTTP request logs require log drains",
            },
        },
    }
}

fn mode_source(mode: LogMode) -> String {
    match mode {
        LogMode::Build => "build".to_string(),
        LogMode::Runtime => "app".to_string(),
        LogMode::Http => "edge".to_string(),
    }
}

fn live_tick_entry(
    kind: ProviderKind,
    prefix: &str,
    mode: LogMode,
    tick: usize,
    now: DateTime<Utc>,
) -> LogEntry {
    let (level, msg) = match (mode, tick % 6) {
        (LogMode::Http, 2) => (
            LogLevel::Warn,
            format!(
                "POST /v1/checkout 502 upstream timeout ({}ms)",
                1200 + tick * 7
            ),
        ),
        (LogMode::Http, 4) => (
            LogLevel::Error,
            format!("GET /v1/webhooks 500 error handling stripe event #{tick}"),
        ),
        (LogMode::Http, _) => (
            LogLevel::Info,
            format!("GET /v1/health 200 ok ({}ms)", 14 + (tick % 19)),
        ),
        (_, 3) => (
            LogLevel::Warn,
            format!("retrying payment provider (attempt {}/5)", (tick % 4) + 1),
        ),
        (_, 5) => (
            LogLevel::Error,
            format!(
                "connection reset by peer: redis:6379 (job #{})",
                4800 + tick
            ),
        ),
        _ => (
            LogLevel::Info,
            format!("job #{} handled in {}ms", 4820 + tick, 24 + (tick % 35)),
        ),
    };
    LogEntry {
        event_id: Some(format!("{prefix}-live-{}-{tick}", mode.label())),
        timestamp: now,
        level,
        provider_label: kind.slug().to_string(),
        source: mode_source(mode),
        message: msg,
    }
}

fn seed_logs(
    kind: ProviderKind,
    prefix: &str,
    mode: LogMode,
    base: DateTime<Utc>,
) -> Vec<LogEntry> {
    let provider_label = kind.slug().to_string();
    let source = mode_source(mode);
    let messages: Vec<(LogLevel, &str)> = match mode {
        LogMode::Build => vec![
            (LogLevel::Info, "cloning repository at commit 7c2e8f1"),
            (LogLevel::Info, "restoring dependency cache (142 MB)"),
            (LogLevel::Info, "cargo build --release --locked"),
            (LogLevel::Warn, "unused feature flag `legacy-metrics`"),
            (LogLevel::Info, "compiled 188 crates in 47.3s"),
            (LogLevel::Info, "artifact digest sha256:9f84b2c1 uploaded"),
            (LogLevel::Info, "build finished cleanly"),
        ],
        LogMode::Runtime => vec![
            (LogLevel::Info, "booting service process on 0.0.0.0:8080"),
            (
                LogLevel::Info,
                "connected to postgres primary pool (max=16)",
            ),
            (LogLevel::Info, "listening for incoming requests"),
            (LogLevel::Info, "job #4818 handled in 19ms"),
            (LogLevel::Info, "job #4819 handled in 31ms"),
            (LogLevel::Warn, "retrying payment provider (attempt 2/5)"),
            (LogLevel::Info, "job #4820 handled in 27ms"),
            (LogLevel::Error, "connection reset by peer: redis:6379"),
            (LogLevel::Info, "redis pool reconnected in 8ms"),
            (LogLevel::Info, "job #4821 handled in 41ms"),
            (
                LogLevel::Warn,
                "slow query detected (212ms) on invoices_idx",
            ),
            (LogLevel::Info, "healthcheck passed (200 ok)"),
        ],
        LogMode::Http => vec![
            (LogLevel::Info, "GET /healthz 200 4ms"),
            (LogLevel::Info, "GET /api/projects 200 38ms"),
            (
                LogLevel::Warn,
                "POST /api/checkout 502 upstream timeout 1420ms",
            ),
            (LogLevel::Info, "POST /api/checkout 200 91ms"),
            (
                LogLevel::Error,
                "GET /api/billing/sync 500 error in handler",
            ),
            (LogLevel::Info, "GET /api/services 200 22ms"),
        ],
    };

    messages
        .into_iter()
        .enumerate()
        .map(|(i, (level, msg))| LogEntry {
            event_id: Some(format!("{prefix}-seed-{}-{i}", mode.label())),
            timestamp: base + Duration::seconds((i as i64) * 3),
            level,
            provider_label: provider_label.clone(),
            source: source.clone(),
            message: msg.to_string(),
        })
        .collect()
}

fn build_demo_services(
    kind: ProviderKind,
    account: &str,
    now: DateTime<Utc>,
) -> Vec<ServiceSummary> {
    match kind {
        ProviderKind::Render => vec![
            ServiceSummary {
                id: "srv-render-api".to_string(),
                provider: ProviderKind::Render,
                account: account.to_string(),
                project: "core-platform".to_string(),
                environment: "prod".to_string(),
                name: "api".to_string(),
                status: DeploymentStatus::Live,
                raw_status: Some("live".to_string()),
                commit_or_image: "7c2e8f1".to_string(),
                deployment_id: Some("dep-7c2e8f1x".to_string()),
                deployed_at: Some(now - Duration::minutes(2)),
                last_refresh: now,
                dashboard_url: "https://dashboard.render.com/web/srv-render-api".to_string(),
                stale: false,
            },
            ServiceSummary {
                id: "srv-render-cron".to_string(),
                provider: ProviderKind::Render,
                account: account.to_string(),
                project: "core-platform".to_string(),
                environment: "staging".to_string(),
                name: "nightly-reconcile".to_string(),
                status: DeploymentStatus::Live,
                raw_status: Some("live".to_string()),
                commit_or_image: "a91f4d0".to_string(),
                deployment_id: Some("dep-a91f4d0x".to_string()),
                deployed_at: Some(now - Duration::hours(3)),
                last_refresh: now,
                dashboard_url: "https://dashboard.render.com/cron/srv-render-cron".to_string(),
                stale: false,
            },
        ],
        ProviderKind::Vercel => vec![
            ServiceSummary {
                id: "prj-vercel-web".to_string(),
                provider: ProviderKind::Vercel,
                account: account.to_string(),
                project: "storefront".to_string(),
                environment: "prod".to_string(),
                name: "web".to_string(),
                status: DeploymentStatus::Live,
                raw_status: Some("READY".to_string()),
                commit_or_image: "7c2e8f1".to_string(),
                deployment_id: Some("dpl_7c2e8f1x".to_string()),
                deployed_at: Some(now - Duration::seconds(20)),
                last_refresh: now,
                dashboard_url: "https://vercel.com/personal/web".to_string(),
                stale: false,
            },
            ServiceSummary {
                id: "prj-vercel-docs".to_string(),
                provider: ProviderKind::Vercel,
                account: account.to_string(),
                project: "storefront".to_string(),
                environment: "preview".to_string(),
                name: "docs".to_string(),
                status: DeploymentStatus::Building,
                raw_status: Some("BUILDING".to_string()),
                commit_or_image: "9e44b12".to_string(),
                deployment_id: Some("dpl_9e44b12x".to_string()),
                deployed_at: Some(now - Duration::seconds(35)),
                last_refresh: now,
                dashboard_url: "https://vercel.com/personal/docs".to_string(),
                stale: false,
            },
        ],
        ProviderKind::Fly => vec![
            ServiceSummary {
                id: "fly-worker-prod".to_string(),
                provider: ProviderKind::Fly,
                account: account.to_string(),
                project: "acme-edge".to_string(),
                environment: "prod".to_string(),
                name: "worker".to_string(),
                status: DeploymentStatus::Live,
                raw_status: Some("deployed".to_string()),
                commit_or_image: "registry.fly.io/worker:v42".to_string(),
                deployment_id: Some("rel_v42".to_string()),
                deployed_at: Some(now - Duration::minutes(18)),
                last_refresh: now,
                dashboard_url: "https://fly.io/apps/worker".to_string(),
                stale: false,
            },
            ServiceSummary {
                id: "fly-ws-staging".to_string(),
                provider: ProviderKind::Fly,
                account: account.to_string(),
                project: "acme-edge".to_string(),
                environment: "staging".to_string(),
                name: "ws-gateway".to_string(),
                status: DeploymentStatus::Failed,
                raw_status: Some("failed".to_string()),
                commit_or_image: "registry.fly.io/ws:v19".to_string(),
                deployment_id: Some("rel_v19".to_string()),
                deployed_at: Some(now - Duration::hours(5)),
                last_refresh: now,
                dashboard_url: "https://fly.io/apps/ws-gateway".to_string(),
                stale: false,
            },
        ],
        ProviderKind::Railway => vec![
            ServiceSummary {
                id: "rw-billing-prod".to_string(),
                provider: ProviderKind::Railway,
                account: account.to_string(),
                project: "acme-core".to_string(),
                environment: "prod".to_string(),
                name: "billing".to_string(),
                status: DeploymentStatus::Live,
                raw_status: Some("SUCCESS".to_string()),
                commit_or_image: "f318c0a".to_string(),
                deployment_id: Some("dep-rw-f318c0a".to_string()),
                deployed_at: Some(now - Duration::minutes(47)),
                last_refresh: now,
                dashboard_url: "https://railway.app/project/acme-core".to_string(),
                stale: false,
            },
            ServiceSummary {
                id: "rw-search-staging".to_string(),
                provider: ProviderKind::Railway,
                account: account.to_string(),
                project: "acme-core".to_string(),
                environment: "staging".to_string(),
                name: "search-indexer".to_string(),
                status: DeploymentStatus::Unknown("SLEEPING".to_string()),
                raw_status: Some("SLEEPING".to_string()),
                commit_or_image: "b82d1e4".to_string(),
                deployment_id: Some("dep-rw-b82d1e4".to_string()),
                deployed_at: Some(now - Duration::days(1)),
                last_refresh: now,
                dashboard_url: "https://railway.app/project/acme-core".to_string(),
                stale: false,
            },
        ],
    }
}

fn build_demo_deployments(
    kind: ProviderKind,
    service_id: &str,
    now: DateTime<Utc>,
    promote_building: bool,
) -> Vec<Deployment> {
    let prefix = match kind {
        ProviderKind::Vercel => "dpl",
        ProviderKind::Fly => "rel",
        _ => "dep",
    };
    let is_building_service = service_id.contains("docs") && !promote_building;
    let first_status = if is_building_service {
        DeploymentStatus::Building
    } else if service_id.contains("ws-staging") {
        DeploymentStatus::Failed
    } else {
        DeploymentStatus::Live
    };

    let rows = vec![
        (
            format!("{prefix}_7c2e8f1x"),
            first_status.clone(),
            "push",
            "7c2e8f1",
            if is_building_service { None } else { Some(112) },
            Duration::minutes(2),
            true,
        ),
        (
            format!("{prefix}_5be71c0x"),
            DeploymentStatus::Stopped,
            "push",
            "5be71c0",
            Some(107),
            Duration::hours(2),
            false,
        ),
        (
            format!("{prefix}_0f3a9d2x"),
            DeploymentStatus::Failed,
            "push",
            "0f3a9d2",
            Some(41),
            Duration::hours(5),
            false,
        ),
        (
            format!("{prefix}_c9d8e11x"),
            DeploymentStatus::Stopped,
            "manual",
            "c9d8e11",
            Some(123),
            Duration::days(1),
            false,
        ),
        (
            format!("{prefix}_2a6b4f7x"),
            DeploymentStatus::Canceled,
            "push",
            "2a6b4f7",
            Some(12),
            Duration::days(1),
            false,
        ),
        (
            format!("{prefix}_e41d9a0x"),
            DeploymentStatus::Stopped,
            "push",
            "e41d9a0",
            Some(99),
            Duration::days(2),
            false,
        ),
        (
            format!("{prefix}_88ab120x"),
            DeploymentStatus::Stopped,
            "push",
            "88ab120",
            Some(104),
            Duration::days(3),
            false,
        ),
        (
            format!("{prefix}_41fe732x"),
            DeploymentStatus::Failed,
            "manual",
            "41fe732",
            Some(36),
            Duration::days(4),
            false,
        ),
        (
            format!("{prefix}_19bc401x"),
            DeploymentStatus::Stopped,
            "push",
            "19bc401",
            Some(95),
            Duration::days(5),
            false,
        ),
    ];

    rows.into_iter()
        .map(
            |(id, status, trigger, commit, dur, ago, is_current)| Deployment {
                id: id.clone(),
                provider: kind,
                service_id: service_id.to_string(),
                raw_status: Some(status.label().to_string()),
                status,
                trigger: trigger.to_string(),
                commit_or_image: if kind == ProviderKind::Fly {
                    format!("registry.fly.io/app:{commit}")
                } else {
                    commit.to_string()
                },
                duration_secs: dur,
                created_at: now - ago,
                is_current,
                dashboard_url: format!("https://{}.example.com/deployments/{id}", kind.slug()),
            },
        )
        .collect()
}
