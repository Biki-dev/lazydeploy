use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    style::Modifier,
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use crate::app::{AppState, HistoryLogsState, Stage1Pane, HISTORY_VISIBLE_ROWS};
use crate::backoff::PollState;
use crate::domain::{format_age, format_duration, LogLevel, LogMode};
use crate::ui::widgets::{
    display_width, footer_line, pad_to_width, render_header, render_toast, truncate_with_ellipsis,
    SectionRule,
};

pub fn draw(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let logs_min = if area.height >= 32 { 17 } else { 15 };
    let chunks = Layout::vertical([
        Constraint::Length(1),     // header
        Constraint::Length(1),     // spacer below header
        Constraint::Length(1),     // context breadcrumb
        Constraint::Length(9),     // deployment history
        Constraint::Min(logs_min), // logs pane
        Constraint::Length(1),     // toast
        Constraint::Length(2),     // footer
    ])
    .split(area);

    let latency = state
        .history_logs
        .as_ref()
        .and_then(|h| h.last_fetch_latency_ms)
        .or(state.services.last_latency_ms);
    render_header(frame, chunks[0], latency, "history and logs", &state.theme);

    let theme = state.theme;
    let now_utc = state.now_utc;
    let now_inst = state.now_inst;

    if let Some(hl) = state.history_logs.as_mut() {
        render_context_line(frame, chunks[2], hl, &theme);
        render_history_pane(frame, chunks[3], hl, &theme, now_utc);
        render_logs_pane(frame, chunks[4], hl, &theme, now_utc, now_inst);
    }

    render_toast(frame, chunks[5], state);

    let footer_lines = vec![
        footer_line(
            &[
                ("j/k", "scroll"),
                ("g/G", "top/bottom"),
                ("f", "follow"),
                ("/", "filter"),
                ("b", "older lines"),
                ("e", "export"),
            ],
            &theme,
        ),
        footer_line(
            &[
                ("Tab", "pane"),
                ("1-3", "mode"),
                ("c", "case"),
                ("x", "regex"),
                ("v", "invert"),
                ("r", "refresh"),
                ("o", "open"),
                ("t", "theme"),
                ("?", "help"),
                ("q", "quit"),
            ],
            &theme,
        ),
    ];
    frame.render_widget(
        Paragraph::new(footer_lines).alignment(Alignment::Center),
        chunks[6],
    );
}

fn render_context_line(
    frame: &mut Frame,
    area: Rect,
    hl: &HistoryLogsState,
    theme: &crate::theme::Theme,
) {
    let dep = hl.active_deployment();
    let dep_id = dep.map(|d| d.id.as_str()).unwrap_or("--");
    let status = dep.map(|d| &d.status).unwrap_or(&hl.service.status);

    let left_spans = vec![
        Span::styled("‹ esc", theme.key_style()),
        Span::styled("  services › ", theme.dim_style()),
        Span::styled(hl.service.provider.display_name(), theme.fg_style()),
        Span::styled(" › ", theme.dim_style()),
        Span::styled(
            format!("{} / {}", hl.service.name, hl.service.environment),
            theme.key_style(),
        ),
    ];

    let mut right_spans = vec![
        Span::styled(
            format!("{} {}", status.glyph(), status.label()),
            theme.status_style(status),
        ),
        Span::styled(
            format!(" · {} · {dep_id}", hl.service.account),
            theme.dim_style(),
        ),
    ];
    match &hl.poll_state {
        PollState::RateLimited { .. } => {
            right_spans.push(Span::styled(" · ", theme.dim_style()));
            right_spans.push(Span::styled("rate limited", theme.warn_style()));
        }
        PollState::ProviderError { .. } => {
            right_spans.push(Span::styled(" · ", theme.dim_style()));
            right_spans.push(Span::styled("provider error", theme.bad_style()));
        }
        _ => {}
    }

    let left_w: usize = left_spans.iter().map(|s| display_width(&s.content)).sum();
    let right_w: usize = right_spans.iter().map(|s| display_width(&s.content)).sum();
    let gap = (area.width as usize).saturating_sub(left_w + right_w + 1);

    let mut all_spans = left_spans;
    all_spans.push(Span::raw(" ".repeat(gap)));
    all_spans.extend(right_spans);
    all_spans.push(Span::raw(" "));

    frame.render_widget(Paragraph::new(Line::from(all_spans)), area);
}

