use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    style::Modifier,
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use crate::app::{AppState, ServiceSort, StatusFilter};
use crate::domain::{format_age, DeploymentStatus, ProviderKind, ServiceSummary};
use crate::ui::widgets::{
    display_width, footer_line, pad_to_width, render_header, render_toast, truncate_with_ellipsis,
    SectionRule,
};

pub fn draw(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let chunks = Layout::vertical([
        Constraint::Length(1), // header
        Constraint::Length(1), // spacer
        Constraint::Length(4), // pixel counters + service dot matrix
        Constraint::Length(2), // provider / env / status filter chips
        Constraint::Length(1), // search bar
        Constraint::Length(1), // services section rule
        Constraint::Length(1), // table column header
        Constraint::Min(5),    // table rows
        Constraint::Length(5), // selected service inspector
        Constraint::Length(1), // toast
        Constraint::Length(2), // footer
    ])
    .split(area);

    render_header(
        frame,
        chunks[0],
        state.services.last_latency_ms,
        "services",
        &state.theme,
    );

    let filtered = state.services.filtered_services();
    let total = state.services.services.len();

    render_summary_matrix(frame, chunks[2], state, &filtered);
    render_filter_chips(frame, chunks[3], state);
    render_search_bar(frame, chunks[4], state, filtered.len(), total);

    let visible_rows = chunks[7].height as usize;
    let (range_start, range_end) = if filtered.is_empty() || visible_rows == 0 {
        (0, 0)
    } else {
        let sel = state.services.selected_idx.min(filtered.len() - 1);
        let scroll = if sel >= visible_rows {
            sel + 1 - visible_rows
        } else {
            0
        };
        let end = (scroll + visible_rows).min(filtered.len());
        (scroll + 1, end)
    };
    let meta = if state.services.refreshing {
        format!(
            "refreshing · {range_start}-{range_end} of {} · sort {}",
            filtered.len(),
            state.services.sort_by.label()
        )
    } else {
        format!(
            "{range_start}-{range_end} of {} · sort {}",
            filtered.len(),
            state.services.sort_by.label()
        )
    };
    frame.render_widget(
        SectionRule::new(
            "services",
            meta,
            !state.services.search_focused,
            &state.theme,
        ),
        chunks[5],
    );

    render_table_header(frame, chunks[6], state);
    render_table_rows(frame, chunks[7], state, &filtered);
    render_selected_inspector(frame, chunks[8], state, &filtered);
    render_toast(frame, chunks[9], state);

    let footer_lines = vec![
        footer_line(
            &[
                ("j/k", "select"),
                ("Enter", "history & logs"),
                ("p", "provider"),
                ("e", "env"),
                ("s", "status"),
                ("/", "search"),
                ("r", "refresh"),
            ],
            &state.theme,
        ),
        footer_line(
            &[
                ("S", "sort"),
                ("o", "open url"),
                ("x", "clear"),
                ("Esc", "providers"),
                ("t", "theme"),
                ("q", "quit"),
            ],
            &state.theme,
        ),
    ];
    frame.render_widget(
        Paragraph::new(footer_lines).alignment(Alignment::Center),
        chunks[10],
    );
}

