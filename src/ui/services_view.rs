use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use crate::app::AppState;
use crate::domain::format_age;
use crate::ui::widgets::{
    footer_line, pad_to_width, render_header, render_toast, truncate_with_ellipsis, SectionRule,
};

pub fn draw(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let has_errors = !state.services.provider_errors.is_empty();
    let err_height = if has_errors { 1 } else { 0 };

    let chunks = Layout::vertical([
        Constraint::Length(1),          // header
        Constraint::Length(1),          // filter / search bar
        Constraint::Length(1),          // section rule
        Constraint::Length(1),          // column header
        Constraint::Min(6),             // table rows
        Constraint::Length(err_height), // per-provider error summary
        Constraint::Length(1),          // toast
        Constraint::Length(2),          // footer
    ])
    .split(area);

    render_header(
        frame,
        chunks[0],
        state.services.last_latency_ms,
        "services",
        &state.theme,
    );
    render_filter_bar(frame, chunks[1], state);

    let filtered = state.services.filtered_services();
    let total = state.services.services.len();
    let meta = if state.services.refreshing {
        format!("refreshing · {}/{} shown", filtered.len(), total)
    } else {
        format!("{}/{} shown", filtered.len(), total)
    };
    frame.render_widget(
        SectionRule::new("services", meta, !state.services.search_focused, &state.theme),
        chunks[2],
    );

    render_table_header(frame, chunks[3], state);
    render_table_rows(frame, chunks[4], state);

    if has_errors {
        render_provider_errors(frame, chunks[5], state);
    }
    render_toast(frame, chunks[6], state);

    let footer_lines = vec![
        footer_line(
            &[
                ("j/k", "select"),
                ("Enter", "history & logs"),
                ("p", "provider"),
                ("e", "env"),
                ("/", "search"),
                ("r", "refresh"),
            ],
            &state.theme,
        ),
        footer_line(
            &[
                ("o", "open url"),
                ("Esc", "providers"),
                ("t", "theme"),
                ("?", "help"),
                ("q", "quit"),
            ],
            &state.theme,
        ),
    ];
    frame.render_widget(
        Paragraph::new(footer_lines).alignment(Alignment::Center),
        chunks[7],
    );
}

fn render_filter_bar(frame: &mut Frame, area: Rect, state: &AppState) {
    let theme = &state.theme;
    let prov = state
        .services
        .provider_filter
        .map(|p| p.display_name())
        .unwrap_or("all");
    let env = state.services.env_filter.as_deref().unwrap_or("all");
    let search_txt = state.services.search_input.value();
    let search_disp = if search_txt.is_empty() && !state.services.search_focused {
        "(press / to search)".to_string()
    } else if state.services.search_focused {
        format!("{search_txt}_")
    } else {
        search_txt.to_string()
    };

    let line = Line::from(vec![
        Span::styled(" provider: ", theme.dim_style()),
        Span::styled(prov, theme.key_style()),
        Span::styled("  env: ", theme.dim_style()),
        Span::styled(env, theme.key_style()),
        Span::styled("  search: ", theme.dim_style()),
        Span::styled(
            search_disp,
            if state.services.search_focused {
                theme.hi_style()
            } else {
                theme.fg_style()
            },
        ),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn render_table_header(frame: &mut Frame, area: Rect, state: &AppState) {
    let line = format!(
        " {:<8} {:<11} {:<13} {:<8} {:<15} {:<11} {:<10} {:<5} {}",
        "PROVIDER", "ACCOUNT", "PROJECT", "ENV", "SERVICE", "STATUS", "COMMIT", "AGE", "REFRESH"
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_with_ellipsis(&line, area.width as usize),
            state.theme.dim_style(),
        )),
        area,
    );
}

fn render_table_rows(frame: &mut Frame, area: Rect, state: &AppState) {
    let theme = &state.theme;
    if state.accounts.is_empty() && state.services.services.is_empty() {
        let top = area.height / 2;
        let msg = "No provider accounts configured. Run `lazydeploy init` & `lazydeploy provider add <name>`, or run `lazydeploy --demo`.";
        frame.render_widget(
            Paragraph::new(Span::styled(msg, theme.dim_style())).alignment(Alignment::Center),
            Rect::new(area.x, area.y + top.saturating_sub(1), area.width, 1),
        );
        return;
    }

    let filtered = state.services.filtered_services();
    if filtered.is_empty() {
        let top = area.height / 2;
        let msg = if state.services.refreshing {
            "Loading services across providers…"
        } else {
            "No services match the active filters."
        };
        frame.render_widget(
            Paragraph::new(Span::styled(msg, theme.dim_style())).alignment(Alignment::Center),
            Rect::new(area.x, area.y + top.saturating_sub(1), area.width, 1),
        );
        return;
    }

    let visible = area.height as usize;
    let selected = state.services.selected_idx.min(filtered.len() - 1);
    let scroll = if selected >= visible {
        selected + 1 - visible
    } else {
        0
    };

    let mut lines = Vec::with_capacity(visible);
    for (offset, svc) in filtered.iter().skip(scroll).take(visible).enumerate() {
        let idx = scroll + offset;
        let is_selected = idx == selected;
        let row_style = if is_selected {
            theme.selected_row_style()
        } else {
            theme.fg_style()
        };
        let status_style = if is_selected && theme.no_color {
            theme.selected_row_style()
        } else {
            theme.status_style(&svc.status)
        };
        let dim_or_sel = if is_selected && theme.no_color {
            theme.selected_row_style()
        } else {
            theme.dim_style()
        };

        let age = svc
            .deployed_at
            .map(|t| format_age(t, state.now_utc))
            .unwrap_or_else(|| "-".to_string());
        let refresh = if svc.stale {
            "stale".to_string()
        } else {
            format_age(svc.last_refresh, state.now_utc)
        };
        let status_txt = format!("{} {}", svc.status.glyph(), svc.status.label());

        let line = Line::from(vec![
            Span::styled(
                format!(" {} ", pad_to_width(svc.provider.display_name(), 8)),
                row_style,
            ),
            Span::styled(format!("{} ", pad_to_width(&svc.account, 11)), dim_or_sel),
            Span::styled(format!("{} ", pad_to_width(&svc.project, 13)), dim_or_sel),
            Span::styled(format!("{} ", pad_to_width(&svc.environment, 8)), dim_or_sel),
            Span::styled(format!("{} ", pad_to_width(&svc.name, 15)), row_style),
            Span::styled(format!("{} ", pad_to_width(&status_txt, 11)), status_style),
            Span::styled(
                format!("{} ", pad_to_width(&svc.commit_or_image, 10)),
                dim_or_sel,
            ),
            Span::styled(format!("{} ", pad_to_width(&age, 5)), dim_or_sel),
            Span::styled(
                pad_to_width(&refresh, 8),
                if svc.stale {
                    theme.warn_style()
                } else {
                    dim_or_sel
                },
            ),
        ]);
        lines.push(line);
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn render_provider_errors(frame: &mut Frame, area: Rect, state: &AppState) {
    let mut parts = Vec::new();
    for ((prov, acc), err) in &state.services.provider_errors {
        let detail = match err {
            crate::domain::ProviderError::Unauthorized { message } => {
                format!("{}: {message}", err.short_label())
            }
            _ => err.short_label().to_string(),
        };
        parts.push(format!("{prov} ({acc}): {detail}"));
    }
    parts.sort();
    let msg = format!(" ✖ provider issues: {}", parts.join(" · "));
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_with_ellipsis(&msg, area.width as usize),
            state.theme.bad_style(),
        )),
        area,
    );
}
