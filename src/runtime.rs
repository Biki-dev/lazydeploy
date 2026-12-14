use anyhow::Result;
use crossterm::{
    cursor::Show,
    event::{Event, EventStream},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use futures_util::StreamExt;
use ratatui::{backend::CrosstermBackend, Terminal};
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

use crate::app::{AppEvent, AppState, Effect, TARGET_TERM_HEIGHT, TARGET_TERM_WIDTH};
use crate::config::AccountConfig;
use crate::domain::ProviderKind;
use crate::providers::ProviderRegistry;
use crate::ui;

struct TerminalGuard {
    alternate_screen: bool,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut guard = Self {
            alternate_screen: false,
        };
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen)?;
        guard.alternate_screen = true;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        let _ = execute!(stdout, Show);
        if self.alternate_screen {
            let _ = execute!(stdout, LeaveAlternateScreen);
        }
        let _ = disable_raw_mode();
    }
}

pub async fn run_tui(mut state: AppState) -> Result<()> {
    let _terminal_guard = TerminalGuard::enter()?;
    let mut stdout = io::stdout();
    // Request 112x32 terminal dimensions on emulators supporting xterm CSI 8;h;wt.
    let _ = write!(stdout, "\x1b[8;{TARGET_TERM_HEIGHT};{TARGET_TERM_WIDTH}t");
    let _ = stdout.flush();
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    if let Ok(size) = terminal.size() {
        state.terminal_size = (size.width, size.height);
    }

    run_event_loop(&mut terminal, &mut state).await
}

async fn run_event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    state: &mut AppState,
) -> Result<()> {
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    let mut reader = EventStream::new();
    let mut tick_interval = tokio::time::interval(Duration::from_millis(250));
    let mut render_interval = tokio::time::interval(Duration::from_millis(50));

    let initial_effects = state.start_initial_load();
    spawn_effects(initial_effects, state, &tx);

    let mut dirty = true;

    loop {
        if state.should_quit {
            break;
        }

        if dirty {
            terminal.draw(|frame| ui::draw(frame, state))?;
            dirty = false;
        }

        // Wait for either terminal input, async task results, tick, or render frame.
        let ev = wait_next_event(
            &mut reader,
            &mut rx,
            &mut tick_interval,
            &mut render_interval,
        )
        .await;
        match ev {
            LoopTrigger::Term(Ok(Event::Key(key))) => {
                let effs = state.handle_event(AppEvent::Key(key));
                spawn_effects(effs, state, &tx);
                dirty = true;
            }
            LoopTrigger::Term(Ok(Event::Resize(w, h))) => {
                let effs = state.handle_event(AppEvent::Resize(w, h));
                spawn_effects(effs, state, &tx);
                dirty = true;
            }
            LoopTrigger::Term(Ok(_)) => {}
            LoopTrigger::Term(Err(_)) => {}
            LoopTrigger::App(app_ev) => {
                let effs = state.handle_event(app_ev);
                spawn_effects(effs, state, &tx);
                dirty = true;
            }
            LoopTrigger::Tick => {
                let effs = state.handle_event(AppEvent::Tick);
                spawn_effects(effs, state, &tx);
                dirty = true;
            }
            LoopTrigger::Render => {
                if dirty {
                    terminal.draw(|frame| ui::draw(frame, state))?;
                    dirty = false;
                }
            }
        }
    }

    Ok(())
}

enum LoopTrigger {
    Term(io::Result<Event>),
    App(AppEvent),
    Tick,
    Render,
}

async fn wait_next_event(
    reader: &mut EventStream,
    rx: &mut mpsc::UnboundedReceiver<AppEvent>,
    tick: &mut tokio::time::Interval,
    render: &mut tokio::time::Interval,
) -> LoopTrigger {
    use std::future::poll_fn;
    use std::task::Poll;

    poll_fn(|cx| {
        if let Poll::Ready(Some(msg)) = rx.poll_recv(cx) {
            return Poll::Ready(LoopTrigger::App(msg));
        }
        if let Poll::Ready(Some(term_ev)) = reader.poll_next_unpin(cx) {
            return Poll::Ready(LoopTrigger::Term(term_ev));
        }
        if tick.poll_tick(cx).is_ready() {
            return Poll::Ready(LoopTrigger::Tick);
        }
        if render.poll_tick(cx).is_ready() {
            return Poll::Ready(LoopTrigger::Render);
        }
        Poll::Pending
    })
    .await
}

