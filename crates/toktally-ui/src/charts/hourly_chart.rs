use rune::{El, col, el, row, text};
use rune_kit::{HoverCard, Placement};
use toktally_core::model::HourlyUsagePoint;
use toktally_core::{format_tokens, format_usd};

use crate::charts::format_metric_value;
use crate::state::{AppState, ChartMetric};
use crate::theme::AppTheme;

fn hour_value(h: &HourlyUsagePoint, metric: ChartMetric) -> f64 {
    match metric {
        ChartMetric::Tokens => h.total_tokens as f64,
        ChartMetric::Cost => h.total_cost_usd,
        ChartMetric::Requests => h.requests as f64,
    }
}

fn push_passthrough_hover_card(card: HoverCard, k: &rune_kit::Kit, layer: &mut Vec<El>) {
    let start = layer.len();
    card.build_overlay(k, layer);
    for ov in &mut layer[start..] {
        let taken = std::mem::replace(ov, el());
        *ov = taken.hover_passes_below().wheel_passes_below();
    }
}

fn hover_kv_row(t: &AppTheme, label: &str, value: String, active: bool) -> El {
    let k = &t.kit;
    row()
        .w_full()
        .justify_between()
        .items_center()
        .gap(12.0)
        .child(text(label).font(t.body_font(11.0)).color(if active {
            k.c.text_base
        } else {
            k.c.text_muted
        }))
        .child(text(value).font(t.mono_font(11.5)).color(if active {
            k.c.text_base
        } else {
            k.c.text_muted
        }))
}

/// Renders the 24-hour distribution bar chart for the currently drilled-down day,
/// showing a floating `HoverCard` anchored to the hovered hour column.
pub fn build_hourly_chart(s: &AppState, t: &AppTheme, layer: &mut Vec<El>) -> El {
    let k = &t.kit;
    let metric = s.chart_metric;
    let hours = &s.snapshot.selected_day_hourly;
    if hours.is_empty() {
        return el();
    }

    let max_val = hours
        .iter()
        .map(|h| hour_value(h, metric))
        .fold(0.0f64, f64::max)
        .max(1e-6);

    let plot_h = 84.0f32;
    let hovered = s.hovered_hour_idx.filter(|&i| i < hours.len());

    let subtitle = format!(
        "24 小时分布（峰值 {}）",
        format_metric_value(max_val, metric)
    );

    let mut bars = row()
        .key("hourly-bars")
        .w_full()
        .h(plot_h)
        .gap(3.0)
        .items_end();
    let mut labels = row().w_full().gap(3.0);

    for (i, h) in hours.iter().enumerate() {
        let v = hour_value(h, metric);
        let frac = (v / max_val) as f32;
        let bar_h = if v > 0.0 {
            (frac * (plot_h - 4.0)).max(3.0)
        } else {
            0.0
        };
        let is_hovered = hovered == Some(i);
        let dim = hovered.is_some_and(|hi| hi != i);
        let color = if dim {
            k.c.bg_accent.alpha(0.35)
        } else {
            k.c.bg_accent
        };

        let mut slot = col()
            .key(format!("hr-{i}"))
            .grow(1.0)
            .h(plot_h)
            .justify_end()
            .items_center()
            .radius(3.0)
            .on_hover(move |st: &mut AppState| {
                st.hovered_hour_idx = Some(i);
            });
        if is_hovered {
            slot = slot.fill(k.c.text_base.alpha(if t.dark { 0.07 } else { 0.06 }));
        }
        if bar_h > 0.0 {
            slot = slot.child(el().w_full().max_w(22.0).h(bar_h).radius(2.5).fill(color));
        }
        bars = bars.child(slot);

        let lbl = if i % 3 == 0 || i == 23 {
            format!("{i:02}")
        } else {
            String::new()
        };
        labels = labels.child(el().grow(1.0).center().child(
            text(lbl).font(t.mono_font(9.5)).color(if is_hovered {
                k.c.text_base
            } else {
                k.c.text_faint
            }),
        ));
    }

    if let Some(idx) = hovered {
        let h = &hours[idx];
        let day_tag = s
            .snapshot
            .selected_day
            .as_deref()
            .map(|d| if d.len() >= 10 { &d[5..10] } else { d })
            .unwrap_or("");
        let cost_text = if h.requests == 0 {
            "—".to_owned()
        } else {
            format_usd(h.total_cost_usd)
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
                    .gap(8.0)
                    .child(
                        text(format!("{:02}:00 – {:02}:59", h.local_hour, h.local_hour))
                            .font(t.mono_font(12.0))
                            .color(k.c.text_base),
                    )
                    .child(text(day_tag).font(t.mono_font(10.5)).color(k.c.text_faint)),
            )
            .child(el().w_full().h(1.0).fill(k.c.border_muted))
            .child(
                col()
                    .w_full()
                    .gap(4.0)
                    .child(hover_kv_row(
                        t,
                        "Token",
                        format_tokens(h.total_tokens),
                        metric == ChartMetric::Tokens,
                    ))
                    .child(hover_kv_row(
                        t,
                        "估算费用",
                        cost_text,
                        metric == ChartMetric::Cost,
                    ))
                    .child(hover_kv_row(
                        t,
                        "请求数",
                        format!("{} 次", h.requests),
                        metric == ChartMetric::Requests,
                    )),
            );

        let card = HoverCard::new("hourly-bar-hover")
            .open(true)
            .anchor_key(format!("hr-{idx}"))
            .placement(Placement::Top)
            .gutter(8.0)
            .boundary("main-scroll")
            .min_width(188.0)
            .max_width(232.0)
            .child(card_body);
        push_passthrough_hover_card(card, k, layer);
    }

    col()
        .key("hourly-chart")
        .w_full()
        .gap(6.0)
        .on_hover_change(|st: &mut AppState, inside: bool, tx| {
            if !inside && st.hovered_hour_idx.is_some() {
                st.hovered_hour_idx = None;
            } else {
                tx.live_only();
            }
        })
        .child(text(subtitle).font(t.body_font(11.0)).color(k.c.text_muted))
        .child(bars)
        .child(el().w_full().h(1.0).fill(k.c.border_muted))
        .child(labels)
}
