use std::collections::HashMap;

use chrono::{Datelike, Duration, Local, NaiveDate};
use rune::{
    Anim, Cursor, El, PointerEvent, Shape, Spring, TextStyle, Tx, canvas, col, el, row, text,
};
use toktally_core::model::DailyUsagePoint;
use toktally_core::{format_tokens, format_usd};

use crate::charts::{daily_metric_value, format_metric_value};
use crate::state::AppState;
use crate::theme::AppTheme;

const WEEKS: usize = 53;
const DAYS_PER_WEEK: usize = 7;
const MIN_CELL_SIZE: f32 = 12.0;
const MAX_CELL_SIZE: f32 = 24.0;
const MIN_CELL_GAP: f32 = 3.0;
const MAX_CELL_GAP: f32 = 6.0;
const DAY_RAIL_W: f32 = 28.0;
const DAY_RAIL_GAP: f32 = 6.0;
const DAY_RAIL_OFFSET: f32 = DAY_RAIL_W + DAY_RAIL_GAP;
/// Non-grid horizontal chrome: sidebar (204) + divider (1) + main padding (40)
/// + card padding/border (34) + day rail (28) + rail gap (6) + margin (8).
const HORIZONTAL_CHROME_PX: f32 = 321.0;

#[derive(Debug, Clone, Copy)]
struct HeatmapMetrics {
    cell_size: f32,
    cell_step: f32,
    grid_w: f32,
    grid_h: f32,
    needs_scroll: bool,
}

