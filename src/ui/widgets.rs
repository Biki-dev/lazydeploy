use ratatui::{
    buffer::Buffer,
    layout::{Alignment, Rect},
    text::{Line, Span},
    widgets::{Paragraph, Widget},
    Frame,
};
use unicode_width::UnicodeWidthChar;

use crate::app::{AppState, ToastKind};
use crate::theme::Theme;

/// Section header rule: `── label ──────────── right-aligned meta ──`.
pub struct SectionRule<'a> {
    label: &'a str,
    meta: String,
    focused: bool,
    theme: &'a Theme,
}

impl<'a> SectionRule<'a> {
    pub fn new(label: &'a str, meta: impl Into<String>, focused: bool, theme: &'a Theme) -> Self {
        Self {
            label,
            meta: meta.into(),
            focused,
            theme,
        }
    }
}

impl<'a> Widget for SectionRule<'a> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let rule_style = if self.focused {
            self.theme.hi_style()
        } else {
            self.theme.line_style()
        };
        let label_style = if self.focused {
            self.theme.key_style()
        } else {
            self.theme.dim_style()
        };
        let meta_style = if self.focused {
            self.theme.hi_style()
        } else {
            self.theme.dim_style()
        };

        let left_prefix = format!("── {} ", self.label);
        let right_suffix = if self.meta.is_empty() {
            "──".to_string()
        } else {
            format!(" {} ──", self.meta)
        };

        let total = area.width as usize;
        let left_w = display_width(&left_prefix);
        let right_w = display_width(&right_suffix);
        let fill_w = total.saturating_sub(left_w + right_w);
        let fill = "─".repeat(fill_w);

        let line = Line::from(vec![
            Span::styled("── ", rule_style),
            Span::styled(self.label, label_style),
            Span::styled(" ", rule_style),
            Span::styled(fill, rule_style),
            if self.meta.is_empty() {
                Span::styled("──", rule_style)
            } else {
                Span::styled(format!(" {} ", self.meta), meta_style)
            },
            if self.meta.is_empty() {
                Span::raw("")
            } else {
                Span::styled("──", rule_style)
            },
        ]);
        buf.set_line(area.x, area.y, &line, area.width);
    }
}

pub fn render_header(
    frame: &mut Frame,
    area: Rect,
    latency_ms: Option<u64>,
    subtitle: &str,
    theme: &Theme,
) {
    let latency_str = latency_ms
        .map(|ms| format!("{ms}ms"))
        .unwrap_or_else(|| "--ms".to_string());
    let line = Line::from(vec![
        Span::styled("lazydeploy ", theme.key_style()),
        Span::styled(
            concat!("v", env!("CARGO_PKG_VERSION"), " · "),
            theme.dim_style(),
        ),
        Span::styled(format!("● {latency_str}"), theme.acc_style()),
        Span::styled(" · ", theme.dim_style()),
        Span::styled("read-only", theme.fg_style()),
        Span::styled(format!(" · {subtitle}"), theme.dim_style()),
    ]);
    frame.render_widget(Paragraph::new(line).alignment(Alignment::Center), area);
}

pub fn render_toast(frame: &mut Frame, area: Rect, state: &AppState) {
    if let Some(toast) = state.active_toast() {
        let style = match toast.kind {
            ToastKind::Info => state.theme.hi_style(),
            ToastKind::Warn => state.theme.warn_style(),
            ToastKind::Error => state.theme.bad_style(),
        };
        let msg = truncate_with_ellipsis(&toast.message, area.width.saturating_sub(2) as usize);
        frame.render_widget(Paragraph::new(Span::styled(format!(" {msg}"), style)), area);
    }
}

pub fn footer_line(items: &[(&str, &str)], theme: &Theme) -> Line<'static> {
    let mut spans = Vec::with_capacity(items.len() * 4);
    for (idx, (key, label)) in items.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" · ", theme.line_style()));
        }
        spans.push(Span::styled((*key).to_string(), theme.key_style()));
        spans.push(Span::raw(" "));
        spans.push(Span::styled((*label).to_string(), theme.dim_style()));
    }
    Line::from(spans)
}

pub fn display_width(s: &str) -> usize {
    s.chars()
        .map(|c| UnicodeWidthChar::width(c).unwrap_or(0))
        .sum()
}

pub fn truncate_with_ellipsis(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if display_width(s) <= max_width {
        return s.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let target = max_width - 1;
    let mut out = String::new();
    let mut w = 0;
    for ch in s.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > target {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

pub fn pad_to_width(s: &str, width: usize) -> String {
    let truncated = truncate_with_ellipsis(s, width);
    let w = display_width(&truncated);
    if w >= width {
        truncated
    } else {
        format!("{truncated}{}", " ".repeat(width - w))
    }
}