fn render_summary_matrix(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    filtered: &[&ServiceSummary],
) {
    let theme = &state.theme;
    let all = &state.services.services;

    let live_cnt = all
        .iter()
        .filter(|s| StatusFilter::Live.matches(&s.status))
        .count();
    let failed_cnt = all
        .iter()
        .filter(|s| StatusFilter::Failed.matches(&s.status))
        .count();
    let building_cnt = all
        .iter()
        .filter(|s| StatusFilter::Building.matches(&s.status))
        .count();
    let stopped_cnt = all
        .iter()
        .filter(|s| StatusFilter::Stopped.matches(&s.status))
        .count();

    let blocks = [
        (live_cnt, "live", theme.key_style()),
        (failed_cnt, "failed", theme.bad_style()),
        (building_cnt, "building", theme.acc_style()),
        (stopped_cnt, "stopped", theme.dim_style()),
    ];

    let mut row_spans: [Vec<Span<'static>>; 4] = [vec![], vec![], vec![], vec![]];
    for row in &mut row_spans {
        row.push(Span::raw(" "));
    }

    let mut left_width = 1usize;
    let col_w = 11usize;
    for (num, label, style) in &blocks {
        let rendered = render_pixel_number(*num);
        for r in 0..3 {
            let txt = pad_to_width(&rendered[r], col_w);
            row_spans[r].push(Span::styled(txt, *style));
        }
        row_spans[3].push(Span::styled(pad_to_width(label, col_w), *style));
        left_width += col_w;
    }

    // Right side: one dot per service (showing filtered list, or all if filtered empty)
    let dot_source: Vec<&ServiceSummary> = if filtered.is_empty() {
        all.iter().collect()
    } else {
        filtered.to_vec()
    };
    let selected_id = filtered
        .get(
            state
                .services
                .selected_idx
                .min(filtered.len().saturating_sub(1)),
        )
        .map(|s| s.id.as_str());

    let avail_dots = (area.width as usize).saturating_sub(left_width + 2) / 2;
    let max_dots = avail_dots.min(dot_source.len());

    row_spans[1].push(Span::raw(" "));
    for (i, svc) in dot_source.iter().take(max_dots).enumerate() {
        let is_sel = selected_id == Some(svc.id.as_str());
        if is_sel {
            row_spans[1].push(Span::styled("◉", theme.key_style()));
        } else {
            let dot_style = match svc.status {
                DeploymentStatus::Live => theme.hi_style(),
                DeploymentStatus::Failed => theme.bad_style(),
                DeploymentStatus::Building => theme.acc_style(),
                _ => theme.dim_style(),
            };
            row_spans[1].push(Span::styled("●", dot_style));
        }
        if i + 1 < max_dots {
            row_spans[1].push(Span::raw(" "));
        }
    }
    if dot_source.len() > max_dots && max_dots > 0 {
        row_spans[1].push(Span::styled(" …", theme.dim_style()));
    }

    row_spans[3].push(Span::raw(" "));
    row_spans[3].push(Span::styled("one dot per service · ", theme.dim_style()));
    row_spans[3].push(Span::styled("◉", theme.key_style()));
    row_spans[3].push(Span::styled(" selected", theme.dim_style()));

    let lines: Vec<Line<'static>> = row_spans.into_iter().map(Line::from).collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_filter_chips(frame: &mut Frame, area: Rect, state: &AppState) {
    let theme = &state.theme;
    let all = &state.services.services;

    let chip = |label: String, active: bool| -> Span<'static> {
        if active {
            Span::styled(format!(" {label} "), theme.active_chip_style())
        } else {
            Span::styled(format!(" {label} "), theme.dim_style())
        }
    };

    // Line 1: provider + env
    let mut line1 = vec![
        Span::styled(" provider ", theme.key_style()),
        chip("all".to_string(), state.services.provider_filter.is_none()),
    ];
    for kind in ProviderKind::ALL {
        let cnt = all.iter().filter(|s| s.provider == kind).count();
        if cnt > 0 || state.services.provider_filter == Some(kind) {
            line1.push(chip(
                format!("{} {cnt}", kind.slug()),
                state.services.provider_filter == Some(kind),
            ));
        }
    }

    line1.push(Span::styled("  env ", theme.key_style()));
    line1.push(chip("all".to_string(), state.services.env_filter.is_none()));
    for env in state.services.distinct_environments() {
        let cnt = all.iter().filter(|s| s.environment == env).count();
        let active = state.services.env_filter.as_deref() == Some(env.as_str());
        line1.push(chip(format!("{env} {cnt}"), active));
    }

    // Line 2: status
    let live_cnt = all
        .iter()
        .filter(|s| StatusFilter::Live.matches(&s.status))
        .count();
    let failed_cnt = all
        .iter()
        .filter(|s| StatusFilter::Failed.matches(&s.status))
        .count();
    let building_cnt = all
        .iter()
        .filter(|s| StatusFilter::Building.matches(&s.status))
        .count();
    let stopped_cnt = all
        .iter()
        .filter(|s| StatusFilter::Stopped.matches(&s.status))
        .count();

    let line2 = vec![
        Span::styled(" status   ", theme.key_style()),
        chip("all".to_string(), state.services.status_filter.is_none()),
        chip(
            format!("Live {live_cnt}"),
            state.services.status_filter == Some(StatusFilter::Live),
        ),
        chip(
            format!("Failed {failed_cnt}"),
            state.services.status_filter == Some(StatusFilter::Failed),
        ),
        chip(
            format!("Building {building_cnt}"),
            state.services.status_filter == Some(StatusFilter::Building),
        ),
        chip(
            format!("Stopped {stopped_cnt}"),
            state.services.status_filter == Some(StatusFilter::Stopped),
        ),
    ];

    frame.render_widget(
        Paragraph::new(vec![Line::from(line1), Line::from(line2)]),
        area,
    );
}

