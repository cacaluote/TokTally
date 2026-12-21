use std::sync::OnceLock;

use rune::{Color, TextStyle, color::hex};
use rune_kit::{Kit, PaletteSeed};
use toktally_core::model::{AgentKind, ThemePreference};

pub struct AppTheme {
    pub kit: Kit,
    pub dark: bool,
    pub claude: Color,
    pub codex: Color,
    pub agy: Color,
    pub heatmap_levels: [Color; 5],
    pub selected_ring: Color,
    pub card_bg: Color,
    pub sidebar_bg: Color,
    pub subtle_bg: Color,
}

static DARK_THEME: OnceLock<AppTheme> = OnceLock::new();
static LIGHT_THEME: OnceLock<AppTheme> = OnceLock::new();

impl AppTheme {
    pub fn resolve(pref: ThemePreference, system_dark: bool) -> &'static Self {
        let dark = match pref {
            ThemePreference::System => system_dark,
            ThemePreference::Dark => true,
            ThemePreference::Light => false,
        };
        if dark {
            DARK_THEME.get_or_init(|| Self::new(true))
        } else {
            LIGHT_THEME.get_or_init(|| Self::new(false))
        }
    }

    pub fn new(dark: bool) -> Self {
        let mut kit = if dark {
            Kit::from_palette(PaletteSeed {
                bg: hex("#0E1116").unwrap(),
                fg: hex("#E6EDF3").unwrap(),
                accent: hex("#10B981").unwrap(),
            })
        } else {
            Kit::from_palette(PaletteSeed {
                bg: hex("#F6F8FA").unwrap(),
                fg: hex("#111827").unwrap(),
                accent: hex("#059669").unwrap(),
            })
        };
        // `Kit::from_palette` sets `knob`/`knob_on` to `fg`, which turns switch thumbs
        // dark-gray in light mode. Keep thumbs and accent-surface foregrounds pure white.
        kit.c.knob = Color::WHITE;
        kit.c.knob_on = Color::WHITE;
        if !dark {
            kit.c.submit_fg = Color::WHITE;
            kit.c.submit_icon = Color::WHITE;
        }

        let (claude, codex, agy) = if dark {
            (
                hex("#F59E0B").unwrap(), // Warm Amber for Claude Code
                hex("#60A5FA").unwrap(), // Crisp Cobalt for Codex
                hex("#34D399").unwrap(), // Emerald Teal for Antigravity
            )
        } else {
            (
                hex("#D97706").unwrap(),
                hex("#2563EB").unwrap(),
                hex("#059669").unwrap(),
            )
        };

        let heatmap_levels = if dark {
            [
                hex("#1A2029").unwrap(),
                hex("#0E4429").unwrap(),
                hex("#006D32").unwrap(),
                hex("#26A641").unwrap(),
                hex("#39D353").unwrap(),
            ]
        } else {
            [
                hex("#E8ECEF").unwrap(),
                hex("#B7E4C7").unwrap(),
                hex("#74C69D").unwrap(),
                hex("#40916C").unwrap(),
                hex("#1B4332").unwrap(),
            ]
        };

        let (card_bg, sidebar_bg, subtle_bg, selected_ring) = if dark {
            (
                hex("#151A22").unwrap(),
                hex("#11151C").unwrap(),
                hex("#1B222C").unwrap(),
                hex("#F59E0B").unwrap(),
            )
        } else {
            (
                hex("#FFFFFF").unwrap(),
                hex("#EFF3F7").unwrap(),
                hex("#E9EEF3").unwrap(),
                hex("#D97706").unwrap(),
            )
        };

        Self {
            kit,
            dark,
            claude,
            codex,
            agy,
            heatmap_levels,
            selected_ring,
            card_bg,
            sidebar_bg,
            subtle_bg,
        }
    }

    pub fn agent_color(&self, agent: AgentKind) -> Color {
        match agent {
            AgentKind::Claude => self.claude,
            AgentKind::Codex => self.codex,
            AgentKind::Agy => self.agy,
        }
    }

    pub fn title_font(&self, size: f32) -> TextStyle {
        TextStyle {
            size,
            line_height: size * 1.35,
            ..self.kit.ty.body_medium
        }
    }

    pub fn body_font(&self, size: f32) -> TextStyle {
        TextStyle {
            size,
            line_height: size * 1.4,
            ..self.kit.ty.ui
        }
    }

    pub fn mono_font(&self, size: f32) -> TextStyle {
        TextStyle {
            size,
            line_height: size * 1.35,
            ..self.kit.ty.mono
        }
    }
}
