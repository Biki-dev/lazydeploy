use chrono::{Duration, TimeZone, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::{Duration as StdDuration, Instant};

use lazydeploy::app::{AppEvent, AppState, Effect, Screen, ServiceSort, Stage1Pane, StatusFilter};
use lazydeploy::config::{add_account, init_config, AccountConfig, Config, LogConfig};
use lazydeploy::domain::{
    Deployment, DeploymentPage, DeploymentStatus, LogEntry, LogLevel, LogMode, LogPage,
    ProviderError, ProviderKind, ServiceSummary,
};
use lazydeploy::providers::demo::demo_accounts;
use lazydeploy::providers::ProviderRegistry;

fn key(code: KeyCode) -> AppEvent {
    AppEvent::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn sample_service(provider: ProviderKind, account: &str, id: &str, name: &str) -> ServiceSummary {
    let now = Utc.with_ymd_and_hms(2026, 12, 6, 12, 0, 0).unwrap();
    ServiceSummary {
        id: id.to_string(),
        provider,
        account: account.to_string(),
        project: "core".to_string(),
        environment: "prod".to_string(),
        name: name.to_string(),
        status: DeploymentStatus::Live,
        raw_status: Some("live".to_string()),
        commit_or_image: "7c2e8f1".to_string(),
        deployment_id: Some("dep-7c2e8f1x".to_string()),
        deployed_at: Some(now - Duration::minutes(2)),
        last_refresh: now,
        dashboard_url: "https://dashboard.render.com/web/srv-1".to_string(),
        stale: false,
    }
}

fn sample_deployment(
    provider: ProviderKind,
    id: &str,
    status: DeploymentStatus,
    is_current: bool,
) -> Deployment {
    let now = Utc.with_ymd_and_hms(2026, 12, 6, 12, 0, 0).unwrap();
    Deployment {
        id: id.to_string(),
        provider,
        service_id: "srv-1".to_string(),
        raw_status: Some(status.label().to_string()),
        status,
        trigger: "push".to_string(),
        commit_or_image: "7c2e8f1".to_string(),
        duration_secs: Some(112),
        created_at: now - Duration::minutes(2),
        is_current,
        dashboard_url: "https://dashboard.render.com/web/srv-1/deploys/dep-1".to_string(),
    }
}

fn make_log(id: &str, secs: i64, level: LogLevel, msg: &str) -> LogEntry {
    let base = Utc.with_ymd_and_hms(2026, 12, 6, 12, 7, 0).unwrap();
    LogEntry {
        event_id: Some(id.to_string()),
        timestamp: base + Duration::seconds(secs),
        level,
        provider_label: "render".to_string(),
        source: "app".to_string(),
        message: msg.to_string(),
    }
}

fn setup_history_state(max_lines: usize, deployments: Vec<Deployment>) -> AppState {
    let cfg = Config {
        log: LogConfig { max_lines },
        ..Config::default()
    };
    let mut state = AppState::new(cfg, demo_accounts(), ProviderRegistry::demo(), true);
    let svc = sample_service(ProviderKind::Render, "acme-prod", "srv-1", "api");
    let effs = state.open_history_logs_for_service(svc.clone());
    let deploy_req = match effs.first() {
        Some(Effect::FetchDeployments { request_id, .. }) => *request_id,
        _ => panic!("expected initial FetchDeployments"),
    };
    state.handle_event(AppEvent::DeploymentsLoaded {
        request_id: deploy_req,
        service_id: svc.id,
        is_load_more: false,
        result: Ok(DeploymentPage {
            items: deployments,
            next_cursor: Some("6".to_string()),
            has_more: true,
        }),
        latency_ms: 41,
    });
    state
}

#[test]
fn follow_pauses_on_scroll_up_and_resumes_on_bottom_or_g() {
    let deps = vec![sample_deployment(
        ProviderKind::Render,
        "dep-7c2e8f1x",
        DeploymentStatus::Live,
        true,
    )];
    let mut state = setup_history_state(200, deps);
    let hl = state.history_logs.as_mut().unwrap();
    hl.viewport_height = 5;
    let target = hl.current_target().unwrap();
    let req_id = hl.active_log_req_id;

    let entries: Vec<LogEntry> = (0..20)
        .map(|i| make_log(&format!("ev-{i}"), i, LogLevel::Info, &format!("line {i}")))
        .collect();

    state.handle_event(AppEvent::LogsLoaded {
        request_id: req_id,
        target: target.clone(),
        is_backfill: false,
        result: Ok(LogPage {
            entries,
            next_cursor: None,
            has_older: true,
        }),
        latency_ms: 25,
    });

    assert!(state.history_logs.as_ref().unwrap().follow);
    assert_eq!(state.history_logs.as_ref().unwrap().scroll_offset, 15);

    // Scroll up pauses follow
    state.handle_event(key(KeyCode::Char('k')));
    assert!(!state.history_logs.as_ref().unwrap().follow);
    assert_eq!(state.history_logs.as_ref().unwrap().scroll_offset, 14);

    // New log arrives while paused increments counter
    let effs = state.handle_event(key(KeyCode::Char('r')));
    let poll_req = effs
        .iter()
        .find_map(|e| match e {
            Effect::FetchLogs { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .unwrap();
    state.handle_event(AppEvent::LogsLoaded {
        request_id: poll_req,
        target,
        is_backfill: false,
        result: Ok(LogPage {
            entries: vec![make_log("ev-20", 20, LogLevel::Info, "line 20")],
            next_cursor: None,
            has_older: true,
        }),
        latency_ms: 19,
    });
    assert_eq!(
        state.history_logs.as_ref().unwrap().buffer.new_while_paused,
        1
    );

    // G jumps to bottom and resumes follow
    state.handle_event(key(KeyCode::Char('G')));
    let hl = state.history_logs.as_ref().unwrap();
    assert!(hl.follow);
    assert_eq!(hl.buffer.new_while_paused, 0);
    assert_eq!(hl.scroll_offset, 16);
}

#[test]
fn initial_live_log_fetch_blocks_duplicate_poll_until_completion() {
    let deps = vec![sample_deployment(
        ProviderKind::Render,
        "dep-7c2e8f1x",
        DeploymentStatus::Live,
        true,
    )];
    let mut state = setup_history_state(200, deps);
    let t0 = Instant::now();

    let effects =
        state.handle_event_with_clock(AppEvent::Tick, t0 + StdDuration::from_secs(3), Utc::now());
    assert!(!effects
        .iter()
        .any(|effect| matches!(effect, Effect::FetchLogs { .. })));

    let hl = state.history_logs.as_ref().unwrap();
    assert!(hl.live_poll_in_flight);
}

#[test]
fn historical_deployment_refuses_follow_toggle_with_toast() {
    let deps = vec![sample_deployment(
        ProviderKind::Render,
        "dep-old",
        DeploymentStatus::Stopped,
        false,
    )];
    let mut state = setup_history_state(200, deps);
    assert!(!state.history_logs.as_ref().unwrap().follow);

    state.handle_event(key(KeyCode::Char('f')));
    assert!(!state.history_logs.as_ref().unwrap().follow);
    assert!(state.active_toast().is_some());
}

#[test]
fn backfill_refuses_at_buffer_cap_and_preserves_reading_position() {
    let deps = vec![sample_deployment(
        ProviderKind::Render,
        "dep-7c2e8f1x",
        DeploymentStatus::Live,
        true,
    )];
    let mut state = setup_history_state(10, deps);
    let hl = state.history_logs.as_mut().unwrap();
    hl.viewport_height = 4;
    let target = hl.current_target().unwrap();
    let req_id = hl.active_log_req_id;

    // Load 6 lines (below cap of 10)
    let entries: Vec<LogEntry> = (10..16)
        .map(|i| make_log(&format!("ev-{i}"), i, LogLevel::Info, &format!("line {i}")))
        .collect();
    state.handle_event(AppEvent::LogsLoaded {
        request_id: req_id,
        target: target.clone(),
        is_backfill: false,
        result: Ok(LogPage {
            entries,
            next_cursor: None,
            has_older: true,
        }),
        latency_ms: 20,
    });

    // Scroll to index 1 and trigger backfill of 3 older lines
    state.history_logs.as_mut().unwrap().scroll_offset = 1;
    let effs = state.handle_event(key(KeyCode::Char('b')));
    let backfill_req = effs
        .iter()
        .find_map(|e| match e {
            Effect::FetchLogs {
                request_id, query, ..
            } if query.is_backfill => Some(*request_id),
            _ => None,
        })
        .unwrap();

    let older: Vec<LogEntry> = (7..10)
        .map(|i| make_log(&format!("ev-{i}"), i, LogLevel::Info, &format!("older {i}")))
        .collect();
    state.handle_event(AppEvent::LogsLoaded {
        request_id: backfill_req,
        target: target.clone(),
        is_backfill: true,
        result: Ok(LogPage {
            entries: older,
            next_cursor: Some("p1".to_string()),
            has_older: true,
        }),
        latency_ms: 20,
    });

    let hl = state.history_logs.as_ref().unwrap();
    assert_eq!(hl.buffer.len(), 9);
    // 3 older lines prepended -> scroll_offset shifts from 1 to 4 to keep reading position stable!
    assert_eq!(hl.scroll_offset, 4);
    assert!(!hl.follow);

    // Now push 1 more live line so buffer reaches cap 10/10
    let effs = state.handle_event(key(KeyCode::Char('r')));
    let poll_req = effs
        .iter()
        .find_map(|e| match e {
            Effect::FetchLogs { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .unwrap();
    state.handle_event(AppEvent::LogsLoaded {
        request_id: poll_req,
        target,
        is_backfill: false,
        result: Ok(LogPage {
            entries: vec![make_log("ev-16", 16, LogLevel::Info, "line 16")],
            next_cursor: None,
            has_older: true,
        }),
        latency_ms: 15,
    });
    assert!(state.history_logs.as_ref().unwrap().buffer.is_full());

    // Pressing `b` now must refuse without issuing FetchLogs and toast the exact cap message
    let effs = state.handle_event(key(KeyCode::Char('b')));
    assert!(effs.is_empty());
    let toast = state.active_toast().unwrap();
    assert_eq!(
        toast.message,
        "buffer full · raise log.max_lines to load older lines"
    );
}

#[test]
fn dedup_after_rate_limit_backoff_recovery() {
    let deps = vec![sample_deployment(
        ProviderKind::Render,
        "dep-7c2e8f1x",
        DeploymentStatus::Live,
        true,
    )];
    let mut state = setup_history_state(200, deps);
    let hl = state.history_logs.as_ref().unwrap();
    let target = hl.current_target().unwrap();
    let req_id = hl.active_log_req_id;

    state.handle_event(AppEvent::LogsLoaded {
        request_id: req_id,
        target: target.clone(),
        is_backfill: false,
        result: Ok(LogPage {
            entries: vec![
                make_log("ev-1", 1, LogLevel::Info, "booting"),
                make_log("ev-2", 2, LogLevel::Info, "ready"),
            ],
            next_cursor: None,
            has_older: true,
        }),
        latency_ms: 20,
    });

    // Hit 429 rate limit with Retry-After: 4
    let effs = state.handle_event(key(KeyCode::Char('r')));
    let poll_req = effs
        .iter()
        .find_map(|e| match e {
            Effect::FetchLogs { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .unwrap();
    let t0 = Instant::now();
    state.handle_event_with_clock(
        AppEvent::LogsLoaded {
            request_id: poll_req,
            target: target.clone(),
            is_backfill: false,
            result: Err(ProviderError::RateLimited {
                retry_after_secs: Some(4),
                message: "429".to_string(),
            }),
            latency_ms: 50,
        },
        t0,
        Utc::now(),
    );
    assert!(state
        .history_logs
        .as_ref()
        .unwrap()
        .poll_state
        .is_in_backoff());

    // Advance clock past 4s retry -> tick triggers catch-up poll
    let effs =
        state.handle_event_with_clock(AppEvent::Tick, t0 + StdDuration::from_secs(5), Utc::now());
    let catchup_req = effs
        .iter()
        .find_map(|e| match e {
            Effect::FetchLogs { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .unwrap();

    // Recovery returns overlapping ev-2 plus new ev-3
    state.handle_event_with_clock(
        AppEvent::LogsLoaded {
            request_id: catchup_req,
            target,
            is_backfill: false,
            result: Ok(LogPage {
                entries: vec![
                    make_log("ev-2", 2, LogLevel::Info, "ready"),
                    make_log("ev-3", 3, LogLevel::Info, "recovered"),
                ],
                next_cursor: None,
                has_older: true,
            }),
            latency_ms: 30,
        },
        t0 + StdDuration::from_secs(5),
        Utc::now(),
    );

    let hl = state.history_logs.as_ref().unwrap();
    assert!(!hl.poll_state.is_in_backoff());
    assert_eq!(hl.buffer.len(), 3);
    assert_eq!(hl.buffer.dedup_count, 1);
    assert_eq!(
        state.active_toast().unwrap().message,
        "caught up after backoff · duplicates dropped by event id"
    );
}

#[test]
fn late_response_from_previous_mode_or_deployment_is_discarded() {
    let deps = vec![
        sample_deployment(ProviderKind::Render, "dep-1", DeploymentStatus::Live, true),
        sample_deployment(
            ProviderKind::Render,
            "dep-2",
            DeploymentStatus::Stopped,
            false,
        ),
    ];
    let mut state = setup_history_state(200, deps);
    let hl = state.history_logs.as_ref().unwrap();
    let old_target = hl.current_target().unwrap();
    let old_req = hl.active_log_req_id;

    // Switch mode from Runtime (2) to Build (1)
    state.handle_event(key(KeyCode::Char('1')));
    assert_eq!(state.history_logs.as_ref().unwrap().mode, LogMode::Build);

    // Late response for old Runtime target arrives -> must be discarded!
    state.handle_event(AppEvent::LogsLoaded {
        request_id: old_req,
        target: old_target,
        is_backfill: false,
        result: Ok(LogPage {
            entries: vec![make_log("stale-1", 1, LogLevel::Error, "stale line")],
            next_cursor: None,
            has_older: false,
        }),
        latency_ms: 10,
    });
    assert!(state.history_logs.as_ref().unwrap().buffer.is_empty());
}

#[test]
fn invalid_regex_shows_error_without_clearing_or_filtering() {
    let deps = vec![sample_deployment(
        ProviderKind::Render,
        "dep-1",
        DeploymentStatus::Live,
        true,
    )];
    let mut state = setup_history_state(200, deps);
    let hl = state.history_logs.as_ref().unwrap();
    let target = hl.current_target().unwrap();
    let req_id = hl.active_log_req_id;

    state.handle_event(AppEvent::LogsLoaded {
        request_id: req_id,
        target,
        is_backfill: false,
        result: Ok(LogPage {
            entries: vec![
                make_log("e1", 1, LogLevel::Info, "ok"),
                make_log("e2", 2, LogLevel::Error, "boom"),
            ],
            next_cursor: None,
            has_older: false,
        }),
        latency_ms: 10,
    });

    // Focus filter and type invalid regex `[abc(`
    state.handle_event(key(KeyCode::Char('/')));
    for ch in ['[', 'a', 'b', 'c', '('] {
        state.handle_event(key(KeyCode::Char(ch)));
    }
    let hl = state.history_logs.as_ref().unwrap();
    assert_eq!(hl.filter_input.value(), "[abc(");
    assert_eq!(hl.filter.error.as_deref(), Some("invalid regex"));
    // Applies no filter -> all 2 lines still shown
    assert_eq!(hl.filtered_indices.len(), 2);
}

#[test]
fn one_provider_failing_leaves_others_usable_and_marks_stale() {
    let mut state = AppState::new(
        Config::default(),
        demo_accounts(),
        ProviderRegistry::demo(),
        true,
    );
    let req = match state.start_initial_load().as_slice() {
        [Effect::FetchAllServices { request_id }] => *request_id,
        effects => panic!("unexpected initial effects: {effects:?}"),
    };
    state.handle_event(AppEvent::ServicesLoaded {
        request_id: req,
        results: vec![
            (
                ProviderKind::Render,
                "acme-prod".to_string(),
                Ok(vec![sample_service(
                    ProviderKind::Render,
                    "acme-prod",
                    "srv-1",
                    "api",
                )]),
            ),
            (
                ProviderKind::Vercel,
                "personal".to_string(),
                Ok(vec![sample_service(
                    ProviderKind::Vercel,
                    "personal",
                    "prj-1",
                    "web",
                )]),
            ),
        ],
        latency_ms: 35,
    });
    assert_eq!(state.services.services.len(), 2);

    // Now Vercel fails on next refresh while Render succeeds
    let req2 = match state.handle_event(key(KeyCode::Char('r'))).as_slice() {
        [Effect::FetchAllServices { request_id }] => *request_id,
        effects => panic!("unexpected refresh effects: {effects:?}"),
    };
    state.handle_event(AppEvent::ServicesLoaded {
        request_id: req2,
        results: vec![
            (
                ProviderKind::Render,
                "acme-prod".to_string(),
                Ok(vec![sample_service(
                    ProviderKind::Render,
                    "acme-prod",
                    "srv-1",
                    "api",
                )]),
            ),
            (
                ProviderKind::Vercel,
                "personal".to_string(),
                Err(ProviderError::Timeout {
                    message: "timed out".to_string(),
                }),
            ),
        ],
        latency_ms: 1200,
    });

    assert_eq!(state.services.services.len(), 2);
    assert_eq!(state.services.provider_errors.len(), 1);
    let vercel = state
        .services
        .services
        .iter()
        .find(|s| s.provider == ProviderKind::Vercel)
        .unwrap();
    let render = state
        .services
        .services
        .iter()
        .find(|s| s.provider == ProviderKind::Render)
        .unwrap();
    assert!(vercel.stale);
    assert!(!render.stale);
}

#[test]
fn stale_service_response_is_ignored() {
    let mut state = AppState::new(
        Config::default(),
        demo_accounts(),
        ProviderRegistry::demo(),
        true,
    );

    let first_req = match state.start_initial_load().as_slice() {
        [Effect::FetchAllServices { request_id }] => *request_id,
        effects => panic!("unexpected initial effects: {effects:?}"),
    };
    let second_req = match state.handle_event(key(KeyCode::Char('r'))).as_slice() {
        [Effect::FetchAllServices { request_id }] => *request_id,
        effects => panic!("unexpected refresh effects: {effects:?}"),
    };

    state.handle_event(AppEvent::ServicesLoaded {
        request_id: second_req,
        results: vec![(
            ProviderKind::Render,
            "acme-prod".to_string(),
            Ok(vec![sample_service(
                ProviderKind::Render,
                "acme-prod",
                "new-service",
                "new",
            )]),
        )],
        latency_ms: 10,
    });

    state.handle_event(AppEvent::ServicesLoaded {
        request_id: first_req,
        results: vec![(
            ProviderKind::Render,
            "acme-prod".to_string(),
            Ok(vec![sample_service(
                ProviderKind::Render,
                "acme-prod",
                "old-service",
                "old",
            )]),
        )],
        latency_ms: 99,
    });

    assert_eq!(state.services.services.len(), 1);
    assert_eq!(state.services.services[0].name, "new");
    assert_eq!(state.services.last_latency_ms, Some(10));
}

#[test]
fn building_to_live_transition_updates_history_and_starts_runtime() {
    let deps = vec![sample_deployment(
        ProviderKind::Render,
        "dep-1",
        DeploymentStatus::Building,
        true,
    )];
    let mut state = setup_history_state(200, deps);
    // Building deployment auto-selects Build mode to stream live build logs;
    // switching to Runtime (`2`) shows the waiting state until deployment goes live.
    assert_eq!(state.history_logs.as_ref().unwrap().mode, LogMode::Build);
    assert!(state.history_logs.as_ref().unwrap().follow);
    state.handle_event(key(KeyCode::Char('2')));
    assert!(state
        .history_logs
        .as_ref()
        .unwrap()
        .is_waiting_for_live_runtime());

    // Simulate status check refresh returning Live
    let t0 = Instant::now();
    let effs =
        state.handle_event_with_clock(AppEvent::Tick, t0 + StdDuration::from_secs(3), Utc::now());
    let dep_req = effs
        .iter()
        .find_map(|e| match e {
            Effect::FetchDeployments { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .unwrap();

    let overlapping =
        state.handle_event_with_clock(AppEvent::Tick, t0 + StdDuration::from_secs(6), Utc::now());
    assert!(!overlapping
        .iter()
        .any(|effect| matches!(effect, Effect::FetchDeployments { .. })));

    let effs2 = state.handle_event_with_clock(
        AppEvent::DeploymentsLoaded {
            request_id: dep_req,
            service_id: "srv-1".to_string(),
            is_load_more: false,
            result: Ok(DeploymentPage {
                items: vec![sample_deployment(
                    ProviderKind::Render,
                    "dep-1",
                    DeploymentStatus::Live,
                    true,
                )],
                next_cursor: None,
                has_more: false,
            }),
            latency_ms: 30,
        },
        t0 + StdDuration::from_secs(3),
        Utc::now(),
    );

    let hl = state.history_logs.as_ref().unwrap();
    assert!(!hl.is_waiting_for_live_runtime());
    assert!(hl.deployments[0].status.is_live());
    assert_eq!(
        state.active_toast().unwrap().message,
        "deployment is live · runtime logs started"
    );
    assert!(effs2.iter().any(|e| matches!(e, Effect::FetchLogs { .. })));
}

#[test]
fn no_capital_write_keys_bound_in_stage1() {
    let deps = vec![sample_deployment(
        ProviderKind::Render,
        "dep-1",
        DeploymentStatus::Live,
        true,
    )];
    let mut state = setup_history_state(200, deps);
    for ch in ['D', 'R', 'T', 'E', 'C'] {
        let effs = state.handle_event(key(KeyCode::Char(ch)));
        assert!(effs.is_empty(), "key {ch} must not emit effects in Stage 1");
    }
    assert_eq!(state.history_logs.as_ref().unwrap().pane, Stage1Pane::Logs);
}

#[test]
fn config_init_and_add_enforce_restrictive_permissions() {
    let tmp = std::env::temp_dir().join(format!("lazydeploy-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let cfg_path = tmp.join("config.toml");

    let (created_path, created) = init_config(Some(&cfg_path), false).unwrap();
    assert!(created);
    assert_eq!(created_path, cfg_path);

    add_account(
        Some(&cfg_path),
        AccountConfig {
            provider: ProviderKind::Render,
            name: "acme".to_string(),
            token: Some("rnd_secret_token".to_string()),
            token_env: None,
            team_id: None,
            org_slug: None,
        },
    )
    .unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = std::fs::metadata(&tmp).unwrap().permissions().mode() & 0o777;
        let file_mode = std::fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn provider_select_screen_filters_services_and_p_still_cycles() {
    let mut state = AppState::new(
        Config::default(),
        demo_accounts(),
        ProviderRegistry::demo(),
        true,
    );
    assert_eq!(state.screen, Screen::ProviderSelect);

    // Move down twice: 0=All -> 1=Vercel -> 2=Render, then Enter
    state.handle_event(key(KeyCode::Char('j')));
    state.handle_event(key(KeyCode::Char('j')));
    state.handle_event(key(KeyCode::Enter));

    assert_eq!(state.screen, Screen::Services);
    assert_eq!(state.services.provider_filter, Some(ProviderKind::Render));

    // `p` on services page still cycles providers (Render -> Fly)
    state.handle_event(key(KeyCode::Char('p')));
    assert_eq!(state.services.provider_filter, Some(ProviderKind::Fly));

    // `Esc` returns to ProviderSelect with matching selection
    state.handle_event(key(KeyCode::Esc));
    assert_eq!(state.screen, Screen::ProviderSelect);
    assert_eq!(state.provider_select_idx, 3);

    // Return to Services and test status filter (s), sort (S), and clear (x)
    state.handle_event(key(KeyCode::Enter));
    state.handle_event(key(KeyCode::Char('s')));
    assert_eq!(state.services.status_filter, Some(StatusFilter::Live));
    state.handle_event(key(KeyCode::Char('S')));
    assert_eq!(state.services.sort_by, ServiceSort::Status);
    state.handle_event(key(KeyCode::Char('x')));
    assert_eq!(state.services.provider_filter, None);
    assert_eq!(state.services.status_filter, None);
}
