use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use crate::app::{AppState, PROVIDER_CHOICES};
use crate::domain::ProviderKind;
use crate::ui::widgets::{
    display_width, footer_line, pad_to_width, render_header, render_toast, SectionRule,
};

pub fn draw(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let chunks = Layout::vertical([
        Constraint::Length(1), // header
        Constraint::Min(10),   // centered provider selector
        Constraint::Length(1), // toast
        Constraint::Length(2), // footer
    ])
    .split(area);

    render_header(
        frame,
        chunks[0],
        state.services.last_latency_ms,
        "select provider",
        &state.theme,
    );

    render_center_selector(frame, chunks[1], state);
    render_toast(frame, chunks[2], state);

    let footer_lines = vec![
        footer_line(
            &[
                ("j/k", "move"),
                ("Enter", "open services"),
                ("1-5", "quick open"),
                ("r", "refresh"),
            ],
            &state.theme,
        ),
        footer_line(
            &[("t", "theme"), ("?", "help"), ("q", "quit")],
            &state.theme,
        ),
    ];
    frame.render_widget(
        Paragraph::new(footer_lines).alignment(Alignment::Center),
        chunks[3],
    );
}

fn render_center_selector(frame: &mut Frame, area: Rect, state: &AppState) {
    let theme = &state.theme;
    let box_width = 64u16.min(area.width.saturating_sub(4));
    // 1 rule + 1 blank + 1 subtitle + 1 blank + 5 provider rows + 1 blank + 1 hint = 11 rows
    let box_height = 11u16.min(area.height);
    let x = area.x + (area.width.saturating_sub(box_width)) / 2;
    let y = area.y + (area.height.saturating_sub(box_height)) / 2;
    let centered = Rect::new(x, y, box_width, box_height);

    let rows = Layout::vertical([
        Constraint::Length(1), // section rule
        Constraint::Length(1), // blank
        Constraint::Length(1), // subtitle
        Constraint::Length(1), // blank
        Constraint::Length(5), // 5 choices (All + 4 providers)
        Constraint::Length(1), // blank
        Constraint::Length(1), // hint
    ])
    .split(centered);

    let meta = if state.services.refreshing {
        "syncing…".to_string()
    } else if state.services.services.is_empty() && state.accounts.is_empty() {
        "no accounts".to_string()
    } else {
        format!("{} services", state.services.services.len())
    };
    frame.render_widget(SectionRule::new("providers", meta, true, theme), rows[0]);

    frame.render_widget(
        Paragraph::new(Span::styled(
            "Select a provider to inspect its services, or choose All Providers",
            theme.dim_style(),
        ))
        .alignment(Alignment::Center),
        rows[2],
    );

    let mut lines = Vec::with_capacity(PROVIDER_CHOICES.len());
    for (idx, choice) in PROVIDER_CHOICES.iter().enumerate() {
        let is_selected = idx == state.provider_select_idx;
        let row_style = if is_selected {
            theme.selected_row_style()
        } else {
            theme.fg_style()
        };
        let dim_style = if is_selected && theme.no_color {
            theme.selected_row_style()
        } else {
            theme.dim_style()
        };
        let icon_style = if is_selected && theme.no_color {
            theme.selected_row_style()
        } else if is_selected {
            theme.acc_style()
        } else {
            theme.hi_style()
        };

        let (icon, name, summary, summary_is_err) = describe_choice(*choice, state);
        let cursor = if is_selected { "▸" } else { " " };
        let num = format!("[{}]", idx + 1);

        let left_spans = vec![
            Span::styled(format!(" {cursor} "), icon_style),
            Span::styled(format!("{num} "), dim_style),
            Span::styled(format!("{icon}  "), icon_style),
            Span::styled(pad_to_width(name, 16), row_style),
        ];
        let right_style = if summary_is_err && !(is_selected && theme.no_color) {
            theme.bad_style()
        } else {
            dim_style
        };
        let right_text = format!("{summary} ");

        let left_w: usize = left_spans.iter().map(|s| display_width(&s.content)).sum();
        let right_w = display_width(&right_text);
        let gap = (rows[4].width as usize).saturating_sub(left_w + right_w);

        let mut spans = left_spans;
        spans.push(Span::styled(" ".repeat(gap), row_style));
        spans.push(Span::styled(right_text, right_style));
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), rows[4]);

    frame.render_widget(
        Paragraph::new(Span::styled(
            "You can also press p on the services page to switch providers",
            theme.dim_style(),
        ))
        .alignment(Alignment::Center),
        rows[6],
    );
}

fn describe_choice(
    choice: Option<ProviderKind>,
    state: &AppState,
) -> (&'static str, &'static str, String, bool) {
    match choice {
        None => {
            let acc_count = state.accounts.len();
            let svc_count = state.services.services.len();
            let err_count = state.services.provider_errors.len();
            if acc_count == 0 {
                (
                    "◈",
                    "All Providers",
                    "no accounts configured".to_string(),
                    false,
                )
            } else if err_count > 0 {
                (
                    "◈",
                    "All Providers",
                    format!("{acc_count} acct · {svc_count} svc · {err_count} err"),
                    true,
                )
            } else {
                (
                    "◈",
                    "All Providers",
                    format!("{acc_count} acct · {svc_count} svc"),
                    false,
                )
            }
        }
        Some(kind) => {
            let acc_count = state.accounts.iter().filter(|a| a.provider == kind).count();
            let svc_count = state
                .services
                .services
                .iter()
                .filter(|s| s.provider == kind)
                .count();
            let err = state
                .services
                .provider_errors
                .iter()
                .find(|((p, _), _)| *p == kind)
                .map(|(_, e)| e.short_label());

            let summary = if acc_count == 0 {
                ("not configured".to_string(), false)
            } else if let Some(err_label) = err {
                (format!("{acc_count} acct · {err_label}"), true)
            } else if state.services.refreshing && svc_count == 0 {
                (format!("{acc_count} acct · syncing…"), false)
            } else {
                (format!("{acc_count} acct · {svc_count} svc"), false)
            };
            (kind.icon(), kind.display_name(), summary.0, summary.1)
        }
    }
}
