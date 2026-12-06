use ratatui::style::{Color, Modifier, Style};
use serde::{Deserialize, Serialize};

use crate::domain::DeploymentStatus;

/// Supported color themes from Stage 1 UI spec section 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeKind {
    #[default]
    Green,
    Amber,
    Ice,
}

impl ThemeKind {
    pub fn next(self) -> Self {
        match self {
            ThemeKind::Green => ThemeKind::Amber,
            ThemeKind::Amber => ThemeKind::Ice,
            ThemeKind::Ice => ThemeKind::Green,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ThemeKind::Green => "green",
            ThemeKind::Amber => "amber",
            ThemeKind::Ice => "ice",
        }
    }
}

/// Resolved color and modifier palette respecting `NO_COLOR`.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub kind: ThemeKind,
    pub no_color: bool,
    pub fg: Color,
    pub key: Color,
    pub hi: Color,
    pub dim: Color,
    pub acc: Color,
    pub line: Color,
    pub warn: Color,
    pub bad: Color,
    pub sel: Color,
    pub warn_bg: Color,
    pub chip_fg: Color,
}

impl Theme {
    pub fn from_env(kind: ThemeKind) -> Self {
        let no_color = std::env::var_os("NO_COLOR")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        Self::new(kind, no_color)
    }

    pub fn new(kind: ThemeKind, no_color: bool) -> Self {
        if no_color {
            return Self {
                kind,
                no_color: true,
                fg: Color::Reset,
                key: Color::Reset,
                hi: Color::Reset,
                dim: Color::Reset,
                acc: Color::Reset,
                line: Color::Reset,
                warn: Color::Reset,
                bad: Color::Reset,
                sel: Color::Reset,
                warn_bg: Color::Reset,
                chip_fg: Color::Reset,
            };
        }

        let (fg, hi, dim, acc, line) = match kind {
            ThemeKind::Green => (
                Color::Rgb(0xc3, 0xd0, 0xc6),
                Color::Rgb(0x7f, 0xa9, 0x85),
                Color::Rgb(0x5f, 0x7a, 0x68),
                Color::Rgb(0xb9, 0xe0, 0x8a),
                Color::Rgb(0x2f, 0x4a, 0x3b),
            ),
            ThemeKind::Amber => (
                Color::Rgb(0xd8, 0xcd, 0xb4),
                Color::Rgb(0xc9, 0xa4, 0x5e),
                Color::Rgb(0x8a, 0x7a, 0x58),
                Color::Rgb(0xf0, 0xd2, 0x8a),
                Color::Rgb(0x4d, 0x40, 0x29),
            ),
            ThemeKind::Ice => (
                Color::Rgb(0xcf, 0xd8, 0xe6),
                Color::Rgb(0x82, 0xa4, 0xcc),
                Color::Rgb(0x60, 0x73, 0x8f),
                Color::Rgb(0xa8, 0xd8, 0xee),
                Color::Rgb(0x31, 0x43, 0x5d),
            ),
        };

        Self {
            kind,
            no_color: false,
            fg,
            key: Color::Rgb(0xe4, 0xec, 0xe5),
            hi,
            dim,
            acc,
            line,
            warn: Color::Rgb(0xd9, 0xa9, 0x5b),
            bad: Color::Rgb(0xe0, 0x8f, 0x80),
            sel: Color::Rgb(0x24, 0x3a, 0x2f),
            warn_bg: Color::Rgb(0x3a, 0x30, 0x1c),
            chip_fg: Color::Rgb(0x14, 0x20, 0x19),
        }
    }

    pub fn fg_style(&self) -> Style {
        Style::default().fg(self.fg)
    }

    pub fn key_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.key).add_modifier(Modifier::BOLD)
        }
    }

    pub fn dim_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.dim)
        }
    }

    pub fn hi_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.hi)
        }
    }

    pub fn acc_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.acc)
        }
    }

    pub fn line_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.line)
        }
    }

    pub fn warn_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.warn)
        }
    }

    pub fn bad_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.bad)
        }
    }

    pub fn selected_row_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            Style::default().bg(self.sel).fg(self.fg)
        }
    }

    pub fn active_chip_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            Style::default()
                .bg(self.hi)
                .fg(self.chip_fg)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub fn inactive_chip_style(&self) -> Style {
        self.dim_style()
    }

    pub fn match_highlight_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default()
                .fg(self.warn)
                .bg(self.warn_bg)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub fn status_style(&self, status: &DeploymentStatus) -> Style {
        match status {
            DeploymentStatus::Live => self.hi_style(),
            DeploymentStatus::Building => self.acc_style(),
            DeploymentStatus::Failed => self.bad_style(),
            DeploymentStatus::Canceled | DeploymentStatus::Stopped | DeploymentStatus::Unknown(_) => {
                self.dim_style()
            }
        }
    }
}
