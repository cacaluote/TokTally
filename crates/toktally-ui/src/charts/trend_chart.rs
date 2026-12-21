use rune::{Cursor, El, col, el, icon, row, text};
use rune_kit::{HoverCard, Placement};
use toktally_core::model::{AgentKind, DailyUsagePoint};
use toktally_core::{format_tokens, format_usd};

use crate::charts::{daily_metric_value, format_metric_value};
use crate::icons;
use crate::state::{AppState, ChartMetric};
use crate::theme::AppTheme;

fn push_passthrough_hover_card(card: HoverCard, k: &rune_kit::Kit, layer: &mut Vec<El>) {
    let start = layer.len();
    card.build_overlay(k, layer);
    for ov in &mut layer[start..] {
        let taken = std::mem::replace(ov, el());
        *ov = taken.hover_passes_below().wheel_passes_below();
    }
}

fn agent_metric_row(t: &AppTheme, agent: AgentKind, value_str: String, active: bool) -> El {
    let k = &t.kit;
    row()
        .w_full()
        .justify_between()
        .items_center()
        .gap(12.0)
        .child(
            row()
                .gap(6.0)
                .items_center()
                .child(el().size(6.0, 6.0).radius(2.0).fill(if active {
                    t.agent_color(agent)
                } else {
                    t.agent_color(agent).alpha(0.35)
                }))
                .child(icon(icons::agent_icon(agent), 13.0).color(if active {
                    k.c.text_base
                } else {
                    k.c.text_faint
                }))
                .child(
                    text(agent.display_name())
                        .font(t.body_font(11.0))
                        .color(if active {
                            k.c.text_base
                        } else {
                            k.c.text_faint
                        }),
                ),
        )
        .child(text(value_str).font(t.mono_font(11.5)).color(if active {
            k.c.text_base
        } else {
            k.c.text_faint
        }))
}