fn render_history_pane(
    frame: &mut Frame,
    area: Rect,
    hl: &HistoryLogsState,
    theme: &crate::theme::Theme,
    now_utc: chrono::DateTime<chrono::Utc>,
) {
    let rows = Layout::vertical([
        Constraint::Length(1),                           // section rule
        Constraint::Length(1),                           // column header
        Constraint::Length(HISTORY_VISIBLE_ROWS as u16), // 6 deployment rows
        Constraint::Length(1),                           // older deployments row
    ])
    .split(area);

    let focused = hl.pane == Stage1Pane::Deployments && !hl.filter_focused;
    let meta = if hl.loading_initial_deploys {
        "loading…".to_string()
    } else {
        format!("{} loaded", hl.deployments.len())
    };
    frame.render_widget(
        SectionRule::new("deployments", meta, focused, theme),
        rows[0],
    );

    let header = format!(
        "   {:<11} {:<8} {:<13} {:<8} {:<4} {}",
        "STATUS", "TRIGGER", "COMMIT/IMAGE", "DURATION", "AGE", "PROVIDER ID"
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_with_ellipsis(&header, rows[1].width as usize),
            theme.line_style(),
        )),
        rows[1],
    );

    let mut dep_lines = Vec::with_capacity(HISTORY_VISIBLE_ROWS);
    for row_idx in 0..HISTORY_VISIBLE_ROWS {
        let idx = hl.history_scroll + row_idx;
        let Some(dep) = hl.deployments.get(idx) else {
            dep_lines.push(Line::from(""));
            continue;
        };
        let is_selected = idx == hl.history_cursor;
        let row_style = theme.fg_style();
        let st_style = if is_selected && theme.no_color {
            theme.selected_row_style()
        } else {
            theme.status_style(&dep.status)
        };
        let dim_style = theme.dim_style();
        let id_style = if is_selected {
            theme.selected_row_style()
        } else {
            theme.fg_style()
        };
        let current_style = if is_selected && theme.no_color {
            theme.selected_row_style()
        } else {
            theme.hi_style()
        };

        let status_cell = format!("{} {}", dep.status.glyph(), dep.status.label());
        let dur = format_duration(&dep.status, dep.duration_secs);
        let age = format_age(dep.created_at, now_utc);
        let current_tag = if dep.is_current { " ← current" } else { "" };

        let mut spans = vec![
            Span::styled(" ", row_style),
            Span::styled(format!("{} ", pad_to_width(&status_cell, 11)), st_style),
            Span::styled(format!("  {} ", pad_to_width(&dep.trigger, 8)), row_style),
            Span::styled(
                format!("{} ", pad_to_width(&dep.commit_or_image, 13)),
                row_style,
            ),
            Span::styled(format!("{} ", pad_to_width(&dur, 8)), dim_style),
            Span::styled(format!("{} ", pad_to_width(&age, 4)), dim_style),
            Span::styled(dep.id.clone(), id_style),
        ];
        if !current_tag.is_empty() {
            let tag_style = if is_selected {
                theme.selected_row_style()
            } else {
                current_style
            };
            spans.push(Span::styled(current_tag, tag_style));
        }

        // Keep trailing padding on normal fg_style so the highlight doesn't bleed to the right edge
        let used: usize = spans.iter().map(|s| display_width(&s.content)).sum();
        let rem = (rows[2].width as usize).saturating_sub(used);
        if rem > 0 {
            spans.push(Span::styled(" ".repeat(rem), theme.fg_style()));
        }
        dep_lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(dep_lines), rows[2]);

    // Older deployments footer row
    let on_older = hl.history_cursor >= hl.deployments.len() && !hl.deployments.is_empty();
    let older_line = if hl.loading_more_deploys {
        Line::from(Span::styled(
            "   ◐ loading older deployments…",
            theme.acc_style(),
        ))
    } else if let Some(err) = &hl.deploy_load_error {
        Line::from(Span::styled(
            truncate_with_ellipsis(&format!("   ✖ {err}"), rows[3].width as usize),
            theme.bad_style(),
        ))
    } else if hl.has_more_deploys {
        let base_style = if on_older {
            theme.selected_row_style()
        } else {
            theme.dim_style()
        };
        let key_style = if on_older {
            theme.selected_row_style()
        } else {
            theme.key_style()
        };
        Line::from(vec![
            Span::styled("   ▼ older deployments not loaded · ", base_style),
            Span::styled("b", key_style),
            Span::styled(" load more", base_style),
        ])
    } else {
        Line::from(Span::styled(
            format!(
                "   end of retained history · {} deployments",
                hl.deployments.len()
            ),
            theme.dim_style(),
        ))
    };
    frame.render_widget(Paragraph::new(older_line), rows[3]);
}

