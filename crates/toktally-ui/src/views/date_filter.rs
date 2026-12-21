use rune::{Color, Cursor, El, col, color::hex, el, icon, row, text};
use rune_kit::{
    CalendarMonth, Checkbox, DateField, DateLabels, HourCycle, MonthGrid, Placement, Popover,
    TimeField, TimeValue, TimeWheel, Weekday, WheelIndicatorStyle, glyphs,
};

use crate::state::{AppState, DatePopupField, DatePreset, now_time_value, today_date_value};
use crate::theme::AppTheme;

fn zh_date_labels() -> DateLabels {
    DateLabels::new()
        .months([
            "1月", "2月", "3月", "4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月", "12月",
        ])
        .months_short([
            "1月", "2月", "3月", "4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月", "12月",
        ])
        .weekdays_short(["日", "一", "二", "三", "四", "五", "六"])
        .weekdays_full([
            "星期日",
            "星期一",
            "星期二",
            "星期三",
            "星期四",
            "星期五",
            "星期六",
        ])
        .month_title_pattern("{year}年{month}")
        .day_label_pattern("{year}年{month}{day}日 {weekday}")
        .prev_year("上一年")
        .prev_month("上一月")
        .next_month("下一月")
        .next_year("下一年")
        .calendar("日历")
        .choose_date("选择日期")
}