/// Renders a stacked daily trend bar chart broken down by Agent (Claude / Codex / AGY),
/// displaying a floating `HoverCard` anchored to the hovered day column.
pub fn build_trend_chart(s: &AppState, t: &AppTheme, layer: &mut Vec<El>) -> El {
    let k = &t.kit;
    let metric = s.chart_metric;
    let days = &s.snapshot.daily_trend;

    if days.is_empty() {
        return el().w_full().h(180.0).center().child(
            text("当前筛选范围内暂无用量记录")
                .font(t.body_font(12.5))
                .color(k.c.text_faint),
        );
    }

    // Show up to the latest 31 active days so bars remain legible and crisp.
    let slice: &[DailyUsagePoint] = if days.len() > 31 {
        &days[days.len() - 31..]
    } else {
        days.as_slice()
    };

    let max_val = slice
        .iter()
        .map(|d| daily_metric_value(d, metric))
        .fold(0.0f64, f64::max)
        .max(1e-6);

    let plot_h = 152.0f32;
    let hovered = s.hovered_trend_idx.filter(|&i| i < slice.len());

    let subtitle = format!(
        "近 {} 个活跃日趋势（峰值 {}）",
        slice.len(),
        format_metric_value(max_val, metric)
    );

    // Legend: stacked-bar color swatch + brand icon with full-name hover tooltip
    let legend_dot = |agent: AgentKind| {
        row()
            .gap(4.0)
            .items_center()
            .help(agent.display_name())
            .child(el().size(7.0, 7.0).radius(2.0).fill(t.agent_color(agent)))
            .child(icon(icons::agent_icon(agent), 13.5).color(k.c.text_base))
    };
    let legend = row()
        .gap(10.0)
        .items_center()
        .child(legend_dot(AgentKind::Claude))
        .child(legend_dot(AgentKind::Codex))
        .child(legend_dot(AgentKind::Agy));

    // Y-axis ticks (top / mid / zero)
    let y_axis = col()
        .w(54.0)
        .h(plot_h)
        .justify_between()
        .items_end()
        .pr(6.0)
        .child(
            text(format_metric_value(max_val, metric))
                .font(t.mono_font(10.0))
                .color(k.c.text_faint),
        )
        .child(
            text(format_metric_value(max_val * 0.5, metric))
                .font(t.mono_font(10.0))
                .color(k.c.text_faint),
        )
        .child(text("0").font(t.mono_font(10.0)).color(k.c.text_faint));

    // Stacked bars row (explicit w_full inside its parent column so bars never collapse to 0 width)
    let mut bars_row = row()
        .key("trend-bars")
        .w_full()
        .h(plot_h)
        .gap(4.0)
        .items_end();

    let mut x_labels = row().w_full().gap(4.0).pl(54.0);
    let label_step = (slice.len() / 6).max(1);

    for (i, d) in slice.iter().enumerate() {
        let (v_claude, v_codex, v_agy) = match metric {
            ChartMetric::Tokens => (
                d.claude_tokens as f64,
                d.codex_tokens as f64,
                d.agy_tokens as f64,
            ),
            ChartMetric::Cost => (d.claude_cost_usd, d.codex_cost_usd, d.agy_cost_usd),
            ChartMetric::Requests => (
                d.claude_requests as f64,
                d.codex_requests as f64,
                d.agy_requests as f64,
            ),
        };
        let total = (v_claude + v_codex + v_agy).max(0.0);
        let is_hovered = hovered == Some(i);
        let dim = hovered.is_some_and(|h| h != i);
        let alpha = if dim { 0.38 } else { 1.0 };

        let h_claude = ((v_claude / max_val) as f32 * (plot_h - 6.0)).max(if v_claude > 0.0 {
            2.0
        } else {
            0.0
        });
        let h_codex = ((v_codex / max_val) as f32 * (plot_h - 6.0)).max(if v_codex > 0.0 {
            2.0
        } else {
            0.0
        });
        let h_agy =
            ((v_agy / max_val) as f32 * (plot_h - 6.0)).max(if v_agy > 0.0 { 2.0 } else { 0.0 });

        let mut stack = col()
            .w_full()
            .max_w(26.0)
            .justify_end()
            .radius(3.0)
            .clip_rounded(3.0);

        // Top to bottom: AGY -> Codex -> Claude
        if h_agy > 0.0 {
            stack = stack.child(el().w_full().h(h_agy).fill(t.agy.alpha(alpha)));
        }
        if h_codex > 0.0 {
            stack = stack.child(el().w_full().h(h_codex).fill(t.codex.alpha(alpha)));
        }
        if h_claude > 0.0 {
            stack = stack.child(el().w_full().h(h_claude).fill(t.claude.alpha(alpha)));
        }

        let date_click = d.local_date.clone();
        let is_selected = s.snapshot.selected_day.as_deref() == Some(d.local_date.as_str());

        let mut bar_slot = col()
            .key(format!("tbar-{i}"))
            .grow(1.0)
            .h(plot_h)
            .justify_end()
            .items_center()
            .cursor(Cursor::Pointer)
            .radius(4.0)
            .on_hover(move |st: &mut AppState| {
                st.hovered_trend_idx = Some(i);
            })
            .on_press(move |st: &mut AppState| {
                st.select_day(Some(date_click.clone()));
            });

        if is_selected {
            bar_slot = bar_slot.fill(k.c.bg_accent.alpha(if t.dark { 0.13 } else { 0.11 }));
        } else if is_hovered {
            bar_slot = bar_slot.fill(k.c.text_base.alpha(if t.dark { 0.06 } else { 0.05 }));
        }
        if total > 0.0 {
            bar_slot = bar_slot.child(stack);
        }

        bars_row = bars_row.child(bar_slot);

        let show_lbl = i == 0 || i == slice.len() - 1 || i % label_step == 0;
        let short_date = if show_lbl && d.local_date.len() >= 10 {
            &d.local_date[5..10]
        } else {
            ""
        };
        x_labels = x_labels.child(
            el().grow(1.0)
                .center()
                .child(text(short_date).font(t.mono_font(9.5)).color(
                    if is_selected || is_hovered {
                        k.c.text_base
                    } else {
                        k.c.text_faint
                    },
                )),
        );
    }

    if let Some(idx) = hovered {
        let d = &slice[idx];
        let (total_str, claude_str, codex_str, agy_str, secondary_summary) = match metric {
            ChartMetric::Tokens => (
                format!("{} Tokens", format_tokens(d.total_tokens)),
                format_tokens(d.claude_tokens),
                format_tokens(d.codex_tokens),
                format_tokens(d.agy_tokens),
                format!(
                    "费用 {} · {} 次请求",
                    format_usd(d.total_cost_usd),
                    d.requests
                ),
            ),
            ChartMetric::Cost => (
                format_usd(d.total_cost_usd),
                format_usd(d.claude_cost_usd),
                format_usd(d.codex_cost_usd),
                format_usd(d.agy_cost_usd),
                format!(
                    "{} Tokens · {} 次请求",
                    format_tokens(d.total_tokens),
                    d.requests
                ),
            ),
            ChartMetric::Requests => (
                format!("{} 次", d.requests),
                format!("{} 次", d.claude_requests),
                format!("{} 次", d.codex_requests),
                format!("{} 次", d.agy_requests),
                format!(
                    "{} Tokens · {}",
                    format_tokens(d.total_tokens),
                    format_usd(d.total_cost_usd)
                ),
            ),
        };

        let card_body = col()
            .w_full()
            .pt(6.0)
            .pb(6.0)
            .pl(8.0)
            .pr(8.0)
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap(10.0)
                    .child(
                        text(d.local_date.as_str())
                            .font(t.mono_font(12.0))
                            .color(k.c.text_base),
                    )
                    .child(text(total_str).font(t.mono_font(11.5)).color(k.c.bg_accent)),
            )
            .child(el().w_full().h(1.0).fill(k.c.border_muted))
            .child(
                col()
                    .w_full()
                    .gap(4.0)
                    .child(agent_metric_row(
                        t,
                        AgentKind::Claude,
                        claude_str,
                        d.claude_requests > 0 || d.claude_tokens > 0,
                    ))
                    .child(agent_metric_row(
                        t,
                        AgentKind::Codex,
                        codex_str,
                        d.codex_requests > 0 || d.codex_tokens > 0,
                    ))
                    .child(agent_metric_row(
                        t,
                        AgentKind::Agy,
                        agy_str,
                        d.agy_requests > 0 || d.agy_tokens > 0,
                    )),
            )
            .child(el().w_full().h(1.0).fill(k.c.border_muted))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap(8.0)
                    .child(
                        text(secondary_summary)
                            .font(t.mono_font(10.0))
                            .color(k.c.text_muted),
                    )
                    .child(
                        text("点击查看当日")
                            .font(t.body_font(10.0))
                            .color(k.c.text_faint),
                    ),
            );

        let card = HoverCard::new("trend-bar-hover")
            .open(true)
            .anchor_key(format!("tbar-{idx}"))
            .placement(Placement::Top)
            .gutter(8.0)
            .boundary("main-scroll")
            .min_width(224.0)
            .max_width(276.0)
            .child(card_body);
        push_passthrough_hover_card(card, k, layer);
    }

    col()
        .key("trend-chart")
        .w_full()
        .gap(8.0)
        .on_hover_change(|st: &mut AppState, inside: bool, tx| {
            if !inside && st.hovered_trend_idx.is_some() {
                st.hovered_trend_idx = None;
            } else {
                tx.live_only();
            }
        })
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    text(subtitle)
                        .font(t.body_font(11.0))
                        .color(k.c.text_muted)
                        .truncate(),
                )
                .child(legend),
        )
        .child(
            row().w_full().items_end().child(y_axis).child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(bars_row)
                    .child(el().w_full().h(1.0).fill(k.c.border_muted)),
            ),
        )
        .child(x_labels)
}