fn render_search_bar(frame: &mut Frame, area: Rect, state: &AppState, shown: usize, total: usize) {
    let theme = &state.theme;
    let txt = state.services.search_input.value();
    let mut spans = vec![Span::styled(
        " / ",
        if state.services.search_focused {
            theme.hi_style()
        } else {
            theme.dim_style()
        },
    )];

    if txt.is_empty() && !state.services.search_focused {
        spans.push(Span::styled(
            "search name, commit, account…",
            theme.dim_style(),
        ));
    } else if state.services.search_focused {
        let cursor = state.services.search_input.cursor_chars();
        let before: String = txt.chars().take(cursor).collect();
        let at_char: Option<char> = txt.chars().nth(cursor);
        let after: String = txt.chars().skip(cursor + 1).collect();
        spans.push(Span::styled(before, theme.fg_style()));
        match at_char {
            Some(c) => {
                spans.push(Span::styled(
                    c.to_string(),
                    theme.fg_style().add_modifier(Modifier::REVERSED),
                ));
                spans.push(Span::styled(after, theme.fg_style()));
            }
            None => {
                spans.push(Span::styled(
                    " ",
                    theme.fg_style().add_modifier(Modifier::REVERSED),
                ));
            }
        }
    } else {
        spans.push(Span::styled(txt.to_string(), theme.fg_style()));
    }

    let right_txt = format!("{shown}/{total} shown ");
    let lw: usize = spans.iter().map(|s| display_width(&s.content)).sum();
    let rw: usize = display_width(&right_txt);
    let gap = (area.width as usize).saturating_sub(lw + rw);

    if gap > 0 {
        spans.push(Span::raw(" ".repeat(gap)));
    } else {
        spans.push(Span::raw(" "));
    }
    spans.push(Span::styled(right_txt, theme.dim_style()));

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_table_header(frame: &mut Frame, area: Rect, state: &AppState) {
    let sort = state.services.sort_by;
    let status_h = if sort == ServiceSort::Status {
        "STATUS ↑"
    } else {
        "STATUS"
    };
    let prov_h = if sort == ServiceSort::Provider {
        "PROVIDER ↑"
    } else {
        "PROVIDER"
    };
    let svc_h = if sort == ServiceSort::Name {
        "SERVICE ↑"
    } else {
        "SERVICE"
    };
    let age_h = if sort == ServiceSort::Age {
        "AGE ↑"
    } else {
        "AGE"
    };

    let line = format!(
        "   {:<11} {:<10} {:<12} {:<24} {:<7} {:<11}{:>5}     {}",
        status_h, prov_h, "ACCOUNT", svc_h, "ENV", "COMMIT", age_h, "SYNC"
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_with_ellipsis(&line, area.width as usize),
            state.theme.line_style(),
        )),
        area,
    );
}

