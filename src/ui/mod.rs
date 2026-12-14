pub mod history_logs_view;
pub mod provider_select_view;
pub mod services_view;
pub mod widgets;

use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Frame,
};

use crate::app::{
    AppState, Screen, MIN_TERM_HEIGHT, MIN_TERM_WIDTH, TARGET_TERM_HEIGHT, TARGET_TERM_WIDTH,
};

pub fn draw(frame: &mut Frame, state: &mut AppState) {
    let area = frame.area();
    if area.width < MIN_TERM_WIDTH || area.height < MIN_TERM_HEIGHT {
        let msg = format!(
            "terminal too small (minimum {}x{}, current {}x{})",
            MIN_TERM_WIDTH, MIN_TERM_HEIGHT, area.width, area.height
        );
        let top = area.height / 2;
        let rect = Rect::new(area.x, area.y + top, area.width, 1);
        frame.render_widget(
            Paragraph::new(Span::styled(msg, state.theme.warn_style()))
                .alignment(Alignment::Center),
            rect,
        );
        return;
    }

    let viewport = Rect::new(
        area.x + area.width.saturating_sub(TARGET_TERM_WIDTH) / 2,
        area.y + area.height.saturating_sub(TARGET_TERM_HEIGHT) / 2,
        area.width.min(TARGET_TERM_WIDTH),
        area.height.min(TARGET_TERM_HEIGHT),
    );

    match state.screen {
        Screen::ProviderSelect => provider_select_view::draw(frame, viewport, state),
        Screen::Services => services_view::draw(frame, viewport, state),
        Screen::HistoryLogs => history_logs_view::draw(frame, viewport, state),
    }

    if state.help_open {
        draw_help_overlay(frame, viewport, state);
    }
}

fn draw_help_overlay(frame: &mut Frame, area: Rect, state: &AppState) {
    let theme = &state.theme;
    let width = 66u16.min(area.width.saturating_sub(4));
    let height = 22u16.min(area.height.saturating_sub(2));
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    let popup = Rect::new(x, y, width, height);

    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(theme.hi_style())
        .title(Span::styled(" keybindings · read-only ", theme.key_style()));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let rows: Vec<(&str, &str)> = match state.screen {
        Screen::ProviderSelect => vec![
            ("j / k, ↑ / ↓", "move between providers"),
            ("Enter / Space", "open services for selected provider"),
            (
                "1 - 5",
                "quick-open All / Vercel / Render / Fly.io / Railway",
            ),
            ("r", "refresh all provider accounts"),
            ("t", "cycle theme (green / amber / ice)"),
            ("?", "toggle help"),
            ("q", "quit"),
        ],
        Screen::Services => vec![
            ("j / k, ↑ / ↓", "select service"),
            ("Enter", "open deployment history and logs"),
            ("/", "search name, commit, account"),
            ("p / e / s", "cycle provider / env / status filter"),
            ("S", "cycle sort (name / status / age / provider)"),
            ("x", "clear all filters"),
            ("r", "refresh inventory now"),
            ("o", "open provider dashboard URL"),
            ("Esc", "back to provider selection"),
            ("t / ? / q", "cycle theme / help / quit"),
        ],
        Screen::HistoryLogs => vec![
            ("Tab", "switch pane (deployments / logs)"),
            ("1 / 2 / 3", "switch mode (build / runtime / http)"),
            ("j / k, ↑ / ↓", "select deployment or scroll one line"),
            ("PgUp / PgDn, Space", "scroll one page"),
            ("g / G", "top / bottom and resume follow"),
            ("f", "toggle follow mode"),
            ("/", "focus filter input (Esc/Enter to leave)"),
            ("c / x / v", "toggle case / regex-plain / invert"),
            ("b", "load older deployments or backfill 40 lines"),
            ("e", "export redacted log buffer to local file"),
            ("r", "refresh now"),
            ("o", "open provider dashboard URL"),
            ("Enter", "focus logs (or load more on older row)"),
            ("Esc", "back to services table"),
            ("t / ? / q", "cycle theme / help / quit"),
        ],
    };

    let mut lines = Vec::with_capacity(rows.len() + 2);
    for (k, desc) in rows {
        lines.push(Line::from(vec![
            Span::styled(format!(" {:<20}", k), theme.key_style()),
            Span::styled(desc, theme.fg_style()),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        " press Esc or ? to close",
        theme.dim_style(),
    )));

    let [body] = Layout::vertical([Constraint::Min(1)]).areas(inner);
    frame.render_widget(Paragraph::new(lines), body);
}