impl HeatmapMetrics {
    fn for_window_width(window_width: f32) -> Self {
        let avail_w = (window_width - HORIZONTAL_CHROME_PX).max(0.0);
        let min_grid_w = WEEKS as f32 * MIN_CELL_SIZE + (WEEKS - 1) as f32 * MIN_CELL_GAP;

        let (cell_size, cell_gap) = if avail_w <= min_grid_w {
            (MIN_CELL_SIZE, MIN_CELL_GAP)
        } else {
            // Choose exact integer `(cell, gap)` so every cell sits on crisp integer pixels
            // (eliminating fractional-pixel border drift) while filling the card width cleanly.
            let mut best = (MIN_CELL_SIZE, MIN_CELL_GAP, min_grid_w);
            for gap_i in (MIN_CELL_GAP as i32)..=(MAX_CELL_GAP as i32) {
                let gap = gap_i as f32;
                let max_cell = ((avail_w - (WEEKS - 1) as f32 * gap) / WEEKS as f32).floor();
                if max_cell < MIN_CELL_SIZE {
                    continue;
                }
                let cell = max_cell.min(MAX_CELL_SIZE);
                let gw = WEEKS as f32 * cell + (WEEKS - 1) as f32 * gap;
                // Prefer larger total fill width, breaking ties toward ~4:1 cell-to-gap ratio.
                let ratio_diff = (cell / gap - 4.0).abs();
                let best_ratio_diff = (best.0 / best.1 - 4.0).abs();
                if gw > best.2 + 0.5 || ((gw - best.2).abs() <= 0.5 && ratio_diff < best_ratio_diff)
                {
                    best = (cell, gap, gw);
                }
            }
            (best.0, best.1)
        };

        let cell_step = cell_size + cell_gap;
        let grid_w = WEEKS as f32 * cell_step - cell_gap;
        let grid_h = DAYS_PER_WEEK as f32 * cell_step - cell_gap;
        let needs_scroll = grid_w > avail_w + 1.0;

        Self {
            cell_size,
            cell_step,
            grid_w,
            grid_h,
            needs_scroll,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HeatmapHit {
    /// Cursor is directly on a valid (non-future) day cell.
    Date(String),
    /// Cursor is inside the 3–6px inter-cell gap — preserve previous hover to avoid readout flicker.
    Gap,
    /// Cursor is outside the grid or over a future-date slot — clear hover cleanly.
    OutsideOrFuture,
}

/// Classifies local `(x, y)` inside the heatmap canvas into a valid cell date,
/// an inter-cell gap (for hover hysteresis), or an out-of-bounds / future slot.
fn heatmap_hit_at(
    x: f32,
    y: f32,
    m: HeatmapMetrics,
    start_mon: NaiveDate,
    today: NaiveDate,
) -> HeatmapHit {
    if x < 0.0 || y < 0.0 || x >= m.grid_w || y >= m.grid_h {
        return HeatmapHit::OutsideOrFuture;
    }
    let col_idx = (x / m.cell_step).floor() as usize;
    let row_idx = (y / m.cell_step).floor() as usize;
    if col_idx >= WEEKS || row_idx >= DAYS_PER_WEEK {
        return HeatmapHit::OutsideOrFuture;
    }
    let date = start_mon + Duration::days((col_idx * DAYS_PER_WEEK + row_idx) as i64);
    if date > today {
        return HeatmapHit::OutsideOrFuture;
    }
    let in_col = x - col_idx as f32 * m.cell_step;
    let in_row = y - row_idx as f32 * m.cell_step;
    if in_col > m.cell_size || in_row > m.cell_size {
        return HeatmapHit::Gap;
    }
    HeatmapHit::Date(date.format("%Y-%m-%d").to_string())
}

/// Renders a responsive 53-week × 7-day interactive usage heatmap backed by a single
/// GPU `canvas` (`Shape`) that scales smoothly with the window width.
pub fn build_heatmap(s: &AppState, t: &AppTheme, window_width: f32) -> El {
    let k = &t.kit;
    let metric = s.chart_metric;
    let hm = HeatmapMetrics::for_window_width(window_width);

    let mut by_date: HashMap<&str, &DailyUsagePoint> =
        HashMap::with_capacity(s.snapshot.heatmap_days.len());
    let mut non_zero: Vec<f64> = Vec::new();
    for d in &s.snapshot.heatmap_days {
        by_date.insert(d.local_date.as_str(), d);
        let v = daily_metric_value(d, metric);
        if v > 0.0 {
            non_zero.push(v);
        }
    }
    non_zero.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    // Quantile thresholds so high-usage outlier days don't flatten the rest of the year.
    let q = |p: f64| -> f64 {
        if non_zero.is_empty() {
            return 0.0;
        }
        let idx = ((non_zero.len() - 1) as f64 * p).round() as usize;
        non_zero[idx]
    };
    let t1 = q(0.25);
    let t2 = q(0.55);
    let t3 = q(0.82);

    let level_for = |val: f64| -> usize {
        if val <= 0.0 {
            0
        } else if val <= t1 {
            1
        } else if val <= t2 {
            2
        } else if val <= t3 {
            3
        } else {
            4
        }
    };

    // Align 53 ISO weeks ending on this week's Sunday (Mon=0 .. Sun=6).
    let today = Local::now().date_naive();
    let days_from_mon = today.weekday().num_days_from_monday() as i64;
    let end_sun = today + Duration::days(6 - days_from_mon);
    let start_mon = end_sun - Duration::days((WEEKS * DAYS_PER_WEEK - 1) as i64);

    // Month header row
    let mut month_labels = row()
        .key("hm-months")
        .pl(DAY_RAIL_OFFSET)
        .h(16.0)
        .items_center();
    let mut prev_month = 0u32;
    for w in 0..WEEKS {
        let week_start = start_mon + Duration::days((w * DAYS_PER_WEEK) as i64);
        let m = week_start.month();
        let label = if m != prev_month && (w == 0 || week_start.day() <= 7) {
            prev_month = m;
            format!("{m}月")
        } else {
            String::new()
        };
        month_labels = month_labels.child(
            el().w(hm.cell_step)
                .h(16.0)
                .child(text(label).font(t.body_font(10.0)).color(k.c.text_faint)),
        );
    }

    // Weekday rail (Mon..Sun, 4 labels on rows 0/2/4/6 positioned at exact cell y coordinates)
    let day_font = TextStyle {
        size: 10.5,
        line_height: 11.0,
        ..t.body_font(10.5)
    };
    let mut day_rail = el().key("hm-days").size(DAY_RAIL_W, hm.grid_h);
    for (row_idx, lbl) in [(0usize, "周一"), (2, "周三"), (4, "周五"), (6, "周日")] {
        let y = row_idx as f32 * hm.cell_step;
        day_rail = day_rail.child(
            row()
                .size(DAY_RAIL_W, hm.cell_size)
                .min_h(0.0)
                .justify_end()
                .items_center()
                .absolute(0.0, y)
                .child(text(lbl).font(day_font).color(k.c.text_faint)),
        );
    }

    // Single GPU vector canvas for all resting 53 × 7 rounded cells; the at-most-two
    // active cells (selected / hovered) render as single analytical SDF `El` quads with
    // `.border(...)` so all four border edges and corners stay 100% uniform at any DPI scale.
    let cell_radius = (hm.cell_size * 0.22).round().clamp(3.0, 5.0);
    let mut shape = Shape::new();
    let mut selected_cell: Option<(f32, f32, rune::Color)> = None;
    let mut hovered_cell: Option<(f32, f32, rune::Color)> = None;
    let mut date_buf = String::with_capacity(10);
    for w in 0..WEEKS {
        let x = w as f32 * hm.cell_step;
        for d in 0..DAYS_PER_WEEK {
            let y = d as f32 * hm.cell_step;
            let date = start_mon + Duration::days((w * DAYS_PER_WEEK + d) as i64);
            date_buf.clear();
            use std::fmt::Write;
            let _ = write!(
                date_buf,
                "{:04}-{:02}-{:02}",
                date.year(),
                date.month(),
                date.day()
            );

            let is_future = date > today;
            let point = by_date.get(date_buf.as_str()).copied();
            let val = point.map(|p| daily_metric_value(p, metric)).unwrap_or(0.0);
            let lvl = if is_future { 0 } else { level_for(val) };
            let fill = if is_future {
                t.heatmap_levels[0].alpha(0.35)
            } else {
                t.heatmap_levels[lvl]
            };

            let is_selected = s.snapshot.selected_day.as_deref() == Some(date_buf.as_str());
            let is_hovered = s.hovered_heatmap_day.as_deref() == Some(date_buf.as_str());

            if is_selected {
                selected_cell = Some((x, y, fill));
            } else if is_hovered && !is_future {
                hovered_cell = Some((x, y, fill));
            } else {
                shape = shape.rounded_rect([x, y, hm.cell_size, hm.cell_size], cell_radius, fill);
            }
        }
    }

    let mut grid_el = el()
        .key("hm-weeks")
        .size(hm.grid_w, hm.grid_h)
        .cursor(Cursor::Pointer)
        .on_pointer_move_local(move |st: &mut AppState, p: PointerEvent, tx: &mut Tx| {
            match heatmap_hit_at(p.x, p.y, hm, start_mon, today) {
                HeatmapHit::Date(date) => {
                    if st.hovered_heatmap_day.as_deref() == Some(date.as_str()) {
                        tx.live_only();
                    } else {
                        st.hovered_heatmap_day = Some(date);
                        tx.instant();
                    }
                }
                HeatmapHit::Gap => {
                    // Hold the previous hovered day while crossing inter-cell gaps so the
                    // top readout never flashes back to `selected_day`.
                    tx.live_only();
                }
                HeatmapHit::OutsideOrFuture => {
                    if st.hovered_heatmap_day.is_some() {
                        st.hovered_heatmap_day = None;
                        tx.instant();
                    } else {
                        tx.live_only();
                    }
                }
            }
        })
        .on_press(move |st: &mut AppState, tx: &mut Tx| {
            let hit = match tx.press_point() {
                Some(p) => match heatmap_hit_at(p.x, p.y, hm, start_mon, today) {
                    HeatmapHit::Date(date) => Some(date),
                    HeatmapHit::Gap | HeatmapHit::OutsideOrFuture => None,
                },
                None => st.hovered_heatmap_day.clone(),
            };
            if let Some(date) = hit {
                st.select_day(Some(date));
                tx.instant();
            } else {
                tx.live_only();
            }
        })
        .on_hover_change(|st: &mut AppState, inside: bool, tx: &mut Tx| {
            if !inside && st.hovered_heatmap_day.is_some() {
                st.hovered_heatmap_day = None;
                tx.instant();
            } else {
                tx.live_only();
            }
        })
        .child(canvas(shape).size(hm.grid_w, hm.grid_h));

    if let Some((x, y, fill)) = hovered_cell {
        grid_el = grid_el.child(
            el().key(format!("hm-cell-hover-{x:.0}-{y:.0}"))
                .size(hm.cell_size, hm.cell_size)
                .radius(cell_radius)
                .fill(fill)
                .border(1.5, k.c.text_base.alpha(0.75))
                .absolute(x, y)
                .motion(Spring::NONE)
                .frame_motion(Anim::INSTANT)
                .hover_passes_below(),
        );
    }
    if let Some((x, y, fill)) = selected_cell {
        grid_el = grid_el.child(
            el().key(format!("hm-cell-selected-{x:.0}-{y:.0}"))
                .size(hm.cell_size, hm.cell_size)
                .radius(cell_radius)
                .fill(fill)
                .border(2.0, t.selected_ring)
                .absolute(x, y)
                .motion(Spring::NONE)
                .frame_motion(Anim::INSTANT)
                .hover_passes_below(),
        );
    }

    // Active readout (hovered day takes priority, else selected day)
    let active_date = s
        .hovered_heatmap_day
        .as_deref()
        .or(s.snapshot.selected_day.as_deref());
    let readout = if let Some(date) = active_date {
        if let Some(p) = by_date.get(date) {
            format!(
                "{}  ·  {} Tokens  ·  {}  ·  {} 次请求",
                p.local_date,
                format_tokens(p.total_tokens),
                if p.unpriced_requests == p.requests && p.requests > 0 {
                    "—".to_owned()
                } else {
                    format_usd(p.total_cost_usd)
                },
                p.requests
            )
        } else {
            format!("{date}  ·  当日无使用记录")
        }
    } else {
        "点击任意日期查看当日 24 小时分布".to_owned()
    };

    // Legend row
    let mut legend = row()
        .gap(4.0)
        .items_center()
        .child(text("少").font(t.body_font(10.5)).color(k.c.text_faint));
    for c in t.heatmap_levels {
        legend = legend.child(el().size(10.0, 10.0).radius(2.0).fill(c));
    }
    legend = legend.child(text("多").font(t.body_font(10.5)).color(k.c.text_faint));

    let active_days = non_zero.len();
    let max_val = non_zero.last().copied().unwrap_or(0.0);

    col()
        .key("heatmap-panel")
        .w_full()
        .gap(8.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(text(readout).font(t.mono_font(11.5)).color(k.c.text_muted))
                .child(
                    row()
                        .gap(12.0)
                        .items_center()
                        .child(
                            text(format!(
                                "活跃 {} 天 · 峰值 {}",
                                active_days,
                                format_metric_value(max_val, metric)
                            ))
                            .font(t.body_font(11.0))
                            .color(k.c.text_faint),
                        )
                        .child(legend),
                ),
        )
        .child({
            let grid_block = col()
                .w(hm.grid_w + DAY_RAIL_OFFSET)
                .gap(3.0)
                .items_start()
                .child(month_labels)
                .child(
                    row()
                        .w(hm.grid_w + DAY_RAIL_OFFSET)
                        .gap(DAY_RAIL_GAP)
                        .items_start()
                        .child(day_rail)
                        .child(grid_el),
                );
            if hm.needs_scroll {
                row().key("hm-scroll").w_full().scroll_x().child(grid_block)
            } else {
                row()
                    .key("hm-scroll")
                    .w_full()
                    .justify_center()
                    .child(grid_block)
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heatmap_hit_classifies_cells_gaps_and_future_slots() {
        let hm = HeatmapMetrics::for_window_width(1260.0);
        let today = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap(); // Wednesday (row 2)
        let days_from_mon = today.weekday().num_days_from_monday() as i64;
        let end_sun = today + Duration::days(6 - days_from_mon);
        let start_mon = end_sun - Duration::days((WEEKS * DAYS_PER_WEEK - 1) as i64);

        // Interior cell (week 10, Mon) -> Date
        let x_cell = 10.0 * hm.cell_step + hm.cell_size * 0.5;
        let y_cell = hm.cell_size * 0.5;
        assert_eq!(
            heatmap_hit_at(x_cell, y_cell, hm, start_mon, today),
            HeatmapHit::Date(
                (start_mon + Duration::days(70))
                    .format("%Y-%m-%d")
                    .to_string()
            )
        );

        // Horizontal gap right after week 10 cell -> Gap (preserves previous hover)
        let x_gap = 10.0 * hm.cell_step + hm.cell_size + 1.0;
        assert_eq!(
            heatmap_hit_at(x_gap, y_cell, hm, start_mon, today),
            HeatmapHit::Gap
        );

        // Vertical gap below row 0 -> Gap
        let y_gap = hm.cell_size + 1.0;
        assert_eq!(
            heatmap_hit_at(x_cell, y_gap, hm, start_mon, today),
            HeatmapHit::Gap
        );

        // Future day slot (last week, Thursday = row 3 when today is Wed) -> OutsideOrFuture
        let x_last = (WEEKS - 1) as f32 * hm.cell_step + hm.cell_size * 0.5;
        let y_thu = 3.0 * hm.cell_step + hm.cell_size * 0.5;
        assert_eq!(
            heatmap_hit_at(x_last, y_thu, hm, start_mon, today),
            HeatmapHit::OutsideOrFuture
        );

        // Outside bounds -> OutsideOrFuture
        assert_eq!(
            heatmap_hit_at(-1.0, y_cell, hm, start_mon, today),
            HeatmapHit::OutsideOrFuture
        );
    }
}