/// Renders the date-time filter trigger button and its cc-switch-inspired calendar + HH:MM popover.
pub fn build_date_filter(s: &AppState, t: &AppTheme, layer: &mut Vec<El>) -> El {
    let k = &t.kit;
    let label = s.date_preset.trigger_label();
    let is_active = s.date_preset.is_filtered() || s.date_popup.open;
    let accent_fg = if t.dark {
        hex("#052E16").unwrap()
    } else {
        Color::WHITE
    };

    let trigger_chevron = if s.date_popup.open {
        k.glyph.chevron_up
    } else {
        k.glyph.chevron_down
    };

    let trigger_base = row()
        .key("date-filter-trigger")
        .h(28.0)
        .pl(8.0)
        .pr(6.0)
        .gap(7.0)
        .items_center()
        .radius(k.radius.md)
        .fill(if s.date_popup.open {
            k.c.bg_accent.alpha(if t.dark { 0.14 } else { 0.10 })
        } else {
            k.c.bg_base
        })
        .cursor(Cursor::Pointer)
        .on_press(|st: &mut AppState| st.toggle_date_popup())
        .child(icon(&glyphs::CALENDAR, 14.0).color(if is_active {
            k.c.bg_accent
        } else {
            k.c.icon_muted
        }))
        .child(
            text(label)
                .font(if matches!(s.date_preset, DatePreset::Custom { .. }) {
                    t.mono_font(11.5)
                } else {
                    k.ty.ui_compact
                })
                .color(k.c.text_base),
        )
        .child(
            el().size(20.0, 20.0)
                .center()
                .child(icon(trigger_chevron, 16.0).color(k.c.icon_muted)),
        );

    let trigger = if is_active {
        trigger_base
            .border(1.0, k.c.bg_accent.alpha(0.55))
            .hover(k.c.hover)
            .token_motion(k.motion.control)
    } else {
        k.elevate(trigger_base, k.elevation.input())
            .hover(k.c.hover)
            .token_motion(k.motion.control)
    };

    // Top horizontal quick-preset bar
    let presets: [(&str, DatePreset); 6] = [
        ("当天", DatePreset::Today),
        ("近 24 小时", DatePreset::Last24Hours),
        ("近 7 天", DatePreset::Last7Days),
        ("近 14 天", DatePreset::Last14Days),
        ("近 30 天", DatePreset::Last30Days),
        ("全部", DatePreset::All),
    ];

    let mut preset_bar = row().w_full().gap(8.0).items_center();
    for (title, preset) in presets {
        let selected = s.date_preset == preset;
        let bg = if selected {
            t.subtle_bg
        } else {
            Color::TRANSPARENT
        };
        let border_col = if selected {
            k.c.text_strong.alpha(0.85)
        } else {
            k.c.border_muted
        };
        let border_w = if selected { 1.25 } else { 1.0 };
        let fg = if selected {
            k.c.text_strong
        } else {
            k.c.text_muted
        };
        let mut pill = row()
            .key(format!("date-preset-{title}"))
            .h(28.0)
            .pl(11.0)
            .pr(11.0)
            .center()
            .radius(k.radius.md)
            .fill(bg)
            .border(border_w, border_col)
            .cursor(Cursor::Pointer)
            .on_press(move |st: &mut AppState| st.select_date_preset(preset))
            .child(text(title).font(t.body_font(12.0)).color(fg));
        if !selected {
            pill = pill.hover(k.c.hover);
        }
        preset_bar = preset_bar.child(pill);
    }

    let labels = zh_date_labels();
    let today = today_date_value();
    let until_now = s.date_popup.until_now;
    let active_field = if until_now {
        DatePopupField::Start
    } else {
        s.date_popup.active_field
    };
    let mut nested_layer = Vec::new();

    // Left column: Start card + End card + "结束时间跟随当前时刻" checkbox + Cancel/Confirm buttons
    let start_focused = active_field == DatePopupField::Start;
    let start_clock_open = s.date_popup.time_picker_for == Some(DatePopupField::Start);
    let start_date_field = DateField::new(&s.date_popup.start_date)
        .key("start-date-field")
        .label("开始日期")
        .labels(labels.clone())
        .show_picker(false)
        .leading_icon(false)
        .allow_empty(false)
        .plain()
        .max(today)
        .width(Some(104.0))
        .on_edit(|st: &mut AppState| &mut st.date_popup.start_date)
        .on_change(|st: &mut AppState, d| st.on_date_popup_field_change(DatePopupField::Start, d))
        .on_focus_change(|st: &mut AppState, focused, _| {
            if focused {
                st.focus_date_popup_field(DatePopupField::Start);
            }
        })
        .build(k, &mut nested_layer);

    let start_cal_icon = row()
        .size(24.0, 24.0)
        .center()
        .radius(k.radius.sm)
        .cursor(Cursor::Pointer)
        .hover(k.c.hover)
        .on_press(|st: &mut AppState| {
            st.date_popup.time_picker_for = None;
            st.focus_date_popup_field(DatePopupField::Start);
        })
        .child(icon(&glyphs::CALENDAR, 13.5).color(k.c.text_muted));

    let start_time_field = TimeField::new(&s.date_popup.start_time)
        .key("start-time-field")
        .label("开始时间")
        .labels(labels.clone())
        .hour_cycle(HourCycle::H24)
        .show_seconds(false)
        .leading_icon(false)
        .allow_empty(false)
        .plain()
        .width(Some(62.0))
        .on_edit(|st: &mut AppState| &mut st.date_popup.start_time)
        .on_focus_change(|st: &mut AppState, focused, _| {
            if focused {
                st.focus_date_popup_field(DatePopupField::Start);
            }
        })
        .build(k);

    let mut start_clock_btn = row()
        .key("start-time-clock-btn")
        .size(24.0, 24.0)
        .center()
        .radius(k.radius.sm)
        .cursor(Cursor::Pointer)
        .on_press(|st: &mut AppState| st.toggle_date_popup_time_picker(DatePopupField::Start))
        .child(icon(&glyphs::CLOCK, 13.5).color(if start_clock_open {
            k.c.bg_accent
        } else {
            k.c.text_muted
        }));
    if start_clock_open {
        start_clock_btn =
            start_clock_btn.fill(k.c.bg_accent.alpha(if t.dark { 0.20 } else { 0.14 }));
    } else {
        start_clock_btn = start_clock_btn.hover(k.c.hover);
    }

    let start_card = col()
        .key("date-start-card")
        .w_full()
        .pt(10.0)
        .pb(10.0)
        .pl(12.0)
        .pr(12.0)
        .gap(5.0)
        .radius(10.0)
        .fill(t.subtle_bg)
        .border(
            if start_focused { 1.5 } else { 1.0 },
            if start_focused {
                k.c.bg_accent
            } else {
                k.c.border_muted
            },
        )
        .cursor(Cursor::Pointer)
        .on_press(|st: &mut AppState| st.focus_date_popup_field(DatePopupField::Start))
        .child(
            el().pl(6.0).child(
                text("开始时间")
                    .font(t.body_font(11.5))
                    .color(k.c.text_muted),
            ),
        )
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    row()
                        .items_center()
                        .gap(2.0)
                        .child(start_date_field)
                        .child(start_cal_icon),
                )
                .child(
                    row()
                        .items_center()
                        .gap(2.0)
                        .child(start_time_field)
                        .child(start_clock_btn),
                ),
        );

    let end_focused = !until_now && active_field == DatePopupField::End;
    let end_clock_open = s.date_popup.time_picker_for == Some(DatePopupField::End);
    let end_card = if until_now {
        col()
            .key("date-end-card")
            .w_full()
            .pt(10.0)
            .pb(10.0)
            .pl(12.0)
            .pr(12.0)
            .gap(5.0)
            .radius(10.0)
            .fill(t.subtle_bg.alpha(0.55))
            .border(1.0, k.c.border_muted)
            .child(
                el().pl(6.0).child(
                    text("结束时间")
                        .font(t.body_font(11.5))
                        .color(k.c.text_faint),
                ),
            )
            .child(
                row()
                    .key("end-time-until-now")
                    .w_full()
                    .h(28.0)
                    .pl(6.0)
                    .items_center()
                    .gap(7.0)
                    .child(el().size(6.0, 6.0).radius(3.0).fill(k.c.bg_accent))
                    .child(
                        text("实时跟随当前时刻")
                            .font(t.body_font(12.5))
                            .color(k.c.text_muted),
                    ),
            )
    } else {
        let end_date_field = DateField::new(&s.date_popup.end_date)
            .key("end-date-field")
            .label("结束日期")
            .labels(labels.clone())
            .show_picker(false)
            .leading_icon(false)
            .allow_empty(false)
            .plain()
            .max(today)
            .width(Some(104.0))
            .on_edit(|st: &mut AppState| &mut st.date_popup.end_date)
            .on_change(|st: &mut AppState, d| st.on_date_popup_field_change(DatePopupField::End, d))
            .on_focus_change(|st: &mut AppState, focused, _| {
                if focused {
                    st.focus_date_popup_field(DatePopupField::End);
                }
            })
            .build(k, &mut nested_layer);

        let end_cal_icon = row()
            .size(24.0, 24.0)
            .center()
            .radius(k.radius.sm)
            .cursor(Cursor::Pointer)
            .hover(k.c.hover)
            .on_press(|st: &mut AppState| {
                st.date_popup.time_picker_for = None;
                st.focus_date_popup_field(DatePopupField::End);
            })
            .child(icon(&glyphs::CALENDAR, 13.5).color(k.c.text_muted));

        let end_time_field = TimeField::new(&s.date_popup.end_time)
            .key("end-time-field")
            .label("结束时间")
            .labels(labels)
            .hour_cycle(HourCycle::H24)
            .show_seconds(false)
            .leading_icon(false)
            .allow_empty(false)
            .plain()
            .width(Some(62.0))
            .on_edit(|st: &mut AppState| &mut st.date_popup.end_time)
            .on_focus_change(|st: &mut AppState, focused, _| {
                if focused {
                    st.focus_date_popup_field(DatePopupField::End);
                }
            })
            .build(k);

        let mut end_clock_btn = row()
            .key("end-time-clock-btn")
            .size(24.0, 24.0)
            .center()
            .radius(k.radius.sm)
            .cursor(Cursor::Pointer)
            .on_press(|st: &mut AppState| st.toggle_date_popup_time_picker(DatePopupField::End))
            .child(icon(&glyphs::CLOCK, 13.5).color(if end_clock_open {
                k.c.bg_accent
            } else {
                k.c.text_muted
            }));
        if end_clock_open {
            end_clock_btn =
                end_clock_btn.fill(k.c.bg_accent.alpha(if t.dark { 0.20 } else { 0.14 }));
        } else {
            end_clock_btn = end_clock_btn.hover(k.c.hover);
        }

        col()
            .key("date-end-card")
            .w_full()
            .pt(10.0)
            .pb(10.0)
            .pl(12.0)
            .pr(12.0)
            .gap(5.0)
            .radius(10.0)
            .fill(t.subtle_bg)
            .border(
                if end_focused { 1.5 } else { 1.0 },
                if end_focused {
                    k.c.bg_accent
                } else {
                    k.c.border_muted
                },
            )
            .cursor(Cursor::Pointer)
            .on_press(|st: &mut AppState| st.focus_date_popup_field(DatePopupField::End))
            .child(
                el().pl(6.0).child(
                    text("结束时间")
                        .font(t.body_font(11.5))
                        .color(k.c.text_muted),
                ),
            )
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(
                        row()
                            .items_center()
                            .gap(2.0)
                            .child(end_date_field)
                            .child(end_cal_icon),
                    )
                    .child(
                        row()
                            .items_center()
                            .gap(2.0)
                            .child(end_time_field)
                            .child(end_clock_btn),
                    ),
            )
    };

    let until_now_cb = Checkbox::new(until_now)
        .label("结束时间跟随当前时刻")
        .on_toggle(|st: &mut AppState| st.toggle_date_popup_until_now())
        .build(k)
        .key("date-until-now-checkbox");

    let mut left_col = col()
        .w(256.0)
        .gap(10.0)
        .child(
            text("支持日期与时间")
                .font(t.body_font(11.5))
                .color(k.c.text_faint),
        )
        .child(start_card)
        .child(end_card)
        .child(until_now_cb);

    if let Some(ref err) = s.date_popup.error_msg {
        left_col = left_col.child(
            text(err.as_str())
                .font(t.body_font(11.0))
                .color(k.c.danger.fg)
                .wrap(),
        );
    }

    let action_row = row()
        .w_full()
        .gap(10.0)
        .items_center()
        .child(
            row()
                .key("date-cancel-btn")
                .grow(1.0)
                .h(34.0)
                .center()
                .radius(k.radius.md)
                .cursor(Cursor::Pointer)
                .hover(k.c.hover)
                .on_press(|st: &mut AppState| st.close_date_popup())
                .child(text("取消").font(t.body_font(13.0)).color(k.c.text_base)),
        )
        .child(
            row()
                .key("date-apply-btn")
                .grow(1.0)
                .h(34.0)
                .center()
                .radius(k.radius.md)
                .fill(k.c.bg_accent)
                .hover(k.c.bg_accent.alpha(0.88))
                .cursor(Cursor::Pointer)
                .on_press(|st: &mut AppState| st.apply_custom_date_popup())
                .child(text("确定").font(t.title_font(13.0)).color(accent_fg)),
        );

    left_col = left_col.child(el().grow(1.0)).child(action_row);

    // Right column: Clean calendar card matching cc-switch's range highlight & focused-endpoint UX
    let view_month = s.date_popup.view_month;
    let max_month = CalendarMonth::from_date(today);
    let can_next = view_month < max_month;

    let prev_btn = row()
        .key("cal-prev-month")
        .size(26.0, 26.0)
        .center()
        .radius(k.radius.sm)
        .cursor(Cursor::Pointer)
        .hover(k.c.hover)
        .on_press(|st: &mut AppState| st.step_date_popup_month(-1))
        .child(icon(&glyphs::CHEVRON_LEFT, 14.0).color(k.c.text_muted));

    let mut next_btn = row()
        .key("cal-next-month")
        .size(26.0, 26.0)
        .center()
        .radius(k.radius.sm)
        .child(icon(&glyphs::CHEVRON_RIGHT, 14.0).color(if can_next {
            k.c.text_muted
        } else {
            k.c.text_faint.alpha(0.35)
        }));
    if can_next {
        next_btn = next_btn
            .cursor(Cursor::Pointer)
            .hover(k.c.hover)
            .on_press(|st: &mut AppState| st.step_date_popup_month(1));
    }

    let cal_header = row()
        .w_full()
        .h(26.0)
        .justify_between()
        .items_center()
        .child(prev_btn)
        .child(
            text(format!("{}年{}月", view_month.year, view_month.month))
                .font(t.title_font(13.0))
                .color(k.c.text_strong),
        )
        .child(next_btn);

    let mut weekday_row = row().w_full().gap(2.0).items_center();
    for wd in ["日", "一", "二", "三", "四", "五", "六"] {
        weekday_row = weekday_row.child(
            row()
                .size(32.0, 22.0)
                .center()
                .child(text(wd).font(t.body_font(11.5)).color(k.c.text_faint)),
        );
    }

    let grid = MonthGrid::build(view_month, Weekday::Sunday);
    let sel_start = s.date_popup.start_date.value();
    let sel_end = if until_now {
        Some(today)
    } else {
        s.date_popup.end_date.value()
    };

    let mut weeks_col = col().key("date-range-cal-grid").w_full().gap(3.0);
    for week in grid.weeks {
        let mut week_row = row().w_full().gap(2.0).items_center();
        for cell_opt in week {
            let Some(day) = cell_opt else {
                week_row = week_row.child(el().size(32.0, 30.0));
                continue;
            };
            let d = day.date;
            let is_future = d > today;
            let is_today = d == today;

            let is_active_ep = match active_field {
                DatePopupField::Start => sel_start == Some(d),
                DatePopupField::End => sel_end == Some(d),
            };
            let is_other_ep = match active_field {
                DatePopupField::Start => sel_end == Some(d) && !is_active_ep,
                DatePopupField::End => sel_start == Some(d) && !is_active_ep,
            };
            let is_in_range = match (sel_start, sel_end) {
                (Some(a), Some(b)) if a <= b => d >= a && d <= b,
                _ => false,
            };

            let mut cell = row()
                .key(format!(
                    "cal-day-{:04}-{:02}-{:02}",
                    d.year(),
                    d.month(),
                    d.day()
                ))
                .size(32.0, 30.0)
                .center()
                .radius(6.0);

            let (fg, font) = if is_future {
                (k.c.text_faint.alpha(0.28), t.body_font(12.0))
            } else if is_active_ep {
                cell = cell.fill(k.c.bg_accent);
                (accent_fg, t.title_font(12.0))
            } else if is_other_ep {
                cell = cell
                    .fill(k.c.bg_accent.alpha(if t.dark { 0.24 } else { 0.18 }))
                    .border(1.0, k.c.bg_accent.alpha(0.70));
                (k.c.text_strong, t.title_font(12.0))
            } else if is_in_range {
                cell = cell.fill(k.c.bg_accent.alpha(if t.dark { 0.13 } else { 0.10 }));
                if is_today {
                    cell = cell.border(1.0, k.c.border_strong);
                }
                let text_col = if day.in_month {
                    k.c.text_base
                } else {
                    k.c.text_muted
                };
                (text_col, t.body_font(12.0))
            } else {
                if is_today {
                    cell = cell.border(1.0, k.c.border_strong);
                }
                let text_col = if day.in_month {
                    k.c.text_base
                } else {
                    k.c.text_faint.alpha(0.55)
                };
                (text_col, t.body_font(12.0))
            };

            if !is_future {
                cell = cell
                    .cursor(Cursor::Pointer)
                    .on_press(move |st: &mut AppState| st.pick_date_popup_day(d));
                if !is_active_ep {
                    cell = cell.hover(k.c.hover);
                }
            }

            week_row = week_row.child(cell.child(text(d.day().to_string()).font(font).color(fg)));
        }
        weeks_col = weeks_col.child(week_row);
    }

    let cal_card = col()
        .w(260.0)
        .pt(12.0)
        .pb(12.0)
        .pl(12.0)
        .pr(12.0)
        .gap(8.0)
        .radius(10.0)
        .fill(t.card_bg)
        .border(1.0, k.c.border_muted)
        .child(cal_header)
        .child(weekday_row)
        .child(weeks_col);

    let main_split = row()
        .w_full()
        .gap(14.0)
        .items_stretch()
        .child(left_col)
        .child(cal_card);

    let popup_body = col()
        .w_full()
        .gap(12.0)
        .child(preset_bar)
        .child(el().w_full().h(1.0).fill(k.c.border_muted))
        .child(main_split);

    let trigger_el = Popover::new("date-range-popover")
        .trigger(trigger)
        .label("选择日期和时间范围")
        .open(s.date_popup.open)
        .placement(Placement::BottomStart)
        .gutter(6.0)
        .width(558.0)
        .padding(14.0)
        .on_close(|st: &mut AppState| st.close_date_popup())
        .child(popup_body)
        .build(k, layer);

    if s.date_popup.open
        && let Some(target_field) = s.date_popup.time_picker_for
    {
        let anchor = match target_field {
            DatePopupField::Start => "start-time-clock-btn",
            DatePopupField::End => "end-time-clock-btn",
        };
        let wheel = TimeWheel::new(&s.date_popup.time_wheel)
            .key("date-time-wheel")
            .label("选择时分")
            .hour_label("时")
            .minute_label("分")
            .hour_cycle(HourCycle::H24)
            .minute_step(1)
            .loop_hours(true)
            .loop_minutes(true)
            .show_separator(true)
            .item_height(30.0)
            .visible_count(7)
            .indicator(
                WheelIndicatorStyle::new()
                    .fill(k.c.bg_accent.alpha(if t.dark { 0.22 } else { 0.14 }))
                    .border(k.c.bg_accent.alpha(0.65))
                    .radius(k.radius.sm),
            )
            .on_edit(|st: &mut AppState| &mut st.date_popup.time_wheel)
            .on_change(|st: &mut AppState, tv| st.on_date_popup_time_wheel_change(tv))
            .build(k);

        let wheel_header = row()
            .w_full()
            .items_center()
            .child(
                row()
                    .grow(1.0)
                    .center()
                    .child(text("时").font(t.body_font(11.0)).color(k.c.text_faint)),
            )
            .child(el().w(12.0))
            .child(
                row()
                    .grow(1.0)
                    .center()
                    .child(text("分").font(t.body_font(11.0)).color(k.c.text_faint)),
            );

        let quick_btn = |key_str: &'static str, lbl: &'static str, on_click: fn(&mut AppState)| {
            row()
                .key(key_str)
                .h(22.0)
                .pl(6.0)
                .pr(6.0)
                .center()
                .radius(k.radius.sm)
                .cursor(Cursor::Pointer)
                .hover(k.c.hover)
                .on_press(on_click)
                .child(text(lbl).font(t.mono_font(10.5)).color(k.c.text_muted))
        };

        let quick_bar = row()
            .w_full()
            .justify_between()
            .items_center()
            .pt(4.0)
            .child(quick_btn("time-quick-00", "00:00", |st| {
                st.set_date_popup_wheel_quick_time(TimeValue::MIDNIGHT);
            }))
            .child(quick_btn("time-quick-now", "此刻", |st| {
                st.set_date_popup_wheel_quick_time(now_time_value());
            }))
            .child(quick_btn("time-quick-2359", "23:59", |st| {
                if let Some(t) = TimeValue::hm(23, 59) {
                    st.set_date_popup_wheel_quick_time(t);
                }
            }));

        let wheel_body = col()
            .w_full()
            .gap(6.0)
            .child(wheel_header)
            .child(wheel)
            .child(el().w_full().h(1.0).fill(k.c.border_muted))
            .child(quick_bar);

        Popover::new("date-time-wheel-popover")
            .anchor_key(anchor)
            .label("选择时分")
            .open(true)
            .placement(Placement::BottomStart)
            .gutter(6.0)
            .width(180.0)
            .padding(10.0)
            .on_close(|st: &mut AppState| st.date_popup.time_picker_for = None)
            .child(wheel_body)
            .build_overlay(k, layer);
    }

    trigger_el
}
