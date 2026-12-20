use chrono::{Duration, TimeZone, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{backend::TestBackend, buffer::Buffer, Terminal};
use std::time::{Duration as StdDuration, Instant};

use lazydeploy::app::{AppEvent, AppState, Effect};
use lazydeploy::config::{Config, LogConfig};
use lazydeploy::domain::{
    Deployment, DeploymentPage, DeploymentStatus, LogEntry, LogLevel, LogMode, LogPage,
    ProviderError, ProviderKind, ServiceSummary,
};
use lazydeploy::providers::demo::demo_accounts;
use lazydeploy::providers::ProviderRegistry;
use lazydeploy::theme::{Theme, ThemeKind};
use lazydeploy::ui;

fn render_to_string(state: &mut AppState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    state.terminal_size = (width, height);
    terminal.draw(|f| ui::draw(f, state)).unwrap();
    buffer_to_string(terminal.backend().buffer())
}

fn buffer_to_string(buf: &Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut line = String::new();
        for x in 0..buf.area.width {
            line.push_str(buf[(x, y)].symbol());
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn key(code: KeyCode) -> AppEvent {
    AppEvent::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn build_render_stage1_state(
    deployments: Vec<Deployment>,
    logs: Vec<LogEntry>,
    mode: LogMode,
) -> AppState {
    let cfg = Config {
        log: LogConfig { max_lines: 200 },
        ..Config::default()
    };
    let mut state = AppState::new(cfg, demo_accounts(), ProviderRegistry::demo(), true);
    state.theme = Theme::new(ThemeKind::Green, false);

    let base = Utc.with_ymd_and_hms(2026, 12, 6, 12, 8, 0).unwrap();
    let svc = ServiceSummary {
        id: "srv-render-api".to_string(),
        provider: ProviderKind::Render,
        account: "acme-prod".to_string(),
        project: "core-platform".to_string(),
        environment: "prod".to_string(),
        name: "api".to_string(),
        status: DeploymentStatus::Live,
        raw_status: Some("live".to_string()),
        commit_or_image: "7c2e8f1".to_string(),
        deployment_id: Some("dep-7c2e8f1x".to_string()),
        deployed_at: Some(base - Duration::minutes(2)),
        last_refresh: base,
        dashboard_url: "https://dashboard.render.com/web/srv-render-api".to_string(),
        stale: false,
    };

    let effs = state.open_history_logs_for_service(svc.clone());
    let deploy_req = match effs.first() {
        Some(Effect::FetchDeployments { request_id, .. }) => *request_id,
        _ => panic!("expected FetchDeployments"),
    };
    state.handle_event_with_clock(
        AppEvent::DeploymentsLoaded {
            request_id: deploy_req,
            service_id: svc.id.clone(),
            is_load_more: false,
            result: Ok(DeploymentPage {
                items: deployments,
                next_cursor: Some("6".to_string()),
                has_more: true,
            }),
            latency_ms: 41,
        },
        Instant::now(),
        base,
    );

    if state.history_logs.as_ref().unwrap().mode != mode {
        let d = match mode {
            LogMode::Build => '1',
            LogMode::Runtime => '2',
            LogMode::Http => '3',
        };
        state.handle_event(key(KeyCode::Char(d)));
    }

    let hl = state.history_logs.as_ref().unwrap();
    let target = hl.current_target().unwrap();
    let log_req = hl.active_log_req_id;

    if !logs.is_empty() {
        state.handle_event_with_clock(
            AppEvent::LogsLoaded {
                request_id: log_req,
                target,
                is_backfill: false,
                result: Ok(LogPage {
                    entries: logs,
                    next_cursor: None,
                    has_older: true,
                }),
                latency_ms: 41,
            },
            Instant::now(),
            base,
        );
    }

    state
}

fn sample_history_deployments() -> Vec<Deployment> {
    let base = Utc.with_ymd_and_hms(2026, 12, 6, 12, 8, 0).unwrap();
    vec![
        (
            "dep-7c2e8f1x",
            DeploymentStatus::Live,
            "push",
            "7c2e8f1",
            Some(112),
            2 * 60,
            true,
        ),
        (
            "dep-5be71c0x",
            DeploymentStatus::Stopped,
            "push",
            "5be71c0",
            Some(107),
            2 * 3600,
            false,
        ),
        (
            "dep-0f3a9d2x",
            DeploymentStatus::Failed,
            "push",
            "0f3a9d2",
            Some(41),
            5 * 3600,
            false,
        ),
        (
            "dep-c9d8e11x",
            DeploymentStatus::Stopped,
            "manual",
            "c9d8e11",
            Some(123),
            86400,
            false,
        ),
        (
            "dep-2a6b4f7x",
            DeploymentStatus::Canceled,
            "push",
            "2a6b4f7",
            Some(12),
            86400,
            false,
        ),
        (
            "dep-e41d9a0x",
            DeploymentStatus::Stopped,
            "push",
            "e41d9a0",
            Some(99),
            2 * 86400,
            false,
        ),
    ]
    .into_iter()
    .map(
        |(id, status, trigger, commit, dur, ago, is_current)| Deployment {
            id: id.to_string(),
            provider: ProviderKind::Render,
            service_id: "srv-render-api".to_string(),
            raw_status: Some(status.label().to_string()),
            status,
            trigger: trigger.to_string(),
            commit_or_image: commit.to_string(),
            duration_secs: dur,
            created_at: base - Duration::seconds(ago),
            is_current,
            dashboard_url: format!("https://dashboard.render.com/deploys/{id}"),
        },
    )
    .collect()
}

fn sample_logs() -> Vec<LogEntry> {
    let base = Utc.with_ymd_and_hms(2026, 12, 6, 12, 7, 20).unwrap();
    (0..18)
        .map(|i| {
            let (level, msg) = match i {
                5 => (
                    LogLevel::Warn,
                    "retrying payment provider (attempt 2/5)".to_string(),
                ),
                9 => (
                    LogLevel::Error,
                    "connection reset by peer: redis:6379".to_string(),
                ),
                12 => (
                    LogLevel::Warn,
                    "upstream 502 bad gateway on /checkout".to_string(),
                ),
                _ => (
                    LogLevel::Info,
                    format!("job #{} handled in {}ms", 4810 + i, 20 + i),
                ),
            };
            LogEntry {
                event_id: Some(format!("ev-{i}")),
                timestamp: base + Duration::seconds(i),
                level,
                provider_label: "render".to_string(),
                source: "app".to_string(),
                message: msg,
            }
        })
        .collect()
}

#[test]
fn snapshot_stage1_normal_following() {
    let mut state = build_render_stage1_state(
        sample_history_deployments(),
        sample_logs(),
        LogMode::Runtime,
    );
    let screen = render_to_string(&mut state, 86, 34);
    assert!(screen.contains(concat!("lazydeploy v", env!("CARGO_PKG_VERSION"))));
    assert!(screen.contains("read-only · history and logs"));
    assert!(screen.contains("‹ esc  services › Render › api / prod"));
    assert!(screen.contains("── deployments"));
    assert!(screen.contains("6 loaded"));
    assert!(screen.contains("dep-7c2e8f1x ← current"));
    assert!(screen.contains("▼ older deployments not loaded · b load more"));
    assert!(screen.contains("── logs"));
    assert!(screen.contains("● following"));
    assert!(screen.contains("18/18 shown · regex"));
    assert!(screen.contains("buffer 18/200"));
    assert!(screen.contains("● polling every 2s"));
}

#[test]
fn snapshot_stage1_filtered_and_empty_match() {
    let mut state = build_render_stage1_state(
        sample_history_deployments(),
        sample_logs(),
        LogMode::Runtime,
    );
    state.handle_event(key(KeyCode::Char('/')));
    for ch in "error|502".chars() {
        state.handle_event(key(KeyCode::Char(ch)));
    }
    state.handle_event(key(KeyCode::Enter));

    let screen = render_to_string(&mut state, 86, 34);
    assert!(screen.contains("/ error|502"));
    assert!(screen.contains("2 / 18"));
    assert!(screen.contains("2/18 shown · regex"));
    assert!(screen.contains("upstream 502 bad gateway"));

    // Pattern with zero matches renders empty filter prompt
    state.handle_event(key(KeyCode::Char('/')));
    state.handle_event(AppEvent::Key(KeyEvent::new(
        KeyCode::Char('u'),
        KeyModifiers::CONTROL,
    )));
    for ch in "zzz_nothing_zzz".chars() {
        state.handle_event(key(KeyCode::Char(ch)));
    }
    let empty_match = render_to_string(&mut state, 86, 34);
    assert!(empty_match.contains("No lines match this filter."));
}

#[test]
fn snapshot_stage1_paused_follow() {
    let mut state = build_render_stage1_state(
        sample_history_deployments(),
        sample_logs(),
        LogMode::Runtime,
    );
    // Render once so viewport_height = 14
    render_to_string(&mut state, 86, 34);

    // Scroll up pauses follow
    state.handle_event(key(KeyCode::Char('k')));
    // Inject a new line while paused
    let hl = state.history_logs.as_ref().unwrap();
    let target = hl.current_target().unwrap();
    let req_id = hl.active_log_req_id;
    let base = Utc.with_ymd_and_hms(2026, 12, 6, 12, 8, 0).unwrap();
    state.handle_event_with_clock(
        AppEvent::LogsLoaded {
            request_id: req_id,
            target,
            is_backfill: false,
            result: Ok(LogPage {
                entries: vec![LogEntry {
                    event_id: Some("ev-new".to_string()),
                    timestamp: base + Duration::seconds(5),
                    level: LogLevel::Info,
                    provider_label: "render".to_string(),
                    source: "app".to_string(),
                    message: "new incoming line".to_string(),
                }],
                next_cursor: None,
                has_older: true,
            }),
            latency_ms: 21,
        },
        Instant::now(),
        base,
    );

    let screen = render_to_string(&mut state, 86, 34);
    assert!(screen.contains("❚❚ paused · 1 new ↓ G"));
}

#[test]
fn snapshot_stage1_rate_limited_backoff() {
    let mut state = build_render_stage1_state(
        sample_history_deployments(),
        sample_logs(),
        LogMode::Runtime,
    );
    let hl = state.history_logs.as_ref().unwrap();
    let target = hl.current_target().unwrap();
    let effs = state.handle_event(key(KeyCode::Char('r')));
    let req_id = effs
        .iter()
        .find_map(|e| match e {
            Effect::FetchLogs { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .unwrap();

    let now_inst = Instant::now();
    let now_utc = Utc.with_ymd_and_hms(2026, 12, 6, 12, 8, 0).unwrap();
    state.handle_event_with_clock(
        AppEvent::LogsLoaded {
            request_id: req_id,
            target,
            is_backfill: false,
            result: Err(ProviderError::RateLimited {
                retry_after_secs: Some(8),
                message: "429".to_string(),
            }),
            latency_ms: 42,
        },
        now_inst,
        now_utc,
    );
    // Advance 2s to verify countdown updates cleanly
    state.now_inst = now_inst + StdDuration::from_secs(2);
    let backend = TestBackend::new(86, 34);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui::draw(f, &mut state)).unwrap();
    let screen = buffer_to_string(terminal.backend().buffer());

    assert!(screen.contains("rate limited"));
    assert!(screen.contains("⏸ rate limited · backoff 8s · retry in 6s · attempt 1"));
    // Buffer lines remain visible during backoff (never blanked)
    assert!(screen.contains("connection reset by peer: redis:6379"));
}

#[test]
fn snapshot_stage1_empty_waiting_and_never_live_and_too_small() {
    // 1. Building deployment in Runtime mode -> Waiting for deployment to go live
    let building = vec![Deployment {
        id: "dep-building".to_string(),
        provider: ProviderKind::Render,
        service_id: "srv-render-api".to_string(),
        raw_status: Some("build_in_progress".to_string()),
        status: DeploymentStatus::Building,
        trigger: "push".to_string(),
        commit_or_image: "9e44b12".to_string(),
        duration_secs: None,
        created_at: Utc.with_ymd_and_hms(2026, 12, 6, 12, 8, 0).unwrap(),
        is_current: true,
        dashboard_url: "https://dashboard.render.com/".to_string(),
    }];
    let mut state = build_render_stage1_state(building, vec![], LogMode::Runtime);
    let waiting_screen = render_to_string(&mut state, 86, 34);
    assert!(waiting_screen.contains("running"));
    assert!(waiting_screen.contains("Waiting for the deployment to go live…"));

    // 2. Failed deployment in Runtime mode -> Never went live
    let failed = vec![Deployment {
        id: "dep-failed".to_string(),
        provider: ProviderKind::Render,
        service_id: "srv-render-api".to_string(),
        raw_status: Some("build_failed".to_string()),
        status: DeploymentStatus::Failed,
        trigger: "push".to_string(),
        commit_or_image: "0f3a9d2".to_string(),
        duration_secs: Some(41),
        created_at: Utc.with_ymd_and_hms(2026, 12, 6, 12, 8, 0).unwrap(),
        is_current: false,
        dashboard_url: "https://dashboard.render.com/".to_string(),
    }];
    let mut state_failed = build_render_stage1_state(failed, vec![], LogMode::Runtime);
    let failed_screen = render_to_string(&mut state_failed, 86, 34);
    assert!(failed_screen.contains("No runtime logs. This deployment never went live."));

    // 3. Terminal below 80x30 renders terminal too small message
    let small = render_to_string(&mut state_failed, 79, 29);
    assert!(small.contains("terminal too small"));
}

#[test]
fn snapshot_stage0_services_table_and_no_color() {
    let mut state = AppState::new(
        Config::default(),
        demo_accounts(),
        ProviderRegistry::demo(),
        true,
    );
    state.theme = Theme::new(ThemeKind::Green, true);
    let now = Utc.with_ymd_and_hms(2026, 12, 6, 12, 8, 0).unwrap();
    let req_id = match state.start_initial_load().as_slice() {
        [Effect::FetchAllServices { request_id }] => *request_id,
        effects => panic!("unexpected initial effects: {effects:?}"),
    };
    state.handle_event_with_clock(
        AppEvent::ServicesLoaded {
            request_id: req_id,
            results: vec![
                (
                    ProviderKind::Render,
                    "acme-prod".to_string(),
                    Ok(vec![ServiceSummary {
                        id: "srv-1".to_string(),
                        provider: ProviderKind::Render,
                        account: "acme-prod".to_string(),
                        project: "core".to_string(),
                        environment: "prod".to_string(),
                        name: "api".to_string(),
                        status: DeploymentStatus::Live,
                        raw_status: Some("live".to_string()),
                        commit_or_image: "7c2e8f1".to_string(),
                        deployment_id: Some("dep-1".to_string()),
                        deployed_at: Some(now - Duration::minutes(2)),
                        last_refresh: now,
                        dashboard_url: "https://dashboard.render.com".to_string(),
                        stale: false,
                    }]),
                ),
                (
                    ProviderKind::Fly,
                    "acme-edge".to_string(),
                    Err(ProviderError::Unauthorized {
                        message: "bad token".to_string(),
                    }),
                ),
            ],
            latency_ms: 28,
        },
        Instant::now(),
        now,
    );

    // App starts on ProviderSelect; verify landing screen then press Enter for All Providers
    let landing = render_to_string(&mut state, 100, 32);
    assert!(landing.contains("select provider"));
    assert!(landing.contains("All Providers"));
    assert!(landing.contains("Vercel"));
    assert!(landing.contains("Render"));
    assert!(landing.contains("Fly.io"));
    assert!(landing.contains("Railway"));

    state.handle_event(key(KeyCode::Enter));
    let screen = render_to_string(&mut state, 100, 32);
    assert!(screen.contains("read-only · services"));
    assert!(screen.contains("one dot per service"));
    assert!(screen.contains("render"));
    assert!(screen.contains("api"));
    assert!(screen.contains("sort name"));
    assert!(screen.contains("── selected"));
    assert!(screen.contains("provider issues: Fly.io (acme-edge): auth failed"));
}