fn spawn_effects(effects: Vec<Effect>, state: &AppState, tx: &mpsc::UnboundedSender<AppEvent>) {
    for effect in effects {
        match effect {
            Effect::FetchAllServices { request_id } => {
                let accounts = state.accounts.clone();
                let registry = state.registry.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let started = Instant::now();
                    let mut handles = Vec::with_capacity(accounts.len());
                    for account in accounts {
                        let reg = registry.clone();
                        let provider = account.provider;
                        let account_name = account.name.clone();
                        let handle_account_name = account_name.clone();
                        let handle = tokio::spawn(async move {
                            let res = match reg.get(provider) {
                                Some(adapter) => adapter.list_services(&account).await,
                                None => Err(crate::domain::ProviderError::Other {
                                    message: "unsupported provider".to_string(),
                                }),
                            };
                            (provider, account_name, res)
                        });
                        handles.push((provider, handle_account_name, handle));
                    }
                    let mut results = Vec::with_capacity(handles.len());
                    for (provider, account_name, h) in handles {
                        match h.await {
                            Ok(item) => results.push(item),
                            Err(join_error) => results.push((
                                provider,
                                account_name,
                                Err(crate::domain::ProviderError::Other {
                                    message: format!("service task failed: {join_error}"),
                                }),
                            )),
                        }
                    }
                    let latency_ms = started.elapsed().as_millis() as u64;
                    let _ = tx.send(AppEvent::ServicesLoaded {
                        request_id,
                        results,
                        latency_ms,
                    });
                });
            }
            Effect::FetchDeployments {
                request_id,
                service,
                cursor,
                limit,
                is_load_more,
            } => {
                let account = find_account(&state.accounts, service.provider, &service.account);
                let registry = state.registry.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let started = Instant::now();
                    let result = match (account, registry.get(service.provider)) {
                        (Some(acc), Some(adapter)) => {
                            adapter
                                .list_deployments(&acc, &service, cursor.as_deref(), limit)
                                .await
                        }
                        _ => Err(crate::domain::ProviderError::Other {
                            message: "account or adapter missing".to_string(),
                        }),
                    };
                    let latency_ms = started.elapsed().as_millis() as u64;
                    let _ = tx.send(AppEvent::DeploymentsLoaded {
                        request_id,
                        service_id: service.id,
                        is_load_more,
                        result,
                        latency_ms,
                    });
                });
            }
            Effect::FetchLogs {
                request_id,
                target,
                service,
                deployment,
                query,
            } => {
                let account = find_account(&state.accounts, service.provider, &service.account);
                let registry = state.registry.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let started = Instant::now();
                    let is_backfill = query.is_backfill;
                    let result = match (account, registry.get(service.provider)) {
                        (Some(acc), Some(adapter)) => {
                            adapter
                                .fetch_logs(&acc, &service, &deployment, target.mode, &query)
                                .await
                        }
                        _ => Err(crate::domain::ProviderError::Other {
                            message: "account or adapter missing".to_string(),
                        }),
                    };
                    let latency_ms = started.elapsed().as_millis() as u64;
                    let _ = tx.send(AppEvent::LogsLoaded {
                        request_id,
                        target,
                        is_backfill,
                        result,
                        latency_ms,
                    });
                });
            }
            Effect::OpenUrl(url) => {
                let tx = tx.clone();
                tokio::spawn(async move {
                    let res = open_browser_url(&url).await;
                    let _ = tx.send(AppEvent::UrlOpenResult(res));
                });
            }
            Effect::ExportLogs { path, content } => {
                let tx = tx.clone();
                tokio::spawn(async move {
                    let res = write_export_file(&path, &content).await;
                    let _ = tx.send(AppEvent::ExportCompleted(res));
                });
            }
        }
    }
}

fn find_account(
    accounts: &[AccountConfig],
    provider: ProviderKind,
    name: &str,
) -> Option<AccountConfig> {
    accounts
        .iter()
        .find(|a| a.provider == provider && a.name == name)
        .cloned()
}

async fn write_export_file(path: &PathBuf, content: &str) -> std::result::Result<PathBuf, String> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| e.to_string())?;
    }
    tokio::fs::write(path, content)
        .await
        .map_err(|e| e.to_string())?;
    Ok(path.clone())
}

async fn open_browser_url(url: &str) -> std::result::Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = tokio::process::Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = tokio::process::Command::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    };
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let mut cmd = {
        let mut c = tokio::process::Command::new("xdg-open");
        c.arg(url);
        c
    };

    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

pub fn build_registry(demo: bool) -> ProviderRegistry {
    if demo {
        ProviderRegistry::demo()
    } else {
        ProviderRegistry::live()
    }
}