fn render_logs_pane(
    frame: &mut Frame,
    area: Rect,
    hl: &mut HistoryLogsState,
    theme: &crate::theme::Theme,
    now_utc: chrono::DateTime<chrono::Utc>,
    now_inst: std::time::Instant,
) {
    let chunks = Layout::vertical([
        Constraint::Length(1), // section rule
        Constraint::Length(1), // mode tabs + filter chips
        Constraint::Length(1), // filter input
        Constraint::Min(4),    // log viewport
        Constraint::Length(1), // bottom rule
        Constraint::Length(1), // follow & shown summary
        Constraint::Length(1), // buffer & polling status
    ])
    .split(area);

    let vp_height = chunks[3].height as usize;
    if hl.viewport_height != vp_height && vp_height > 0 {
        hl.viewport_height = vp_height;
        hl.clamp_scroll_and_follow();
    }

    let focused = hl.pane == Stage1Pane::Logs || hl.filter_focused;
    let dep_id = hl
        .active_deployment()
        .map(|d| d.id.as_str())
        .unwrap_or("--");
    let meta = format!("{} · {dep_id}", hl.service.provider.slug());
    frame.render_widget(SectionRule::new("logs", meta, focused, theme), chunks[0]);

    render_mode_and_chips(frame, chunks[1], hl, theme);
    render_filter_input_line(frame, chunks[2], hl, theme);
    render_log_viewport(frame, chunks[3], hl, theme);

    // Thin bottom rule
    let rule = "─".repeat(chunks[4].width as usize);
    frame.render_widget(
        Paragraph::new(Span::styled(rule, theme.line_style())),
        chunks[4],
    );

    render_follow_summary_line(frame, chunks[5], hl, theme);
    render_buffer_poll_line(frame, chunks[6], hl, theme, now_utc, now_inst);
}

fn render_mode_and_chips(
    frame: &mut Frame,
    area: Rect,
    hl: &HistoryLogsState,
    theme: &crate::theme::Theme,
) {
    let mut left_spans = vec![Span::raw(" ")];
    for (idx, mode) in LogMode::ALL.iter().enumerate() {
        if idx > 0 {
            left_spans.push(Span::raw("  "));
        }
        let supported = hl.capabilities.for_mode(*mode).is_supported();
        let active = hl.mode == *mode;
        let label = format!("{} {}", mode.number(), mode.label());
        if !supported {
            left_spans.push(Span::styled(
                label,
                theme.dim_style().add_modifier(Modifier::CROSSED_OUT),
            ));
        } else if active {
            left_spans.push(Span::styled(
                format!("[{label}]"),
                theme.key_style().add_modifier(Modifier::UNDERLINED),
            ));
        } else {
            left_spans.push(Span::styled(label, theme.dim_style()));
        }
    }

    let chip = |label: &str, active: bool| -> Span<'static> {
        if active {
            Span::styled(format!(" {label} "), theme.active_chip_style())
        } else {
            Span::styled(format!("[{label}]"), theme.inactive_chip_style())
        }
    };

    let right_spans = vec![
        chip("Aa", hl.filter.case_sensitive),
        Span::raw(" "),
        chip(".*", hl.filter.is_regex),
        Span::raw(" "),
        chip("!", hl.filter.invert),
        Span::raw(" "),
    ];

    let left_w: usize = left_spans.iter().map(|s| display_width(&s.content)).sum();
    let right_w: usize = right_spans.iter().map(|s| display_width(&s.content)).sum();
    let gap = (area.width as usize).saturating_sub(left_w + right_w);

    let mut all = left_spans;
    all.push(Span::raw(" ".repeat(gap)));
    all.extend(right_spans);
    frame.render_widget(Paragraph::new(Line::from(all)), area);
}