fn render_table_rows(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    filtered: &[&ServiceSummary],
) {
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

    if filtered.is_empty() {
        let top = area.height / 2;
        let msg = if state.services.refreshing {
            "Loading services across providers…"
        } else {
            "No services match the active filters. Press x to clear."
        };
        frame.render_widget(
            Paragraph::new(Span::styled(msg, theme.dim_style())).alignment(Alignment::Center),
            Rect::new(area.x, area.y + top.saturating_sub(1), area.width, 1),
        );
        return;
    }

    let vh = area.height as usize;
    let total = filtered.len();
    let selected = state.services.selected_idx.min(total - 1);
    let scroll = if selected >= vh { selected + 1 - vh } else { 0 };

    let (thumb_start, thumb_len) = if total <= vh {
        (0, vh)
    } else {
        let len = ((vh * vh) / total).max(1).min(vh);
        let max_scroll = total - vh;
        let pos = (scroll * (vh - len)).checked_div(max_scroll).unwrap_or(0);
        (pos, len)
    };

    let content_width = area.width.saturating_sub(1) as usize;
    let mut lines = Vec::with_capacity(vh);

    for row in 0..vh {
        let bar_ch = if row >= thumb_start && row < thumb_start + thumb_len {
            Span::styled("┃", theme.hi_style())
        } else {
            Span::styled("│", theme.dim_style())
        };

        let idx = scroll + row;
        let Some(svc) = filtered.get(idx) else {
            lines.push(Line::from(vec![
                Span::raw(" ".repeat(content_width)),
                bar_ch,
            ]));
            continue;
        };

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
        let dim_style = theme.dim_style();
        let name_style = if is_selected {
            theme.selected_row_style()
        } else if matches!(svc.status, DeploymentStatus::Failed) {
            theme.bad_style()
        } else {
            theme.fg_style()
        };

        let age = svc
            .deployed_at
            .map(|t| format_age(t, state.now_utc))
            .unwrap_or_else(|| "-".to_string());
        let has_err = state
            .services
            .provider_errors
            .contains_key(&(svc.provider, svc.account.clone()));
        let sync = if has_err {
            format!(
                "⚠ {}",
                state.services.provider_errors[&(svc.provider, svc.account.clone())].short_label()
            )
        } else if svc.stale {
            format!("⚠ {} old", format_age(svc.last_refresh, state.now_utc))
        } else {
            format_age(svc.last_refresh, state.now_utc)
        };
        let sync_style = if has_err || svc.stale {
            if is_selected && theme.no_color {
                theme.selected_row_style()
            } else {
                theme.warn_style()
            }
        } else {
            dim_style
        };

        let status_txt = format!("{} {}", svc.status.glyph(), svc.status.label());
        let bar_left = if is_selected {
            Span::styled("▎ ", theme.hi_style())
        } else {
            Span::styled("  ", row_style)
        };

        let mut spans = vec![
            bar_left,
            Span::styled(format!("{} ", pad_to_width(&status_txt, 11)), status_style),
            Span::styled(
                format!("{} ", pad_to_width(svc.provider.slug(), 10)),
                dim_style,
            ),
            Span::styled(format!("{} ", pad_to_width(&svc.account, 12)), dim_style),
            Span::styled(format!("{} ", pad_to_width(&svc.name, 24)), name_style),
            Span::styled(format!("{} ", pad_to_width(&svc.environment, 7)), dim_style),
            Span::styled(
                format!("{} ", pad_to_width(&svc.commit_or_image, 11)),
                dim_style,
            ),
            Span::styled(format!("  {:>5}  ", pad_to_width(&age, 5)), dim_style),
            Span::styled(format!(" {}", pad_to_width(&sync, 10)), sync_style),
        ];

        let used: usize = spans.iter().map(|s| display_width(&s.content)).sum();
        if used < content_width {
            spans.push(Span::styled(
                " ".repeat(content_width - used),
                theme.fg_style(),
            ));
        }
        spans.push(bar_ch);
        lines.push(Line::from(spans));
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn render_selected_inspector(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    filtered: &[&ServiceSummary],
) {
    let theme = &state.theme;
    let rows = Layout::vertical([
        Constraint::Length(1), // section rule
        Constraint::Length(1), // name + status | Enter history and logs
        Constraint::Length(1), // metadata line
        Constraint::Length(1), // url + o open
        Constraint::Length(1), // hint or provider errors
    ])
    .split(area);

    frame.render_widget(SectionRule::new("selected", "", false, theme), rows[0]);

    let selected = filtered.get(
        state
            .services
            .selected_idx
            .min(filtered.len().saturating_sub(1)),
    );
    if let Some(svc) = selected {
        let left = vec![
            Span::styled(format!(" {} ", svc.name), theme.key_style()),
            Span::styled("· ", theme.dim_style()),
            Span::styled(
                format!("{} {}", svc.status.glyph(), svc.status.label()),
                theme.status_style(&svc.status),
            ),
        ];
        let right = vec![
            Span::styled("Enter", theme.key_style()),
            Span::styled(" history and logs › ", theme.dim_style()),
        ];
        let lw: usize = left.iter().map(|s| display_width(&s.content)).sum();
        let rw: usize = right.iter().map(|s| display_width(&s.content)).sum();
        let gap = (rows[1].width as usize).saturating_sub(lw + rw);
        let mut r1 = left;
        r1.push(Span::raw(" ".repeat(gap)));
        r1.extend(right);
        frame.render_widget(Paragraph::new(Line::from(r1)), rows[1]);

        let age = svc
            .deployed_at
            .map(|t| format_age(t, state.now_utc))
            .unwrap_or_else(|| "-".to_string());
        let refreshed = format_age(svc.last_refresh, state.now_utc);
        let r2 = Line::from(vec![
            Span::styled(
                format!(
                    " {} · {} · {} · commit ",
                    svc.provider.slug(),
                    svc.account,
                    svc.environment
                ),
                theme.dim_style(),
            ),
            Span::styled(svc.commit_or_image.clone(), theme.fg_style()),
            Span::styled(
                format!(" · deployed {age} ago · refreshed {refreshed}"),
                theme.dim_style(),
            ),
        ]);
        frame.render_widget(Paragraph::new(r2), rows[2]);

        let clean_url = svc
            .dashboard_url
            .strip_prefix("https://")
            .unwrap_or(&svc.dashboard_url);
        let r3 = Line::from(vec![
            Span::styled(format!(" {clean_url} · "), theme.dim_style()),
            Span::styled("o", theme.key_style()),
            Span::styled(" open", theme.dim_style()),
        ]);
        frame.render_widget(Paragraph::new(r3), rows[3]);
    }

    if !state.services.provider_errors.is_empty() {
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
                truncate_with_ellipsis(&msg, rows[4].width as usize),
                theme.bad_style(),
            )),
            rows[4],
        );
    } else if selected.is_some() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                " Enter to open history and logs",
                theme.dim_style(),
            )),
            rows[4],
        );
    }
}

