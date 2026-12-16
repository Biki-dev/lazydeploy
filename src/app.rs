use chrono::{DateTime, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::backoff::{backoff_duration, PollState};
use crate::config::{data_dir, AccountConfig, Config};
use crate::domain::{
    Deployment, DeploymentPage, LogMode, LogPage, LogQuery, LogRequestTarget, ProviderCapabilities,
    ProviderError, ProviderKind, RequestId, ServiceSummary,
};
use crate::filter::{FilterInput, LogFilter};
use crate::log_buffer::{BackfillBufferFull, LogBuffer};
use crate::providers::ProviderRegistry;
use crate::redact::redact_text;
use crate::theme::Theme;

pub const HISTORY_PAGE_SIZE: usize = 6;
pub const LOG_INITIAL_LIMIT: usize = 100;
pub const LOG_BACKFILL_LIMIT: usize = 40;
pub const HISTORY_VISIBLE_ROWS: usize = 6;
pub const MIN_TERM_WIDTH: u16 = 80;
pub const MIN_TERM_HEIGHT: u16 = 30;
pub const TARGET_TERM_WIDTH: u16 = 112;
pub const TARGET_TERM_HEIGHT: u16 = 32;

pub const PROVIDER_CHOICES: [Option<ProviderKind>; 5] = [
    None,
    Some(ProviderKind::Vercel),
    Some(ProviderKind::Render),
    Some(ProviderKind::Fly),
    Some(ProviderKind::Railway),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    ProviderSelect,
    Services,
    HistoryLogs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage1Pane {
    Deployments = 0,
    Logs = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub message: String,
    pub kind: ToastKind,
    pub expires_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusFilter {
    Live,
    Failed,
    Building,
    Stopped,
}

impl StatusFilter {
    pub fn next(self) -> Option<Self> {
        match self {
            StatusFilter::Live => Some(StatusFilter::Failed),
            StatusFilter::Failed => Some(StatusFilter::Building),
            StatusFilter::Building => Some(StatusFilter::Stopped),
            StatusFilter::Stopped => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            StatusFilter::Live => "Live",
            StatusFilter::Failed => "Failed",
            StatusFilter::Building => "Building",
            StatusFilter::Stopped => "Stopped",
        }
    }

    pub fn matches(self, status: &crate::domain::DeploymentStatus) -> bool {
        use crate::domain::DeploymentStatus;
        match self {
            StatusFilter::Live => matches!(status, DeploymentStatus::Live),
            StatusFilter::Failed => matches!(status, DeploymentStatus::Failed),
            StatusFilter::Building => matches!(status, DeploymentStatus::Building),
            StatusFilter::Stopped => matches!(
                status,
                DeploymentStatus::Stopped
                    | DeploymentStatus::Canceled
                    | DeploymentStatus::Unknown(_)
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServiceSort {
    #[default]
    Name,
    Status,
    Age,
    Provider,
}

impl ServiceSort {
    pub fn next(self) -> Self {
        match self {
            ServiceSort::Name => ServiceSort::Status,
            ServiceSort::Status => ServiceSort::Age,
            ServiceSort::Age => ServiceSort::Provider,
            ServiceSort::Provider => ServiceSort::Name,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ServiceSort::Name => "name",
            ServiceSort::Status => "status",
            ServiceSort::Age => "age",
            ServiceSort::Provider => "provider",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ServicesState {
    pub services: Vec<ServiceSummary>,
    pub provider_errors: HashMap<(ProviderKind, String), ProviderError>,
    pub provider_filter: Option<ProviderKind>,
    pub env_filter: Option<String>,
    pub status_filter: Option<StatusFilter>,
    pub sort_by: ServiceSort,
    pub search_input: FilterInput,
    pub search_focused: bool,
    pub selected_idx: usize,
    pub last_latency_ms: Option<u64>,
    pub refreshing: bool,
    pub active_refresh_req_id: Option<RequestId>,
    pub last_poll_at: Instant,
}

impl ServicesState {
    pub fn new(now_inst: Instant) -> Self {
        Self {
            services: Vec::new(),
            provider_errors: HashMap::new(),
            provider_filter: None,
            env_filter: None,
            status_filter: None,
            sort_by: ServiceSort::Name,
            search_input: FilterInput::default(),
            search_focused: false,
            selected_idx: 0,
            last_latency_ms: None,
            refreshing: false,
            active_refresh_req_id: None,
            last_poll_at: now_inst,
        }
    }

    pub fn distinct_environments(&self) -> Vec<String> {
        let mut envs: Vec<String> = self
            .services
            .iter()
            .map(|s| s.environment.clone())
            .collect();
        envs.sort();
        envs.dedup();
        envs
    }

    pub fn filtered_services(&self) -> Vec<&ServiceSummary> {
        let needle = self.search_input.value().trim().to_ascii_lowercase();
        let mut out: Vec<&ServiceSummary> = self
            .services
            .iter()
            .filter(|s| {
                if let Some(pf) = self.provider_filter {
                    if s.provider != pf {
                        return false;
                    }
                }
                if let Some(ef) = &self.env_filter {
                    if &s.environment != ef {
                        return false;
                    }
                }
                if let Some(sf) = self.status_filter {
                    if !sf.matches(&s.status) {
                        return false;
                    }
                }
                if !needle.is_empty() {
                    let hay = format!(
                        "{} {} {} {} {} {}",
                        s.provider.display_name(),
                        s.account,
                        s.project,
                        s.environment,
                        s.name,
                        s.commit_or_image
                    )
                    .to_ascii_lowercase();
                    if !hay.contains(&needle) {
                        return false;
                    }
                }
                true
            })
            .collect();

        out.sort_by(|a, b| match self.sort_by {
            ServiceSort::Name => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.provider.cmp(&b.provider))
                .then_with(|| a.environment.cmp(&b.environment)),
            ServiceSort::Status => status_rank(&a.status)
                .cmp(&status_rank(&b.status))
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                }),
            ServiceSort::Age => b.deployed_at.cmp(&a.deployed_at).then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            }),
            ServiceSort::Provider => a.provider.cmp(&b.provider).then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            }),
        });
        out
    }

    pub fn selected_service(&self) -> Option<&ServiceSummary> {
        let filtered = self.filtered_services();
        filtered.get(self.selected_idx).copied()
    }

    pub fn clamp_selection(&mut self) {
        let len = self.filtered_services().len();
        if len == 0 {
            self.selected_idx = 0;
        } else if self.selected_idx >= len {
            self.selected_idx = len - 1;
        }
    }
}

#[derive(Debug, Clone)]
pub struct HistoryLogsState {
    pub service: ServiceSummary,
    pub capabilities: ProviderCapabilities,
    pub pane: Stage1Pane,

    // Deployments history
    pub deployments: Vec<Deployment>,
    pub history_cursor: usize,
    pub history_scroll: usize,
    pub next_deploy_cursor: Option<String>,
    pub has_more_deploys: bool,
    pub loading_initial_deploys: bool,
    pub loading_more_deploys: bool,
    pub deploy_load_error: Option<String>,
    pub active_deployment_idx: usize,
    pub active_deploy_req_id: RequestId,
    pub active_status_refresh_req_id: Option<RequestId>,
    pub active_load_more_req_id: Option<RequestId>,

    // Log viewer
    pub mode: LogMode,
    pub buffer: LogBuffer,
    pub filter: LogFilter,
    pub filter_input: FilterInput,
    pub filter_focused: bool,
    pub filtered_indices: Vec<usize>,
    pub follow: bool,
    pub scroll_offset: usize,
    pub viewport_height: usize,
    pub poll_state: PollState,
    pub was_in_backoff: bool,
    pub last_poll_trigger: Instant,
    pub backfill_cursor: Option<String>,
    pub has_older_logs: bool,
    pub backfill_in_flight: bool,
    pub live_poll_in_flight: bool,
    pub active_log_req_id: RequestId,
    pub active_backfill_req_id: Option<RequestId>,
    pub last_fetch_latency_ms: Option<u64>,
    pub poll_interval_secs: u64,
    pub last_status_check: Instant,
}

impl HistoryLogsState {
    pub fn new(
        service: ServiceSummary,
        capabilities: ProviderCapabilities,
        max_log_lines: usize,
        poll_interval_secs: u64,
        now_inst: Instant,
    ) -> Self {
        let default_mode = capabilities.default_mode();
        Self {
            service,
            capabilities,
            pane: Stage1Pane::Logs,
            deployments: Vec::new(),
            history_cursor: 0,
            history_scroll: 0,
            next_deploy_cursor: None,
            has_more_deploys: false,
            loading_initial_deploys: true,
            loading_more_deploys: false,
            deploy_load_error: None,
            active_deployment_idx: 0,
            active_deploy_req_id: RequestId(0),
            active_status_refresh_req_id: None,
            active_load_more_req_id: None,
            mode: default_mode,
            buffer: LogBuffer::new(max_log_lines),
            filter: LogFilter::default(),
            filter_input: FilterInput::default(),
            filter_focused: false,
            filtered_indices: Vec::new(),
            follow: true,
            scroll_offset: 0,
            viewport_height: 14,
            poll_state: PollState::Ok {
                poll_interval_secs,
                last_success_at: None,
            },
            was_in_backoff: false,
            last_poll_trigger: now_inst,
            backfill_cursor: None,
            has_older_logs: true,
            backfill_in_flight: false,
            live_poll_in_flight: false,
            active_log_req_id: RequestId(0),
            active_backfill_req_id: None,
            last_fetch_latency_ms: None,
            poll_interval_secs,
            last_status_check: now_inst,
        }
    }

    pub fn default_mode_for_active_deployment(&self) -> LogMode {
        if let Some(dep) = self.active_deployment() {
            if (dep.status.is_building() || dep.status.never_went_live())
                && self.capabilities.build.is_supported()
            {
                return LogMode::Build;
            }
        }
        self.capabilities.default_mode()
    }

    pub fn active_deployment(&self) -> Option<&Deployment> {
        self.deployments.get(self.active_deployment_idx)
    }

    pub fn current_target(&self) -> Option<LogRequestTarget> {
        self.active_deployment().map(|d| LogRequestTarget {
            provider: self.service.provider,
            account: self.service.account.clone(),
            service_id: self.service.id.clone(),
            deployment_id: d.id.clone(),
            mode: self.mode,
        })
    }

    pub fn is_active_deployment_live_or_building(&self) -> bool {
        self.active_deployment()
            .map(|d| d.status.is_active())
            .unwrap_or(false)
    }

    pub fn rebuild_filtered_indices(&mut self) {
        self.filtered_indices = self.filter.rebuild_indices(self.buffer.entries());
        self.clamp_scroll_and_follow();
    }

    pub fn clamp_scroll_and_follow(&mut self) {
        let total = self.filtered_indices.len();
        let vh = self.viewport_height.max(1);
        let max_scroll = total.saturating_sub(vh);
        if self.follow && self.can_follow_current_mode() {
            self.scroll_offset = max_scroll;
            self.buffer.reset_new_while_paused();
        } else if self.scroll_offset > max_scroll {
            self.scroll_offset = max_scroll;
        }
    }

    pub fn can_follow_current_mode(&self) -> bool {
        match self.active_deployment() {
            Some(d) if d.status.is_live() => true,
            Some(d) if d.status.is_building() => self.mode == LogMode::Build,
            _ => false,
        }
    }

    pub fn is_waiting_for_live_runtime(&self) -> bool {
        match self.active_deployment() {
            Some(d) if d.status.is_building() => {
                self.mode != LogMode::Build && self.capabilities.for_mode(self.mode).is_supported()
            }
            _ => false,
        }
    }

    pub fn is_never_went_live_runtime(&self) -> bool {
        match self.active_deployment() {
            Some(d) if d.status.never_went_live() => {
                self.mode != LogMode::Build && self.capabilities.for_mode(self.mode).is_supported()
            }
            _ => false,
        }
    }

    pub fn max_history_cursor(&self) -> usize {
        if self.has_more_deploys || self.deploy_load_error.is_some() {
            self.deployments.len()
        } else {
            self.deployments.len().saturating_sub(1)
        }
    }

    pub fn sync_history_scroll(&mut self) {
        if self.history_cursor < self.history_scroll {
            self.history_scroll = self.history_cursor;
        } else if self.history_cursor >= self.history_scroll + HISTORY_VISIBLE_ROWS {
            let max_row = self.deployments.len().saturating_sub(HISTORY_VISIBLE_ROWS);
            let desired = self.history_cursor + 1 - HISTORY_VISIBLE_ROWS;
            self.history_scroll = desired.min(max_row);
        }
    }
}

/// Side effects emitted by the pure reducer for the Tokio runtime to execute.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Effect {
    FetchAllServices {
        request_id: RequestId,
    },
    FetchDeployments {
        request_id: RequestId,
        service: ServiceSummary,
        cursor: Option<String>,
        limit: usize,
        is_load_more: bool,
    },
    FetchLogs {
        request_id: RequestId,
        target: LogRequestTarget,
        service: ServiceSummary,
        deployment: Deployment,
        query: LogQuery,
    },
    OpenUrl(String),
    ExportLogs {
        path: PathBuf,
        content: String,
    },
}

/// All inputs entering the application reducer.
#[derive(Debug, Clone)]
pub enum AppEvent {
    Key(KeyEvent),
    Resize(u16, u16),
    Tick,
    ServicesLoaded {
        request_id: RequestId,
        results: Vec<(
            ProviderKind,
            String,
            Result<Vec<ServiceSummary>, ProviderError>,
        )>,
        latency_ms: u64,
    },
    DeploymentsLoaded {
        request_id: RequestId,
        service_id: String,
        is_load_more: bool,
        result: Result<DeploymentPage, ProviderError>,
        latency_ms: u64,
    },
    LogsLoaded {
        request_id: RequestId,
        target: LogRequestTarget,
        is_backfill: bool,
        result: Result<LogPage, ProviderError>,
        latency_ms: u64,
    },
    ExportCompleted(Result<PathBuf, String>),
    UrlOpenResult(Result<(), String>),
}

/// Complete application state owned by the reducer.
pub struct AppState {
    pub config: Config,
    pub accounts: Vec<AccountConfig>,
    pub registry: ProviderRegistry,
    pub demo_mode: bool,
    pub screen: Screen,
    pub provider_select_idx: usize,
    pub theme: Theme,
    pub help_open: bool,
    pub should_quit: bool,
    pub terminal_size: (u16, u16),
    pub toast: Option<Toast>,
    pub services: ServicesState,
    pub history_logs: Option<HistoryLogsState>,
    pub now_inst: Instant,
    pub now_utc: DateTime<Utc>,
    next_req_id: u64,
    pub export_dir_override: Option<PathBuf>,
}

impl AppState {
    pub fn new(
        config: Config,
        accounts: Vec<AccountConfig>,
        registry: ProviderRegistry,
        demo_mode: bool,
    ) -> Self {
        let now_inst = Instant::now();
        let now_utc = Utc::now();
        let theme = Theme::from_env(config.theme);
        Self {
            config,
            accounts,
            registry,
            demo_mode,
            screen: Screen::ProviderSelect,
            provider_select_idx: 0,
            theme,
            help_open: false,
            should_quit: false,
            terminal_size: (TARGET_TERM_WIDTH, TARGET_TERM_HEIGHT),
            toast: None,
            services: ServicesState::new(now_inst),
            history_logs: None,
            now_inst,
            now_utc,
            next_req_id: 1,
            export_dir_override: None,
        }
    }

    pub fn next_request_id(&mut self) -> RequestId {
        let id = RequestId(self.next_req_id);
        self.next_req_id += 1;
        id
    }

    pub fn set_toast(&mut self, message: impl Into<String>, kind: ToastKind) {
        self.toast = Some(Toast {
            message: message.into(),
            kind,
            expires_at: self.now_inst + Duration::from_secs(5),
        });
    }

    pub fn active_toast(&self) -> Option<&Toast> {
        self.toast.as_ref().filter(|t| self.now_inst < t.expires_at)
    }

    pub fn start_initial_load(&mut self) -> Vec<Effect> {
        if self.accounts.is_empty() {
            return Vec::new();
        }
        let req_id = self.next_request_id();
        self.services.refreshing = true;
        self.services.active_refresh_req_id = Some(req_id);
        vec![Effect::FetchAllServices { request_id: req_id }]
    }

    pub fn handle_event(&mut self, event: AppEvent) -> Vec<Effect> {
        self.now_inst = Instant::now();
        self.now_utc = Utc::now();
        self.handle_event_with_clock(event, self.now_inst, self.now_utc)
    }

    pub fn handle_event_with_clock(
        &mut self,
        event: AppEvent,
        now_inst: Instant,
        now_utc: DateTime<Utc>,
    ) -> Vec<Effect> {
        self.now_inst = now_inst;
        self.now_utc = now_utc;

        if let Some(t) = &self.toast {
            if now_inst >= t.expires_at {
                self.toast = None;
            }
        }

        match event {
            AppEvent::Resize(w, h) => {
                self.terminal_size = (w, h);
                Vec::new()
            }
            AppEvent::Tick => self.handle_tick(),
            AppEvent::Key(key) => self.handle_key(key),
            AppEvent::ServicesLoaded {
                request_id,
                results,
                latency_ms,
            } => self.handle_services_loaded(request_id, results, latency_ms),
            AppEvent::DeploymentsLoaded {
                request_id,
                service_id,
                is_load_more,
                result,
                latency_ms,
            } => self.handle_deployments_loaded(
                request_id,
                service_id,
                is_load_more,
                result,
                latency_ms,
            ),
            AppEvent::LogsLoaded {
                request_id,
                target,
                is_backfill,
                result,
                latency_ms,
            } => self.handle_logs_loaded(request_id, target, is_backfill, result, latency_ms),
            AppEvent::ExportCompleted(res) => {
                match res {
                    Ok(path) => self.set_toast(
                        format!("exported logs to {}", path.display()),
                        ToastKind::Info,
                    ),
                    Err(err) => self.set_toast(format!("export failed: {err}"), ToastKind::Error),
                }
                Vec::new()
            }
            AppEvent::UrlOpenResult(res) => {
                if let Err(err) = res {
                    self.set_toast(format!("failed to open browser: {err}"), ToastKind::Warn);
                }
                Vec::new()
            }
        }
    }

    fn handle_tick(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();

        match self.screen {
            Screen::ProviderSelect | Screen::Services => {
                let interval = Duration::from_secs(self.config.polling.services_interval_secs);
                if !self.accounts.is_empty()
                    && !self.services.refreshing
                    && self.now_inst.duration_since(self.services.last_poll_at) >= interval
                {
                    let request_id = self.next_request_id();
                    self.services.refreshing = true;
                    self.services.active_refresh_req_id = Some(request_id);
                    self.services.last_poll_at = self.now_inst;
                    effects.push(Effect::FetchAllServices { request_id });
                }
            }
            Screen::HistoryLogs => {
                let mut should_poll_logs = false;
                let mut should_refresh_building_status = false;

                if let Some(hl) = &mut self.history_logs {
                    if let Some(dep) = hl.active_deployment() {
                        let is_active = dep.status.is_active();
                        let is_live = dep.status.is_live();
                        let is_building = dep.status.is_building();
                        if !is_active {
                            if !matches!(hl.poll_state, PollState::Historical) {
                                hl.poll_state = PollState::Historical;
                            }
                        } else if hl.poll_state.is_in_backoff() {
                            if !hl.live_poll_in_flight && hl.poll_state.retry_due(self.now_inst) {
                                should_poll_logs = true;
                            }
                        } else if hl.follow
                            && !hl.live_poll_in_flight
                            && (is_live || hl.mode == LogMode::Build)
                            && self.now_inst.duration_since(hl.last_poll_trigger)
                                >= Duration::from_secs(hl.poll_interval_secs)
                        {
                            should_poll_logs = true;
                        }

                        if is_building
                            && hl.active_status_refresh_req_id.is_none()
                            && self.now_inst.duration_since(hl.last_status_check)
                                >= Duration::from_secs(2)
                        {
                            should_refresh_building_status = true;
                            hl.last_status_check = self.now_inst;
                        }
                    }
                }

                if should_poll_logs {
                    if let Some(eff) = self.build_live_log_poll_effect() {
                        effects.push(eff);
                    }
                }
                if should_refresh_building_status {
                    let req_id = self.next_request_id();
                    if let Some(hl) = &mut self.history_logs {
                        hl.active_deploy_req_id = req_id;
                        hl.active_status_refresh_req_id = Some(req_id);
                        effects.push(Effect::FetchDeployments {
                            request_id: req_id,
                            service: hl.service.clone(),
                            cursor: None,
                            limit: HISTORY_PAGE_SIZE,
                            is_load_more: false,
                        });
                    }
                }
            }
        }

        effects
    }

    fn handle_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return Vec::new();
        }

        if self.help_open {
            match key.code {
                KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') => {
                    self.help_open = false;
                }
                _ => {}
            }
            return Vec::new();
        }

        match self.screen {
            Screen::ProviderSelect => self.handle_provider_select_key(key),
            Screen::Services => self.handle_services_key(key),
            Screen::HistoryLogs => self.handle_history_logs_key(key),
        }
    }

    fn enter_services_for_choice(&mut self, idx: usize) {
        let clamped = idx.min(PROVIDER_CHOICES.len() - 1);
        self.provider_select_idx = clamped;
        self.services.provider_filter = PROVIDER_CHOICES[clamped];
        self.services.selected_idx = 0;
        self.services.clamp_selection();
        self.screen = Screen::Services;
    }

    fn handle_provider_select_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let max_idx = PROVIDER_CHOICES.len() - 1;
        match key.code {
            KeyCode::Char('q') => {
                self.should_quit = true;
                Vec::new()
            }
            KeyCode::Char('?') => {
                self.help_open = true;
                Vec::new()
            }
            KeyCode::Char('t') => {
                let next_kind = self.theme.kind.next();
                self.theme = Theme::new(next_kind, self.theme.no_color);
                self.set_toast(format!("theme: {}", next_kind.name()), ToastKind::Info);
                Vec::new()
            }
            KeyCode::Char('s') => {
                self.services.status_filter = match self.services.status_filter {
                    None => Some(StatusFilter::Live),
                    Some(cur) => cur.next(),
                };
                self.services.clamp_selection();
                Vec::new()
            }
            KeyCode::Char('S') => {
                self.services.sort_by = self.services.sort_by.next();
                self.services.clamp_selection();
                Vec::new()
            }
            KeyCode::Char('x') => {
                self.services.provider_filter = None;
                self.services.env_filter = None;
                self.services.status_filter = None;
                self.services.search_input.clear();
                self.services.clamp_selection();
                self.set_toast("cleared all filters", ToastKind::Info);
                Vec::new()
            }
            KeyCode::Char('r') => {
                if self.accounts.is_empty() {
                    self.set_toast(
                        "no accounts configured · run `lazydeploy provider add` or `--demo`",
                        ToastKind::Warn,
                    );
                    return Vec::new();
                }
                let request_id = self.next_request_id();
                self.services.refreshing = true;
                self.services.active_refresh_req_id = Some(request_id);
                self.services.last_poll_at = self.now_inst;
                vec![Effect::FetchAllServices { request_id }]
            }
            KeyCode::Char('j') | KeyCode::Down | KeyCode::Char('l') | KeyCode::Right => {
                if self.provider_select_idx < max_idx {
                    self.provider_select_idx += 1;
                }
                Vec::new()
            }
            KeyCode::Char('k') | KeyCode::Up | KeyCode::Char('h') | KeyCode::Left => {
                self.provider_select_idx = self.provider_select_idx.saturating_sub(1);
                Vec::new()
            }
            KeyCode::Char('g') => {
                self.provider_select_idx = 0;
                Vec::new()
            }
            KeyCode::Char('G') => {
                self.provider_select_idx = max_idx;
                Vec::new()
            }
            KeyCode::Char(c @ '1'..='5') => {
                let idx = (c as usize) - ('1' as usize);
                self.enter_services_for_choice(idx);
                Vec::new()
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                self.enter_services_for_choice(self.provider_select_idx);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn handle_services_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if self.services.search_focused {
            match key.code {
                KeyCode::Esc | KeyCode::Enter => {
                    self.services.search_focused = false;
                }
                KeyCode::Backspace => {
                    self.services.search_input.backspace();
                    self.services.clamp_selection();
                }
                KeyCode::Delete => {
                    self.services.search_input.delete();
                    self.services.clamp_selection();
                }
                KeyCode::Left => self.services.search_input.move_left(),
                KeyCode::Right => self.services.search_input.move_right(),
                KeyCode::Home => self.services.search_input.move_home(),
                KeyCode::End => self.services.search_input.move_end(),
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.services.search_input.clear();
                    self.services.clamp_selection();
                }
                KeyCode::Char(c) => {
                    self.services.search_input.insert_char(c);
                    self.services.clamp_selection();
                }
                _ => {}
            }
            return Vec::new();
        }

        match key.code {
            KeyCode::Char('q') => {
                self.should_quit = true;
                Vec::new()
            }
            KeyCode::Esc => {
                self.provider_select_idx = PROVIDER_CHOICES
                    .iter()
                    .position(|p| *p == self.services.provider_filter)
                    .unwrap_or(0);
                self.screen = Screen::ProviderSelect;
                Vec::new()
            }
            KeyCode::Char('?') => {
                self.help_open = true;
                Vec::new()
            }
            KeyCode::Char('t') => {
                let next_kind = self.theme.kind.next();
                self.theme = Theme::new(next_kind, self.theme.no_color);
                self.set_toast(format!("theme: {}", next_kind.name()), ToastKind::Info);
                Vec::new()
            }
            KeyCode::Char('/') => {
                self.services.search_focused = true;
                Vec::new()
            }
            KeyCode::Char('p') => {
                self.services.provider_filter = match self.services.provider_filter {
                    None => Some(ProviderKind::Vercel),
                    Some(ProviderKind::Vercel) => Some(ProviderKind::Render),
                    Some(ProviderKind::Render) => Some(ProviderKind::Fly),
                    Some(ProviderKind::Fly) => Some(ProviderKind::Railway),
                    Some(ProviderKind::Railway) => None,
                };
                self.services.clamp_selection();
                Vec::new()
            }
            KeyCode::Char('e') => {
                let envs = self.services.distinct_environments();
                if envs.is_empty() {
                    self.services.env_filter = None;
                } else {
                    self.services.env_filter = match &self.services.env_filter {
                        None => envs.first().cloned(),
                        Some(cur) => {
                            let idx = envs.iter().position(|e| e == cur);
                            match idx {
                                Some(i) if i + 1 < envs.len() => Some(envs[i + 1].clone()),
                                _ => None,
                            }
                        }
                    };
                }
                self.services.clamp_selection();
                Vec::new()
            }
            KeyCode::Char('s') => {
                self.services.status_filter = match self.services.status_filter {
                    None => Some(StatusFilter::Live),
                    Some(cur) => cur.next(),
                };
                self.services.clamp_selection();
                Vec::new()
            }
            KeyCode::Char('S') => {
                self.services.sort_by = self.services.sort_by.next();
                self.services.clamp_selection();
                Vec::new()
            }
            KeyCode::Char('x') => {
                self.services.provider_filter = None;
                self.services.env_filter = None;
                self.services.status_filter = None;
                self.services.search_input.clear();
                self.services.clamp_selection();
                self.set_toast("cleared all filters", ToastKind::Info);
                Vec::new()
            }
            KeyCode::Char('r') => {
                if self.accounts.is_empty() {
                    self.set_toast(
                        "no accounts configured · run `lazydeploy provider add` or `--demo`",
                        ToastKind::Warn,
                    );
                    return Vec::new();
                }
                let request_id = self.next_request_id();
                self.services.refreshing = true;
                self.services.active_refresh_req_id = Some(request_id);
                self.services.last_poll_at = self.now_inst;
                vec![Effect::FetchAllServices { request_id }]
            }
            KeyCode::Char('j') | KeyCode::Down => {
                let len = self.services.filtered_services().len();
                if len > 0 && self.services.selected_idx + 1 < len {
                    self.services.selected_idx += 1;
                }
                Vec::new()
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.services.selected_idx = self.services.selected_idx.saturating_sub(1);
                Vec::new()
            }
            KeyCode::Char('g') => {
                self.services.selected_idx = 0;
                Vec::new()
            }
            KeyCode::Char('G') => {
                let len = self.services.filtered_services().len();
                if len > 0 {
                    self.services.selected_idx = len - 1;
                }
                Vec::new()
            }
            KeyCode::Char('o') => {
                if let Some(svc) = self.services.selected_service() {
                    vec![Effect::OpenUrl(svc.dashboard_url.clone())]
                } else {
                    Vec::new()
                }
            }
            KeyCode::Enter => {
                let Some(svc) = self.services.selected_service().cloned() else {
                    return Vec::new();
                };
                self.open_history_logs_for_service(svc)
            }
            _ => Vec::new(),
        }
    }

    pub fn open_history_logs_for_service(&mut self, service: ServiceSummary) -> Vec<Effect> {
        let caps = self.registry.capabilities(service.provider);
        let req_id = self.next_request_id();
        let mut hl = HistoryLogsState::new(
            service.clone(),
            caps,
            self.config.log.max_lines,
            self.config.polling.logs_interval_secs,
            self.now_inst,
        );
        hl.active_deploy_req_id = req_id;
        self.history_logs = Some(hl);
        self.screen = Screen::HistoryLogs;
        vec![Effect::FetchDeployments {
            request_id: req_id,
            service,
            cursor: None,
            limit: HISTORY_PAGE_SIZE,
            is_load_more: false,
        }]
    }

    fn handle_history_logs_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(hl) = &mut self.history_logs else {
            self.screen = Screen::Services;
            return Vec::new();
        };

        if hl.filter_focused {
            let mut pattern_changed = false;
            match key.code {
                KeyCode::Esc | KeyCode::Enter => {
                    hl.filter_focused = false;
                }
                KeyCode::Backspace => {
                    pattern_changed = hl.filter_input.backspace();
                }
                KeyCode::Delete => {
                    pattern_changed = hl.filter_input.delete();
                }
                KeyCode::Left => hl.filter_input.move_left(),
                KeyCode::Right => hl.filter_input.move_right(),
                KeyCode::Home => hl.filter_input.move_home(),
                KeyCode::End => hl.filter_input.move_end(),
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    pattern_changed = hl.filter_input.clear();
                }
                KeyCode::Char(c) => {
                    pattern_changed = hl.filter_input.insert_char(c);
                }
                _ => {}
            }
            if pattern_changed {
                let pat = hl.filter_input.value().to_string();
                hl.filter.update_pattern(&pat);
                hl.rebuild_filtered_indices();
            }
            return Vec::new();
        }

        // Global Stage 1 keys (valid in either pane). Note: NO D/R/T/E/C mutation keys!
        match key.code {
            KeyCode::Char('q') => {
                self.should_quit = true;
                return Vec::new();
            }
            KeyCode::Esc => {
                self.screen = Screen::Services;
                self.history_logs = None;
                return Vec::new();
            }
            KeyCode::Tab => {
                hl.pane = match hl.pane {
                    Stage1Pane::Deployments => Stage1Pane::Logs,
                    Stage1Pane::Logs => Stage1Pane::Deployments,
                };
                return Vec::new();
            }
            KeyCode::Char('?') => {
                self.help_open = true;
                return Vec::new();
            }
            KeyCode::Char('t') => {
                let next_kind = self.theme.kind.next();
                self.theme = Theme::new(next_kind, self.theme.no_color);
                self.set_toast(format!("theme: {}", next_kind.name()), ToastKind::Info);
                return Vec::new();
            }
            KeyCode::Char('/') => {
                hl.filter_focused = true;
                return Vec::new();
            }
            KeyCode::Char('c') => {
                hl.filter.toggle_case_sensitive();
                hl.rebuild_filtered_indices();
                return Vec::new();
            }
            KeyCode::Char('x') => {
                hl.filter.toggle_regex();
                hl.rebuild_filtered_indices();
                return Vec::new();
            }
            KeyCode::Char('v') => {
                hl.filter.toggle_invert();
                hl.rebuild_filtered_indices();
                return Vec::new();
            }
            KeyCode::Char('1') => return self.switch_log_mode(LogMode::Build),
            KeyCode::Char('2') => return self.switch_log_mode(LogMode::Runtime),
            KeyCode::Char('3') => return self.switch_log_mode(LogMode::Http),
            KeyCode::Char('e') => return self.export_current_logs(),
            KeyCode::Char('o') => {
                let url = hl
                    .active_deployment()
                    .map(|d| d.dashboard_url.clone())
                    .unwrap_or_else(|| hl.service.dashboard_url.clone());
                return vec![Effect::OpenUrl(url)];
            }
            KeyCode::Char('r') => {
                let deploy_req = self.next_request_id();
                let mut effects = Vec::new();
                if let Some(hl) = &mut self.history_logs {
                    hl.active_deploy_req_id = deploy_req;
                    effects.push(Effect::FetchDeployments {
                        request_id: deploy_req,
                        service: hl.service.clone(),
                        cursor: None,
                        limit: HISTORY_PAGE_SIZE,
                        is_load_more: false,
                    });
                }
                if let Some(log_eff) = self.build_live_log_poll_effect() {
                    effects.push(log_eff);
                }
                return effects;
            }
            _ => {}
        }

        // Pane-specific keys
        let pane = self
            .history_logs
            .as_ref()
            .map(|h| h.pane)
            .unwrap_or(Stage1Pane::Logs);
        match pane {
            Stage1Pane::Deployments => self.handle_history_pane_key(key),
            Stage1Pane::Logs => self.handle_logs_pane_key(key),
        }
    }

    fn handle_history_pane_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                let mut select_idx = None;
                if let Some(hl) = &mut self.history_logs {
                    let max_c = hl.max_history_cursor();
                    if hl.history_cursor < max_c {
                        hl.history_cursor += 1;
                        hl.sync_history_scroll();
                        if hl.history_cursor < hl.deployments.len()
                            && hl.history_cursor != hl.active_deployment_idx
                        {
                            select_idx = Some(hl.history_cursor);
                        }
                    }
                }
                if let Some(idx) = select_idx {
                    return self.select_deployment(idx);
                }
                Vec::new()
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let mut select_idx = None;
                if let Some(hl) = &mut self.history_logs {
                    if hl.history_cursor > 0 {
                        hl.history_cursor -= 1;
                        hl.sync_history_scroll();
                        if hl.history_cursor < hl.deployments.len()
                            && hl.history_cursor != hl.active_deployment_idx
                        {
                            select_idx = Some(hl.history_cursor);
                        }
                    }
                }
                if let Some(idx) = select_idx {
                    return self.select_deployment(idx);
                }
                Vec::new()
            }
            KeyCode::Char('b') => self.trigger_load_more_deployments(),
            KeyCode::Enter => {
                let on_older_row = self
                    .history_logs
                    .as_ref()
                    .map(|hl| hl.history_cursor >= hl.deployments.len())
                    .unwrap_or(false);
                if on_older_row {
                    return self.trigger_load_more_deployments();
                }
                if let Some(hl) = &mut self.history_logs {
                    hl.pane = Stage1Pane::Logs;
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn handle_logs_pane_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(hl) = &mut self.history_logs else {
            return Vec::new();
        };

        let vh = hl.viewport_height.max(1);
        let max_scroll = hl.filtered_indices.len().saturating_sub(vh);
        let can_follow = hl.can_follow_current_mode();

        match key.code {
            KeyCode::Char('k') | KeyCode::Up => {
                if hl.scroll_offset > 0 {
                    hl.scroll_offset -= 1;
                }
                if can_follow {
                    hl.follow = false;
                }
                Vec::new()
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if hl.scroll_offset < max_scroll {
                    hl.scroll_offset += 1;
                }
                if can_follow && hl.scroll_offset >= max_scroll {
                    hl.follow = true;
                    hl.buffer.reset_new_while_paused();
                }
                Vec::new()
            }
            KeyCode::PageUp => {
                hl.scroll_offset = hl.scroll_offset.saturating_sub(vh);
                if can_follow {
                    hl.follow = false;
                }
                Vec::new()
            }
            KeyCode::PageDown | KeyCode::Char(' ') => {
                hl.scroll_offset = (hl.scroll_offset + vh).min(max_scroll);
                if can_follow && hl.scroll_offset >= max_scroll {
                    hl.follow = true;
                    hl.buffer.reset_new_while_paused();
                }
                Vec::new()
            }
            KeyCode::Char('g') => {
                hl.scroll_offset = 0;
                if can_follow {
                    hl.follow = false;
                }
                Vec::new()
            }
            KeyCode::Char('G') => {
                hl.scroll_offset = max_scroll;
                if can_follow {
                    hl.follow = true;
                    hl.buffer.reset_new_while_paused();
                }
                Vec::new()
            }
            KeyCode::Char('f') => {
                if !can_follow {
                    self.set_toast(
                        "follow is unavailable for non-live deployments",
                        ToastKind::Warn,
                    );
                    return Vec::new();
                }
                hl.follow = !hl.follow;
                if hl.follow {
                    hl.scroll_offset = max_scroll;
                    hl.buffer.reset_new_while_paused();
                }
                Vec::new()
            }
            KeyCode::Char('b') => self.trigger_backfill_logs(),
            _ => Vec::new(),
        }
    }

    fn switch_log_mode(&mut self, mode: LogMode) -> Vec<Effect> {
        let Some(hl) = &self.history_logs else {
            return Vec::new();
        };
        if let Some(reason) = hl.capabilities.for_mode(mode).reason() {
            self.set_toast(reason, ToastKind::Warn);
            return Vec::new();
        }
        if hl.mode == mode {
            return Vec::new();
        }
        if let Some(hl) = &mut self.history_logs {
            hl.mode = mode;
            hl.buffer.clear();
            hl.filtered_indices.clear();
            hl.scroll_offset = 0;
            hl.follow = hl.can_follow_current_mode();
            hl.backfill_cursor = None;
            hl.has_older_logs = true;
            hl.backfill_in_flight = false;
            hl.live_poll_in_flight = false;
            hl.active_backfill_req_id = None;
            hl.was_in_backoff = false;
            hl.poll_state = if hl.is_active_deployment_live_or_building() {
                PollState::Ok {
                    poll_interval_secs: hl.poll_interval_secs,
                    last_success_at: None,
                }
            } else {
                PollState::Historical
            };
        }
        self.trigger_initial_log_fetch()
    }

    fn select_deployment(&mut self, idx: usize) -> Vec<Effect> {
        let Some(hl) = &mut self.history_logs else {
            return Vec::new();
        };
        if idx >= hl.deployments.len() {
            return Vec::new();
        }
        hl.active_deployment_idx = idx;
        hl.mode = hl.default_mode_for_active_deployment();
        hl.buffer.clear();
        hl.filtered_indices.clear();
        hl.scroll_offset = 0;
        hl.follow = hl.can_follow_current_mode();
        hl.backfill_cursor = None;
        hl.has_older_logs = true;
        hl.backfill_in_flight = false;
        hl.live_poll_in_flight = false;
        hl.active_backfill_req_id = None;
        hl.was_in_backoff = false;
        hl.poll_state = if hl.is_active_deployment_live_or_building() {
            PollState::Ok {
                poll_interval_secs: hl.poll_interval_secs,
                last_success_at: None,
            }
        } else {
            PollState::Historical
        };
        self.trigger_initial_log_fetch()
    }

    fn trigger_load_more_deployments(&mut self) -> Vec<Effect> {
        let req_id = self.next_request_id();
        let Some(hl) = &mut self.history_logs else {
            return Vec::new();
        };
        if hl.loading_more_deploys || (!hl.has_more_deploys && hl.deploy_load_error.is_none()) {
            return Vec::new();
        }
        hl.loading_more_deploys = true;
        hl.deploy_load_error = None;
        hl.active_load_more_req_id = Some(req_id);
        vec![Effect::FetchDeployments {
            request_id: req_id,
            service: hl.service.clone(),
            cursor: hl.next_deploy_cursor.clone(),
            limit: HISTORY_PAGE_SIZE,
            is_load_more: true,
        }]
    }

    fn trigger_initial_log_fetch(&mut self) -> Vec<Effect> {
        let req_id = self.next_request_id();
        let Some(hl) = &mut self.history_logs else {
            return Vec::new();
        };
        let (Some(deployment), Some(target)) =
            (hl.active_deployment().cloned(), hl.current_target())
        else {
            return Vec::new();
        };
        if hl.is_waiting_for_live_runtime() || hl.is_never_went_live_runtime() {
            return Vec::new();
        }
        hl.active_log_req_id = req_id;
        hl.live_poll_in_flight = true;
        hl.last_poll_trigger = self.now_inst;
        vec![Effect::FetchLogs {
            request_id: req_id,
            target,
            service: hl.service.clone(),
            deployment,
            query: LogQuery {
                cursor: None,
                since: None,
                before: None,
                limit: LOG_INITIAL_LIMIT,
                is_backfill: false,
            },
        }]
    }

    fn build_live_log_poll_effect(&mut self) -> Option<Effect> {
        let req_id = self.next_request_id();
        let hl = self.history_logs.as_mut()?;
        let deployment = hl.active_deployment()?.clone();
        let target = hl.current_target()?;
        if hl.live_poll_in_flight
            || hl.is_waiting_for_live_runtime()
            || hl.is_never_went_live_runtime()
        {
            return None;
        }
        let since = hl.buffer.newest_entry().map(|e| e.timestamp);
        hl.active_log_req_id = req_id;
        hl.live_poll_in_flight = true;
        hl.last_poll_trigger = self.now_inst;
        Some(Effect::FetchLogs {
            request_id: req_id,
            target,
            service: hl.service.clone(),
            deployment,
            query: LogQuery {
                cursor: None,
                since,
                before: None,
                limit: LOG_INITIAL_LIMIT,
                is_backfill: false,
            },
        })
    }

    fn trigger_backfill_logs(&mut self) -> Vec<Effect> {
        let req_id = self.next_request_id();
        let Some(hl) = &mut self.history_logs else {
            return Vec::new();
        };
        if !hl.has_older_logs {
            self.set_toast("reached the start of retained logs", ToastKind::Info);
            return Vec::new();
        }
        if hl.buffer.is_full() {
            self.set_toast(
                "buffer full · raise log.max_lines to load older lines",
                ToastKind::Warn,
            );
            return Vec::new();
        }
        if hl.backfill_in_flight {
            return Vec::new();
        }
        let (Some(deployment), Some(target)) =
            (hl.active_deployment().cloned(), hl.current_target())
        else {
            return Vec::new();
        };
        if hl.is_waiting_for_live_runtime() || hl.is_never_went_live_runtime() {
            return Vec::new();
        }

        hl.follow = false;
        hl.backfill_in_flight = true;
        hl.active_backfill_req_id = Some(req_id);
        let before = hl.buffer.oldest_entry().map(|e| e.timestamp);
        vec![Effect::FetchLogs {
            request_id: req_id,
            target,
            service: hl.service.clone(),
            deployment,
            query: LogQuery {
                cursor: hl.backfill_cursor.clone(),
                since: None,
                before,
                limit: LOG_BACKFILL_LIMIT,
                is_backfill: true,
            },
        }]
    }

    fn export_current_logs(&mut self) -> Vec<Effect> {
        let Some(hl) = &self.history_logs else {
            return Vec::new();
        };
        let base_dir = self
            .export_dir_override
            .clone()
            .unwrap_or_else(|| data_dir().join("exports"));
        let filename = format!(
            "{}-{}-{}.log",
            hl.service.provider.slug(),
            sanitize_filename(&hl.service.name),
            hl.mode.label()
        );
        let path = base_dir.join(filename);
        let mut content = String::new();
        for entry in hl.buffer.entries() {
            let safe_msg = redact_text(&entry.message);
            content.push_str(&format!(
                "{}  {}  {}  {}  {}\n",
                entry.timestamp.format("%H:%M:%S"),
                entry.level.label_5col(),
                entry.provider_label,
                entry.source,
                safe_msg
            ));
        }
        vec![Effect::ExportLogs { path, content }]
    }

    fn handle_services_loaded(
        &mut self,
        request_id: RequestId,
        results: Vec<(
            ProviderKind,
            String,
            Result<Vec<ServiceSummary>, ProviderError>,
        )>,
        latency_ms: u64,
    ) -> Vec<Effect> {
        if self.services.active_refresh_req_id != Some(request_id) {
            return Vec::new();
        }

        self.services.active_refresh_req_id = None;
        self.services.refreshing = false;
        self.services.last_latency_ms = Some(latency_ms);
        self.services.last_poll_at = self.now_inst;

        for (provider, account, res) in results {
            match res {
                Ok(new_svcs) => {
                    self.services
                        .provider_errors
                        .remove(&(provider, account.clone()));
                    self.services
                        .services
                        .retain(|s| !(s.provider == provider && s.account == account));
                    self.services.services.extend(new_svcs);
                }
                Err(err) => {
                    self.services
                        .provider_errors
                        .insert((provider, account.clone()), err);
                    for s in &mut self.services.services {
                        if s.provider == provider && s.account == account {
                            s.stale = true;
                        }
                    }
                }
            }
        }

        self.services.services.sort_by(|a, b| {
            a.provider
                .cmp(&b.provider)
                .then_with(|| a.account.cmp(&b.account))
                .then_with(|| a.name.cmp(&b.name))
        });
        self.services.clamp_selection();
        Vec::new()
    }

    fn handle_deployments_loaded(
        &mut self,
        request_id: RequestId,
        service_id: String,
        is_load_more: bool,
        result: Result<DeploymentPage, ProviderError>,
        latency_ms: u64,
    ) -> Vec<Effect> {
        let Some(hl) = &mut self.history_logs else {
            return Vec::new();
        };
        if hl.service.id != service_id {
            return Vec::new();
        }
        if is_load_more {
            if hl.active_load_more_req_id != Some(request_id) {
                return Vec::new();
            }
            hl.loading_more_deploys = false;
            hl.active_load_more_req_id = None;
            match result {
                Ok(page) => {
                    hl.deploy_load_error = None;
                    hl.has_more_deploys = page.has_more;
                    hl.next_deploy_cursor = page.next_cursor;
                    for item in page.items {
                        if !hl.deployments.iter().any(|d| d.id == item.id) {
                            hl.deployments.push(item);
                        }
                    }
                    hl.last_fetch_latency_ms = Some(latency_ms);
                }
                Err(err) => {
                    hl.deploy_load_error = Some(err.to_string());
                }
            }
            return Vec::new();
        }

        let is_status_refresh = hl.active_status_refresh_req_id == Some(request_id);
        if is_status_refresh {
            hl.active_status_refresh_req_id = None;
        }
        if hl.active_deploy_req_id != request_id {
            return Vec::new();
        }
        let was_initial = hl.loading_initial_deploys;
        hl.loading_initial_deploys = false;
        hl.last_fetch_latency_ms = Some(latency_ms);

        match result {
            Ok(page) => {
                hl.deploy_load_error = None;
                if was_initial {
                    hl.deployments = page.items;
                    hl.next_deploy_cursor = page.next_cursor;
                    hl.has_more_deploys = page.has_more;
                    hl.active_deployment_idx = 0;
                    hl.history_cursor = 0;
                    hl.mode = hl.default_mode_for_active_deployment();
                    hl.follow = hl.can_follow_current_mode();
                    if !hl.is_active_deployment_live_or_building() {
                        hl.poll_state = PollState::Historical;
                    }
                    return self.trigger_initial_log_fetch();
                } else {
                    // Refreshing top deployments (e.g., watching Building -> Live transition)
                    let mut became_live = false;
                    for fresh in page.items {
                        if let Some(existing) = hl.deployments.iter_mut().find(|d| d.id == fresh.id)
                        {
                            if existing.status.is_building() && fresh.status.is_live() {
                                became_live = true;
                            }
                            *existing = fresh;
                        }
                    }
                    if became_live {
                        if let Some(hl) = &mut self.history_logs {
                            let next_mode = hl.capabilities.default_mode();
                            if hl.mode != next_mode {
                                hl.mode = next_mode;
                                hl.buffer.clear();
                                hl.filtered_indices.clear();
                                hl.scroll_offset = 0;
                            }
                            hl.follow = hl.can_follow_current_mode();
                            hl.poll_state = PollState::Ok {
                                poll_interval_secs: hl.poll_interval_secs,
                                last_success_at: Some(self.now_utc),
                            };
                        }
                        self.set_toast(
                            "deployment is live · runtime logs started",
                            ToastKind::Info,
                        );
                        return self.trigger_initial_log_fetch();
                    }
                }
            }
            Err(err) => {
                hl.deploy_load_error = Some(err.to_string());
            }
        }
        Vec::new()
    }

    fn handle_logs_loaded(
        &mut self,
        request_id: RequestId,
        target: LogRequestTarget,
        is_backfill: bool,
        result: Result<LogPage, ProviderError>,
        latency_ms: u64,
    ) -> Vec<Effect> {
        let Some(hl) = &mut self.history_logs else {
            return Vec::new();
        };
        if hl.current_target().as_ref() != Some(&target) {
            return Vec::new();
        }

        if is_backfill {
            if hl.active_backfill_req_id != Some(request_id) {
                return Vec::new();
            }
            hl.backfill_in_flight = false;
            hl.active_backfill_req_id = None;
            match result {
                Ok(page) => {
                    hl.last_fetch_latency_ms = Some(latency_ms);
                    hl.backfill_cursor = page.next_cursor;
                    hl.has_older_logs = page.has_older;
                    if page.entries.is_empty() && !page.has_older {
                        self.set_toast("reached the start of retained logs", ToastKind::Info);
                        return Vec::new();
                    }
                    match hl.buffer.try_prepend_older(page.entries) {
                        Ok(prepended) => {
                            let matching_prepended =
                                prepended.iter().filter(|e| hl.filter.matches(e)).count();
                            hl.scroll_offset = hl.scroll_offset.saturating_add(matching_prepended);
                            hl.rebuild_filtered_indices();
                            if !hl.has_older_logs {
                                self.set_toast(
                                    "reached the start of retained logs",
                                    ToastKind::Info,
                                );
                            }
                        }
                        Err(BackfillBufferFull) => {
                            self.set_toast(
                                "buffer full · raise log.max_lines to load older lines",
                                ToastKind::Warn,
                            );
                        }
                    }
                }
                Err(err) => {
                    self.set_toast(format!("backfill failed: {err}"), ToastKind::Error);
                }
            }
            return Vec::new();
        }

        if hl.active_log_req_id != request_id {
            return Vec::new();
        }
        hl.live_poll_in_flight = false;

        match result {
            Ok(page) => {
                hl.last_fetch_latency_ms = Some(latency_ms);
                let is_paused = !hl.follow && hl.can_follow_current_mode();
                let recovering = hl.was_in_backoff;
                let res = hl.buffer.push_live_batch(page.entries, is_paused, true);
                hl.rebuild_filtered_indices();
                hl.was_in_backoff = false;
                hl.poll_state = if hl.is_active_deployment_live_or_building() {
                    PollState::Ok {
                        poll_interval_secs: hl.poll_interval_secs,
                        last_success_at: Some(self.now_utc),
                    }
                } else {
                    PollState::Historical
                };
                if recovering {
                    if res.deduped > 0 {
                        self.set_toast(
                            "caught up after backoff · duplicates dropped by event id",
                            ToastKind::Info,
                        );
                    } else {
                        self.set_toast("caught up after backoff", ToastKind::Info);
                    }
                }
            }
            Err(err) => {
                let attempt = hl.poll_state.next_attempt();
                hl.was_in_backoff = true;
                match err {
                    ProviderError::RateLimited {
                        retry_after_secs,
                        message,
                    } => {
                        let dur = backoff_duration(attempt, retry_after_secs, true);
                        hl.poll_state = PollState::RateLimited {
                            attempt,
                            backoff_secs: dur.as_secs(),
                            retry_at: self.now_inst + dur,
                            message,
                        };
                    }
                    ProviderError::Timeout { message } => {
                        let dur = backoff_duration(attempt, None, true);
                        hl.poll_state = PollState::ProviderError {
                            attempt,
                            backoff_secs: dur.as_secs(),
                            retry_at: self.now_inst + dur,
                            is_timeout: true,
                            message,
                        };
                    }
                    other => {
                        let dur = backoff_duration(attempt, None, true);
                        hl.poll_state = PollState::ProviderError {
                            attempt,
                            backoff_secs: dur.as_secs(),
                            retry_at: self.now_inst + dur,
                            is_timeout: false,
                            message: other.to_string(),
                        };
                    }
                }
            }
        }
        Vec::new()
    }
}

fn status_rank(status: &crate::domain::DeploymentStatus) -> u8 {
    use crate::domain::DeploymentStatus;
    match status {
        DeploymentStatus::Failed => 0,
        DeploymentStatus::Building => 1,
        DeploymentStatus::Live => 2,
        DeploymentStatus::Stopped => 3,
        DeploymentStatus::Canceled => 4,
        DeploymentStatus::Unknown(_) => 5,
    }
}

fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}