fn render_filter_input_line(
    frame: &mut Frame,
    area: Rect,
    hl: &HistoryLogsState,
    theme: &crate::theme::Theme,
) {
    let pat = hl.filter_input.value();
    let mut left_spans = vec![Span::styled(
        " / ",
        if hl.filter_focused {
            theme.hi_style()
        } else {
            theme.dim_style()
        },
    )];

    if pat.is_empty() && !hl.filter_focused {
        left_spans.push(Span::styled(
            "regex, e.g. error|502  ( / to focus · Esc to leave )",
            theme.dim_style(),
        ));
    } else if hl.filter_focused {
        let cursor = hl.filter_input.cursor_chars();
        let before: String = pat.chars().take(cursor).collect();
        let at_char: Option<char> = pat.chars().nth(cursor);
        let after: String = pat.chars().skip(cursor + 1).collect();
        left_spans.push(Span::styled(before, theme.fg_style()));
        match at_char {
            Some(c) => {
                left_spans.push(Span::styled(
                    c.to_string(),
                    theme.fg_style().add_modifier(Modifier::REVERSED),
                ));
                left_spans.push(Span::styled(after, theme.fg_style()));
            }
            None => {
                left_spans.push(Span::styled(
                    " ",
                    theme.fg_style().add_modifier(Modifier::REVERSED),
                ));
            }
        }
    } else {
        left_spans.push(Span::styled(pat.to_string(), theme.fg_style()));
    }

    if let Some(err) = &hl.filter.error {
        left_spans.push(Span::raw("  "));
        left_spans.push(Span::styled(err.clone(), theme.bad_style()));
    }

    let total = hl.buffer.len();
    let matched = hl.filtered_indices.len();
    let count_text = if pat.is_empty() || hl.filter.error.is_some() {
        format!("{total} lines ")
    } else {
        format!("{matched} / {total} ")
    };

    let left_w: usize = left_spans.iter().map(|s| display_width(&s.content)).sum();
    let right_w = display_width(&count_text);
    let gap = (area.width as usize).saturating_sub(left_w + right_w);

    let mut all = left_spans;
    all.push(Span::raw(" ".repeat(gap)));
    all.push(Span::styled(count_text, theme.dim_style()));

    frame.render_widget(Paragraph::new(Line::from(all)), area);
}

