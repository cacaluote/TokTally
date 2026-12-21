pub mod dashboard;
pub mod date_filter;
pub mod details;
pub mod pricing;
pub mod settings;
pub mod splash;

use chrono::{DateTime, Local};
use rune::{Cursor, El, IntoPressHandler, col, el, icon, row, text};
use toktally_core::model::{AgentKind, SortDir};

use crate::icons;
use crate::theme::AppTheme;

/// Clickable sortable column header with clear active direction arrow or muted `↕` hint.
pub fn sortable_header<M>(
    key: impl Into<String>,
    label: &str,
    w: f32,
    active_dir: Option<SortDir>,
    t: &AppTheme,
    on_press: impl IntoPressHandler<M>,
) -> El {
    let k = &t.kit;
    let (sort_icon, icon_color, text_color, text_font) = match active_dir {
        Some(SortDir::Asc) => (
            &icons::SORT_ASC,
            k.c.bg_accent,
            k.c.text_base,
            t.title_font(11.0),
        ),
        Some(SortDir::Desc) => (
            &icons::SORT_DESC,
            k.c.bg_accent,
            k.c.text_base,
            t.title_font(11.0),
        ),
        None => (
            &icons::SORT_NONE,
            k.c.text_faint.alpha(0.55),
            k.c.text_faint,
            t.body_font(11.0),
        ),
    };
    row()
        .key(key.into())
        .w(w)
        .h(20.0)
        .gap(3.0)
        .items_center()
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(text(label).font(text_font).color(text_color))
        .child(icon(sort_icon, 11.5).color(icon_color))
}

/// Flex-growing variant of [`sortable_header`] so table columns scale proportionally on wide screens
/// while keeping headers aligned pixel-for-pixel with data cells.
pub fn sortable_header_flex<M>(
    key: impl Into<String>,
    label: &str,
    weight: f32,
    min_w: f32,
    active_dir: Option<SortDir>,
    t: &AppTheme,
    on_press: impl IntoPressHandler<M>,
) -> El {
    let k = &t.kit;
    let (sort_icon, icon_color, text_color, text_font) = match active_dir {
        Some(SortDir::Asc) => (
            &icons::SORT_ASC,
            k.c.bg_accent,
            k.c.text_base,
            t.title_font(11.0),
        ),
        Some(SortDir::Desc) => (
            &icons::SORT_DESC,
            k.c.bg_accent,
            k.c.text_base,
            t.title_font(11.0),
        ),
        None => (
            &icons::SORT_NONE,
            k.c.text_faint.alpha(0.55),
            k.c.text_faint,
            t.body_font(11.0),
        ),
    };
    row()
        .key(key.into())
        .grow(weight)
        .shrink()
        .min_w(min_w)
        .h(20.0)
        .gap(3.0)
        .items_center()
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(text(label).font(text_font).color(text_color))
        .child(icon(sort_icon, 11.5).color(icon_color))
}

/// Consistent elevated panel card surface used across all views.
pub fn panel(t: &AppTheme) -> El {
    let k = &t.kit;
    col()
        .w_full()
        .pt(14.0)
        .pb(14.0)
        .pl(16.0)
        .pr(16.0)
        .gap(10.0)
        .radius(k.radius.lg)
        .fill(t.card_bg)
        .border(1.0, k.c.border_muted)
}

/// Bare brand icon with hover tooltip showing the full app name.
pub fn agent_icon_tip(agent: AgentKind, size: f32, t: &AppTheme) -> El {
    let k = &t.kit;
    el().size(size + 2.0, size + 2.0)
        .center()
        .help(agent.display_name())
        .child(icon(icons::agent_icon(agent), size).color(k.c.text_base))
}

pub fn format_ts_short(ts_ms: i64) -> String {
    DateTime::from_timestamp_millis(ts_ms)
        .map(|dt| dt.with_timezone(&Local).format("%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "—".to_owned())
}

pub fn format_ts_full(ts_ms: i64) -> String {
    DateTime::from_timestamp_millis(ts_ms)
        .map(|dt| {
            dt.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "—".to_owned())
}