/// Render an integer as 3 terminal rows using 3x5 half-block pixel digits (`▀`, `▄`, `█`).
fn render_pixel_number(n: usize) -> [String; 3] {
    let s = n.to_string();
    let mut rows = [String::new(), String::new(), String::new()];
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 {
            for r in &mut rows {
                r.push(' ');
            }
        }
        let glyph = pixel_digit(ch);
        for r in 0..3 {
            rows[r].push_str(glyph[r]);
        }
    }
    rows
}

fn pixel_digit(ch: char) -> [&'static str; 3] {
    match ch {
        '0' => ["█▀█", "█ █", "▀▀▀"],
        '1' => ["▀█ ", " █ ", "▀▀▀"],
        '2' => ["▀▀█", "█▀▀", "▀▀▀"],
        '3' => ["▀▀█", "▀▀█", "▀▀▀"],
        '4' => ["█ █", "▀▀█", "  ▀"],
        '5' => ["█▀▀", "▀▀█", "▀▀▀"],
        '6' => ["█▀▀", "█▀█", "▀▀▀"],
        '7' => ["▀▀█", "  █", "  ▀"],
        '8' => ["█▀█", "█▀█", "▀▀▀"],
        '9' => ["█▀█", "▀▀█", "▀▀▀"],
        _ => ["   ", "   ", "   "],
    }
}