fn render_log_viewport(
    frame: &mut Frame,
    area: Rect,
    hl: &HistoryLogsState,
    theme: &crate::theme::Theme,
) {
    if area.height == 0 || area.width < 10 {
        return;
    }

    let empty_msg = if hl.is_waiting_for_live_runtime() {
        Some("Waiting for the deployment to go live…")
    } else if hl.is_never_went_live_runtime() {
        Some("No runtime logs. This deployment never went live.")
    } else if let Some(reason) = hl.capabilities.for_mode(hl.mode).reason() {
        Some(reason)
    } else if hl.buffer.is_empty() {
        Some("No log lines buffered yet.")
    } else if hl.filtered_indices.is_empty() && hl.filter.is_active() {
        Some("No lines match this filter.")
    } else {
        None
    };

    if let Some(msg) = empty_msg {
        let top = area.height / 2;
        frame.render_widget(
            Paragraph::new(Span::styled(msg, theme.dim_style())).alignment(Alignment::Center),
            Rect::new(area.x, area.y + top, area.width, 1),
        );
        return;
    }

    let vh = area.height as usize;
    let content_width = area.width.saturating_sub(1) as usize; // 1 column reserved for scrollbar
    let total = hl.filtered_indices.len();
    let start = hl.scroll_offset.min(total.saturating_sub(vh));

    // Scrollbar thumb geometry
    let (thumb_start, thumb_len) = if total <= vh {
        (0, vh)
    } else {
        let len = ((vh * vh) / total).max(1).min(vh);
        let max_scroll = total - vh;
        let pos = (start * (vh - len)).checked_div(max_scroll).unwrap_or(0);
        (pos, len)
    };

    let mut lines = Vec::with_capacity(vh);
    for row in 0..vh {
        let bar_ch = if row >= thumb_start && row < thumb_start + thumb_len {
            Span::styled("┃", theme.hi_style())
        } else {
            Span::styled("│", theme.dim_style())
        };

        let Some(&entry_idx) = hl.filtered_indices.get(start + row) else {
            let pad = " ".repeat(content_width);
            lines.push(Line::from(vec![Span::raw(pad), bar_ch]));
            continue;
        };
        let Some(entry) = hl.buffer.get(entry_idx) else {
            let pad = " ".repeat(content_width);
            lines.push(Line::from(vec![Span::raw(pad), bar_ch]));
            continue;
        };

        let ts = entry.timestamp.format("%H:%M:%S").to_string();
        let lvl = entry.level.label_5col();
        let lvl_style = match entry.level {
            LogLevel::Info => theme.hi_style(),
            LogLevel::Warn => theme.warn_style(),
            LogLevel::Error => theme.bad_style(),
            LogLevel::Debug => theme.dim_style(),
        };
        let meta_prefix = format!(
            " {ts}  {lvl}  {}  {}  ",
            pad_to_width(&entry.provider_label, 7),
            pad_to_width(&entry.source, 5)
        );
        let prefix_w = display_width(&meta_prefix);
        let msg_budget = content_width.saturating_sub(prefix_w);
        let msg_display = truncate_with_ellipsis(&entry.message, msg_budget);

        let mut spans = vec![
            Span::styled(format!(" {ts}  "), theme.dim_style()),
            Span::styled(format!("{lvl}  "), lvl_style),
            Span::styled(
                format!(
                    "{}  {}  ",
                    pad_to_width(&entry.provider_label, 7),
                    pad_to_width(&entry.source, 5)
                ),
                theme.dim_style(),
            ),
        ];

        // Apply match highlighting within the visible truncated message
        let match_spans = hl.filter.message_match_spans(&msg_display);
        if match_spans.is_empty() {
            spans.push(Span::styled(msg_display.clone(), theme.fg_style()));
        } else {
            let mut cursor = 0;
            for (s, e) in match_spans {
                if s > cursor && s <= msg_display.len() {
                    spans.push(Span::styled(
                        msg_display[cursor..s].to_string(),
                        theme.fg_style(),
                    ));
                }
                let end = e.min(msg_display.len());
                if s < end {
                    spans.push(Span::styled(
                        msg_display[s..end].to_string(),
                        theme.match_highlight_style(),
                    ));
                }
                cursor = end;
            }
            if cursor < msg_display.len() {
                spans.push(Span::styled(
                    msg_display[cursor..].to_string(),
                    theme.fg_style(),
                ));
            }
        }

        let used = prefix_w + display_width(&msg_display);
        if used < content_width {
            spans.push(Span::raw(" ".repeat(content_width - used)));
        }
        spans.push(bar_ch);
        lines.push(Line::from(spans));
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn render_follow_summary_line(
    frame: &mut Frame,
    area: Rect,
    hl: &HistoryLogsState,
    theme: &crate::theme::Theme,
) {
    let (follow_text, follow_style) = if !hl.can_follow_current_mode() {
        (" ○ static · end of buffer".to_string(), theme.dim_style())
    } else if hl.follow {
        (" ● following".to_string(), theme.hi_style())
    } else {
        (
            format!(" ❚❚ paused · {} new ↓ G", hl.buffer.new_while_paused),
            theme.warn_style(),
        )
    };

    let shown = hl.filtered_indices.len();
    let total = hl.buffer.len();
    let right = format!("{shown}/{total} shown · {} ", hl.filter.mode_summary());

    let gap =
        (area.width as usize).saturating_sub(display_width(&follow_text) + display_width(&right));
    let line = Line::from(vec![
        Span::styled(follow_text, follow_style),
        Span::raw(" ".repeat(gap)),
        Span::styled(right, theme.dim_style()),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn render_buffer_poll_line(
    frame: &mut Frame,
    area: Rect,
    hl: &HistoryLogsState,
    theme: &crate::theme::Theme,
    now_utc: chrono::DateTime<chrono::Utc>,
    now_inst: std::time::Instant,
) {
    let mut left_spans = vec![Span::styled(
        format!(" buffer {}/{}", hl.buffer.len(), hl.buffer.max_lines()),
        theme.dim_style(),
    )];
    if hl.buffer.dropped_count > 0 {
        left_spans.push(Span::styled(" · ", theme.dim_style()));
        left_spans.push(Span::styled(
            format!("{} dropped", hl.buffer.dropped_count),
            theme.warn_style(),
        ));
    }
    if hl.buffer.dedup_count > 0 {
        left_spans.push(Span::styled(
            format!(" · dedup {}", hl.buffer.dedup_count),
            theme.dim_style(),
        ));
    }

    let poll_text = format!("{} ", hl.poll_state.status_line_text(now_utc, now_inst));
    let poll_style = match &hl.poll_state {
        PollState::Ok { .. } => theme.hi_style(),
        PollState::RateLimited { .. } => theme.warn_style(),
        PollState::ProviderError { .. } => theme.bad_style(),
        PollState::Historical => theme.dim_style(),
    };

    let left_w: usize = left_spans.iter().map(|s| display_width(&s.content)).sum();
    let right_w = display_width(&poll_text);
    let gap = (area.width as usize).saturating_sub(left_w + right_w);

    let mut all = left_spans;
    all.push(Span::raw(" ".repeat(gap)));
    all.push(Span::styled(poll_text, poll_style));
    frame.render_widget(Paragraph::new(Line::from(all)), area);
}
