use rune::{
    Anim, Cursor, El, GrowthSpec, ScrollSpec, Spring, TextEdit, Transition, Tx, col, el, row, text,
};
use rune_kit::{
    Badge, BadgeVariant, ControlSize, IconButton, IconButtonVariant, Placement, ScrollBar,
    SegmentedControl, Select, SelectAppearance, SelectOption, TextInput, glyphs,
};
use toktally_core::model::{PricingStatus, ProjectSortCol, RequestSortCol, SessionSortCol};
use toktally_core::{
    format_duration_ms, format_tokens, format_tokens_exact, format_tps, format_ttft_ms, format_usd,
};

use crate::state::{AppState, DETAIL_PAGE_SIZE_OPTIONS, DetailMode};
use crate::theme::AppTheme;
use crate::views::{agent_icon_tip, format_ts_short, panel, sortable_header, sortable_header_flex};

pub fn build_details(s: &AppState, t: &AppTheme, layer: &mut Vec<El>) -> El {
    let k = &t.kit;

    let mode_idx = match s.detail_mode {
        DetailMode::Requests => 0,
        DetailMode::Sessions => 1,
        DetailMode::Projects => 2,
    };
    let mode_seg = SegmentedControl::new(&["请求", "会话", "项目"], Some(mode_idx))
        .fit()
        .on_pick(|st: &mut AppState, i, _| {
            st.detail_mode = match i {
                1 => DetailMode::Sessions,
                2 => DetailMode::Projects,
                _ => DetailMode::Requests,
            };
            st.detail_page = 0;
            st.page_size_select_open = false;
            st.dispatch_refresh_details();
        })
        .build(k);

    let mut search_builder = TextInput::new(&s.detail_search_edit)
        .label("搜索请求、会话或模型")
        .placeholder("搜索模型 / 项目名 / 会话标题 / ID...")
        .width(Some(270.0))
        .on_edit(|st: &mut AppState| &mut st.detail_search_edit)
        .on_change(|st: &mut AppState, _| {
            st.detail_page = 0;
            st.dispatch_refresh_details();
        });
    if !s.detail_search_edit.text.is_empty() {
        search_builder = search_builder
            .clear_button()
            .clear_button_label("清除搜索")
            .on_action(|st: &mut AppState, _| {
                st.detail_search_edit = TextEdit::new("");
                st.detail_page = 0;
                st.dispatch_refresh_details();
            });
    }
    let search_input = search_builder.build(k).key("detail-search-input");

    let toolbar = row()
        .key("details-toolbar")
        .w_full()
        .pb(10.0)
        .justify_between()
        .items_center()
        .gap(10.0)
        .child(mode_seg)
        .child(search_input);

    let (table_header, table_body, total_items) = match s.detail_mode {
        DetailMode::Sessions => {
            let (hdr, body) = build_sessions_table_parts(s, t);
            (hdr, body, s.snapshot.sessions_total)
        }
        DetailMode::Projects => {
            let (hdr, body) = build_projects_table_parts(s, t);
            (hdr, body, s.snapshot.projects_total)
        }
        DetailMode::Requests => {
            let (hdr, body) = build_requests_table_parts(s, t);
            (hdr, body, s.snapshot.requests_total)
        }
    };

    let page_size = s.detail_page_size.max(1);
    let total_pages = total_items.div_ceil(page_size).max(1);
    let cur_page = s.detail_page.min(total_pages.saturating_sub(1));
    let last_page = total_pages.saturating_sub(1);

    // Scrollable table body only; keying by (mode, page, page_size, sort) resets scroll to top cleanly.
    let scroll_key = format!(
        "details-table-scroll-{:?}-{}-{}-{:?}-{:?}-{:?}",
        s.detail_mode, cur_page, page_size, s.request_sort, s.session_sort, s.project_sort
    );
    let table_scroll = col()
        .key(scroll_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .pt(4.0)
        .pb(4.0)
        .pr(10.0)
        .child(table_body)
        .scroll_bar(k);

    // Modern pinned paginator: left count | right [每页 Select] [第 X / Y 页] [« < > »]
    let ps_opts: Vec<SelectOption> = DETAIL_PAGE_SIZE_OPTIONS
        .iter()
        .map(|&n| {
            let label = n.to_string();
            SelectOption::new(label.clone(), label)
        })
        .collect();
    let cur_ps_str = page_size.to_string();
    let page_size_select = Select::options("detail-page-size", ps_opts)
        .label("每页条数")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .placement(Placement::TopStart)
        .width(68.0)
        .current(Some(cur_ps_str.as_str()))
        .open(s.page_size_select_open)
        .on_toggle_tx(|st: &mut AppState, tx: &mut Tx| {
            st.page_size_select_open = !st.page_size_select_open;
            if st.page_size_select_open {
                st.date_popup.open = false;
                st.model_select_open = false;
            } else if !tx.focus_visible() {
                tx.blur();
            }
        })
        .on_close_tx(|st: &mut AppState, tx: &mut Tx| {
            st.page_size_select_open = false;
            if !tx.focus_visible() {
                tx.blur();
            }
        })
        .on_choose(|st: &mut AppState, id: &str, tx: &mut Tx| {
            if let Ok(n) = id.parse::<usize>() {
                st.detail_page_size_manual = true;
                if st.detail_page_size != n {
                    st.detail_page_size = n;
                    st.detail_page = 0;
                    st.dispatch_refresh_details();
                }
            }
            st.page_size_select_open = false;
            if !tx.focus_visible() {
                tx.blur();
            }
        })
        .build(k, layer)
        .keyboard_focus_only();

    let nav_buttons = row()
        .gap(5.0)
        .items_center()
        .child(
            IconButton::new(&glyphs::CHEVRONS_LEFT)
                .variant(IconButtonVariant::Outline)
                .side(28.0)
                .label("首页")
                .disabled(cur_page == 0)
                .on_press(|st: &mut AppState| {
                    if st.detail_page != 0 {
                        st.detail_page = 0;
                        st.dispatch_refresh_details();
                    }
                })
                .build(k)
                .key("pager-first"),
        )
        .child(
            IconButton::new(&glyphs::CHEVRON_LEFT)
                .variant(IconButtonVariant::Outline)
                .side(28.0)
                .label("上一页")
                .disabled(cur_page == 0)
                .on_press(|st: &mut AppState| {
                    if st.detail_page > 0 {
                        st.detail_page -= 1;
                        st.dispatch_refresh_details();
                    }
                })
                .build(k)
                .key("pager-prev"),
        )
        .child(
            IconButton::new(&glyphs::CHEVRON_RIGHT)
                .variant(IconButtonVariant::Outline)
                .side(28.0)
                .label("下一页")
                .disabled(cur_page >= last_page)
                .on_press(move |st: &mut AppState| {
                    if st.detail_page < last_page {
                        st.detail_page += 1;
                        st.dispatch_refresh_details();
                    }
                })
                .build(k)
                .key("pager-next"),
        )
        .child(
            IconButton::new(&glyphs::CHEVRONS_RIGHT)
                .variant(IconButtonVariant::Outline)
                .side(28.0)
                .label("末页")
                .disabled(cur_page >= last_page)
                .on_press(move |st: &mut AppState| {
                    if st.detail_page != last_page {
                        st.detail_page = last_page;
                        st.dispatch_refresh_details();
                    }
                })
                .build(k)
                .key("pager-last"),
        );

    let pager = row()
        .key("details-pager")
        .w_full()
        .pt(10.0)
        .justify_between()
        .items_center()
        .instant_changes()
        .child(
            text(format!("共 {} 条", format_tokens_exact(total_items as u64)))
                .font(t.mono_font(11.5))
                .color(k.c.text_muted),
        )
        .child(
            row()
                .gap(14.0)
                .items_center()
                .child(
                    row()
                        .gap(6.0)
                        .items_center()
                        .child(text("每页").font(t.body_font(12.0)).color(k.c.text_muted))
                        .child(page_size_select),
                )
                .child(
                    text(format!("第 {} / {} 页", cur_page + 1, total_pages))
                        .font(t.mono_font(12.0))
                        .color(k.c.text_base),
                )
                .child(nav_buttons),
        );

    panel(t)
        .key("details-panel")
        .grow(1.0)
        .min_h(0.0)
        .gap(0.0)
        .child(toolbar)
        .child(el().w_full().h(1.0).fill(k.c.border_muted))
        .child(table_header)
        .child(el().w_full().h(1.0).fill(k.c.border_muted))
        .child(table_scroll)
        .child(el().w_full().h(1.0).fill(k.c.border_muted))
        .child(pager)
}

fn build_sessions_table_parts(s: &AppState, t: &AppTheme) -> (El, El) {
    let k = &t.kit;
    let hdr = |txt: &str, w: f32| {
        el().w(w)
            .child(text(txt).font(t.body_font(11.0)).color(k.c.text_faint))
    };
    let hdr_grow = |txt: &str| {
        el().grow(1.0)
            .shrink()
            .min_w(0.0)
            .child(text(txt).font(t.body_font(11.0)).color(k.c.text_faint))
    };

    let sort_hdr = |key: &'static str, txt: &str, w: f32, col: SessionSortCol| {
        let active = (s.session_sort.col == col).then_some(s.session_sort.dir);
        sortable_header(key, txt, w, active, t, move |st: &mut AppState| {
            st.session_sort.toggle(col);
            st.detail_page = 0;
            st.dispatch_refresh_details();
        })
    };

    // `pr(18.0)` = 8px row right padding + 10px scrollbar gutter so columns align pixel-for-pixel.
    let header_row = row()
        .key("details-table-header")
        .w_full()
        .pt(8.0)
        .pb(8.0)
        .pl(8.0)
        .pr(18.0)
        .gap(8.0)
        .items_center()
        .child(hdr("应用", 44.0))
        .child(hdr("项目", 116.0))
        .child(hdr_grow("会话"))
        .child(hdr("主模型", 154.0))
        .child(sort_hdr(
            "sess-sort-req",
            "请求",
            58.0,
            SessionSortCol::Requests,
        ))
        .child(sort_hdr(
            "sess-sort-tok",
            "总 Token",
            88.0,
            SessionSortCol::TotalTokens,
        ))
        .child(sort_hdr(
            "sess-sort-cache",
            "缓存命中",
            74.0,
            SessionSortCol::CacheHitRate,
        ))
        .child(sort_hdr(
            "sess-sort-cost",
            "估算费用",
            86.0,
            SessionSortCol::Cost,
        ))
        .child(sort_hdr(
            "sess-sort-last",
            "最后活跃",
            88.0,
            SessionSortCol::LastActive,
        ));

    let mut list = col().w_full().gap(4.0);

    if s.snapshot.sessions.is_empty() {
        return (
            header_row,
            list.child(
                el().w_full().h(140.0).center().child(
                    text("没有匹配的会话记录")
                        .font(t.body_font(12.5))
                        .color(k.c.text_faint),
                ),
            ),
        );
    }

    for (idx, sess) in s.snapshot.sessions.iter().enumerate() {
        let session_title_opt = sess
            .session_title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty());
        let title_display = session_title_opt.unwrap_or("—").to_owned();
        let has_title = session_title_opt.is_some();
        let session_tip = if has_title {
            format!("{title_display}\nID: {}", sess.session_id)
        } else {
            format!("ID: {}", sess.session_id)
        };

        let project_cell = match sess
            .project_name
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            Some(proj) => {
                let p_click = proj.to_owned();
                let is_searching_proj = s.detail_search_edit.text.trim().eq_ignore_ascii_case(proj);
                el().w(116.0).child(
                    row()
                        .max_w(116.0)
                        .pt(2.0)
                        .pb(2.0)
                        .pl(7.0)
                        .pr(7.0)
                        .radius(k.radius.sm)
                        .fill(if is_searching_proj {
                            k.c.bg_accent.alpha(if t.dark { 0.22 } else { 0.14 })
                        } else {
                            t.subtle_bg.alpha(0.85)
                        })
                        .border(
                            1.0,
                            if is_searching_proj {
                                k.c.bg_accent.alpha(0.55)
                            } else {
                                k.c.border_muted
                            },
                        )
                        .cursor(Cursor::Pointer)
                        .help(format!("项目：{proj}（点击筛选）"))
                        .on_press(move |st: &mut AppState| {
                            if st
                                .detail_search_edit
                                .text
                                .trim()
                                .eq_ignore_ascii_case(&p_click)
                            {
                                st.detail_search_edit = TextEdit::new("");
                            } else {
                                st.detail_search_edit = TextEdit::new(&p_click);
                            }
                            st.detail_page = 0;
                            st.dispatch_refresh_details();
                        })
                        .child(
                            text(proj)
                                .font(t.mono_font(11.0))
                                .color(if is_searching_proj {
                                    k.c.text_accent
                                } else {
                                    k.c.text_base
                                })
                                .truncate(),
                        ),
                )
            }
            None => el()
                .w(116.0)
                .child(text("—").font(t.mono_font(11.0)).color(k.c.text_faint)),
        };

        let session_cell = el().grow(1.0).shrink().min_w(0.0).help(session_tip).child(
            text(title_display)
                .font(t.body_font(12.0))
                .color(if has_title {
                    k.c.text_base
                } else {
                    k.c.text_faint
                })
                .truncate(),
        );

        let cost_str = if sess.requests > 0 && sess.unpriced_requests == sess.requests {
            "—".to_owned()
        } else {
            format_usd(sess.total_cost_usd)
        };
        let m_click = sess.primary_model.clone();

        let row_bg = if idx % 2 == 0 {
            t.subtle_bg.alpha(0.35)
        } else {
            rune::Color::TRANSPARENT
        };

        list = list.child(
            row()
                .key(format!("sess-row-{idx}"))
                .w_full()
                .pt(7.0)
                .pb(7.0)
                .pl(8.0)
                .pr(8.0)
                .gap(8.0)
                .radius(k.radius.sm)
                .fill(row_bg)
                .items_center()
                .child(el().w(44.0).child(agent_icon_tip(sess.agent, 16.0, t)))
                .child(project_cell)
                .child(session_cell)
                .child(
                    el().w(154.0)
                        .cursor(Cursor::Pointer)
                        .help(sess.primary_model.as_str())
                        .on_press(move |st: &mut AppState| {
                            st.model_filter = Some(m_click.clone());
                            st.detail_page = 0;
                            st.dispatch_refresh_filter(true);
                        })
                        .child(
                            text(sess.primary_model.as_str())
                                .font(t.mono_font(11.5))
                                .color(k.c.text_muted)
                                .truncate(),
                        ),
                )
                .child(
                    el().w(58.0).child(
                        text(format!("{}", sess.requests))
                            .font(t.mono_font(11.5))
                            .color(k.c.text_base),
                    ),
                )
                .child(
                    el().w(88.0).child(
                        text(format_tokens(sess.total_tokens))
                            .font(t.mono_font(11.5))
                            .color(k.c.text_base),
                    ),
                )
                .child(
                    el().w(74.0).child(
                        text(format!("{:.1}%", sess.cache_hit_rate * 100.0))
                            .font(t.mono_font(11.5))
                            .color(t.agy),
                    ),
                )
                .child(
                    el().w(86.0)
                        .child(text(cost_str).font(t.mono_font(11.5)).color(k.c.text_base)),
                )
                .child(
                    el().w(88.0).child(
                        text(format_ts_short(sess.last_ts_ms))
                            .font(t.mono_font(11.0))
                            .color(k.c.text_faint),
                    ),
                ),
        );
    }

    (header_row, list)
}

fn build_requests_table_parts(s: &AppState, t: &AppTheme) -> (El, El) {
    let k = &t.kit;
    let hdr = |txt: &str, w: f32| {
        el().w(w)
            .child(text(txt).font(t.body_font(11.0)).color(k.c.text_faint))
    };

    let sort_hdr_fixed = |key: &'static str, txt: &str, w: f32, col: RequestSortCol| {
        let active = (s.request_sort.col == col).then_some(s.request_sort.dir);
        sortable_header(key, txt, w, active, t, move |st: &mut AppState| {
            st.request_sort.toggle(col);
            st.detail_page = 0;
            st.dispatch_refresh_details();
        })
    };

    let sort_hdr_flex =
        |key: &'static str, txt: &str, weight: f32, min_w: f32, col: RequestSortCol| {
            let active = (s.request_sort.col == col).then_some(s.request_sort.dir);
            sortable_header_flex(
                key,
                txt,
                weight,
                min_w,
                active,
                t,
                move |st: &mut AppState| {
                    st.request_sort.toggle(col);
                    st.detail_page = 0;
                    st.dispatch_refresh_details();
                },
            )
        };

    // Proportional column weights prevent wide screens from creating an empty gap between Model and Input.
    const W_MODEL: (f32, f32) = (2.6, 160.0);
    const W_IN: (f32, f32) = (0.95, 54.0);
    const W_CR: (f32, f32) = (1.0, 62.0);
    const W_CW: (f32, f32) = (0.95, 60.0);
    const W_OUT: (f32, f32) = (0.9, 54.0);
    const W_TTFT: (f32, f32) = (0.9, 54.0);
    const W_DUR: (f32, f32) = (0.95, 58.0);
    const W_SPEED: (f32, f32) = (1.25, 84.0);
    const W_COST: (f32, f32) = (1.05, 68.0);

    // `pr(18.0)` = 8px row right padding + 10px scrollbar gutter so columns align pixel-for-pixel.
    let header_row = row()
        .key("details-table-header")
        .w_full()
        .pt(8.0)
        .pb(8.0)
        .pl(8.0)
        .pr(18.0)
        .gap(8.0)
        .items_center()
        .child(sort_hdr_fixed(
            "req-sort-time",
            "时间",
            88.0,
            RequestSortCol::Timestamp,
        ))
        .child(hdr("应用", 44.0))
        .child(
            el().grow(W_MODEL.0)
                .shrink()
                .min_w(W_MODEL.1)
                .child(text("模型").font(t.body_font(11.0)).color(k.c.text_faint)),
        )
        .child(sort_hdr_flex(
            "req-sort-in",
            "输入",
            W_IN.0,
            W_IN.1,
            RequestSortCol::UncachedInput,
        ))
        .child(sort_hdr_flex(
            "req-sort-cr",
            "缓存读",
            W_CR.0,
            W_CR.1,
            RequestSortCol::CacheRead,
        ))
        .child(sort_hdr_flex(
            "req-sort-cw",
            "缓存写",
            W_CW.0,
            W_CW.1,
            RequestSortCol::CacheWrite,
        ))
        .child(sort_hdr_flex(
            "req-sort-out",
            "输出",
            W_OUT.0,
            W_OUT.1,
            RequestSortCol::Output,
        ))
        .child(sort_hdr_flex(
            "req-sort-ttft",
            "首字",
            W_TTFT.0,
            W_TTFT.1,
            RequestSortCol::Ttft,
        ))
        .child(sort_hdr_flex(
            "req-sort-dur",
            "总耗时",
            W_DUR.0,
            W_DUR.1,
            RequestSortCol::TotalDuration,
        ))
        .child(sort_hdr_flex(
            "req-sort-speed",
            "速度",
            W_SPEED.0,
            W_SPEED.1,
            RequestSortCol::Speed,
        ))
        .child(sort_hdr_flex(
            "req-sort-cost",
            "费用",
            W_COST.0,
            W_COST.1,
            RequestSortCol::Cost,
        ));

    if s.snapshot.requests.is_empty() {
        return (
            header_row,
            col().w_full().gap(3.0).child(
                el().w_full().h(140.0).center().child(
                    text("没有匹配的请求记录")
                        .font(t.body_font(12.5))
                        .color(k.c.text_faint),
                ),
            ),
        );
    }

    let mut list = col().key("req-list").w_full().gap(3.0).growth(GrowthSpec {
        spring: Spring::new(0.28, 0.0),
        ..GrowthSpec::default()
    });

    for (idx, r) in s.snapshot.requests.iter().enumerate() {
        let is_new = s.highlighted_request_ids.contains(&r.id);
        let row_bg = if is_new {
            k.c.bg_accent.alpha(if t.dark { 0.18 } else { 0.13 })
        } else if idx % 2 == 0 {
            t.subtle_bg.alpha(0.35)
        } else {
            rune::Color::TRANSPARENT
        };
        let row_border = if is_new {
            k.c.bg_accent.alpha(if t.dark { 0.48 } else { 0.38 })
        } else {
            rune::Color::TRANSPARENT
        };
        let cost_cell = match (r.pricing_status, r.total_cost_usd) {
            (PricingStatus::Unpriced, _) | (_, None) => {
                Badge::new("未定价").variant(BadgeVariant::Warning).build(k)
            }
            (_, Some(v)) => text(format_usd(v))
                .font(t.mono_font(11.5))
                .color(k.c.text_base),
        };

        let ttft_str = r
            .ttft_ms
            .map(format_ttft_ms)
            .unwrap_or_else(|| "—".to_owned());
        let dur_str = r
            .total_duration_ms
            .map(format_duration_ms)
            .unwrap_or_else(|| "—".to_owned());
        let speed_str = r
            .output_tps
            .map(|v| format_tps(v, r.speed_estimated))
            .unwrap_or_else(|| "—".to_owned());

        let mut row_el = row()
            .key(format!("req-row-{}", r.id))
            .w_full()
            .pt(7.0)
            .pb(7.0)
            .pl(8.0)
            .pr(8.0)
            .gap(8.0)
            .radius(k.radius.sm)
            .fill(row_bg)
            .border(1.0, row_border)
            .arrives_whole()
            .token_motion(k.motion.control)
            .items_center();
        row_el = if is_new {
            row_el
                .transition(Transition::offset(0.0, -6.0).combined(Transition::opacity()))
                .transition_motion(Spring::new(0.28, 0.0), Anim::INSTANT)
        } else {
            row_el.transition(Transition::none())
        };
        list =
            list.child(
                row_el
                    .child(
                        el().w(88.0).child(
                            text(format_ts_short(r.timestamp_ms))
                                .font(t.mono_font(11.0))
                                .color(k.c.text_faint),
                        ),
                    )
                    .child(el().w(44.0).child(agent_icon_tip(r.agent, 16.0, t)))
                    .child(
                        el().grow(W_MODEL.0).shrink().min_w(W_MODEL.1).child(
                            text(r.model_normalized.as_str())
                                .font(t.mono_font(11.5))
                                .color(k.c.text_base)
                                .truncate(),
                        ),
                    )
                    .child(
                        el().grow(W_IN.0).shrink().min_w(W_IN.1).child(
                            text(format_tokens(r.uncached_input_tokens))
                                .font(t.mono_font(11.0))
                                .color(k.c.text_muted),
                        ),
                    )
                    .child(
                        el().grow(W_CR.0).shrink().min_w(W_CR.1).child(
                            text(format_tokens(r.cache_read_tokens))
                                .font(t.mono_font(11.0))
                                .color(t.agy),
                        ),
                    )
                    .child(
                        el().grow(W_CW.0).shrink().min_w(W_CW.1).child(
                            text(format_tokens(r.cache_write_tokens))
                                .font(t.mono_font(11.0))
                                .color(k.c.text_muted),
                        ),
                    )
                    .child(
                        el().grow(W_OUT.0).shrink().min_w(W_OUT.1).child(
                            text(format_tokens(r.output_tokens))
                                .font(t.mono_font(11.0))
                                .color(k.c.text_base),
                        ),
                    )
                    .child(
                        el().grow(W_TTFT.0).shrink().min_w(W_TTFT.1).child(
                            text(ttft_str)
                                .font(t.mono_font(11.0))
                                .color(if r.ttft_ms.is_some() {
                                    k.c.text_muted
                                } else {
                                    k.c.text_faint
                                }),
                        ),
                    )
                    .child(el().grow(W_DUR.0).shrink().min_w(W_DUR.1).child(
                        text(dur_str).font(t.mono_font(11.0)).color(
                            if r.total_duration_ms.is_some() {
                                k.c.text_muted
                            } else {
                                k.c.text_faint
                            },
                        ),
                    ))
                    .child(
                        el().grow(W_SPEED.0).shrink().min_w(W_SPEED.1).child(
                            text(speed_str)
                                .font(t.mono_font(11.0))
                                .color(match r.output_tps {
                                    Some(_) if !r.speed_estimated => t.codex,
                                    Some(_) => k.c.text_muted,
                                    None => k.c.text_faint,
                                }),
                        ),
                    )
                    .child(
                        el().grow(W_COST.0)
                            .shrink()
                            .min_w(W_COST.1)
                            .child(cost_cell),
                    ),
            );
    }

    (header_row, list)
}

fn build_projects_table_parts(s: &AppState, t: &AppTheme) -> (El, El) {
    let k = &t.kit;

    let hdr = |txt: &str, w: f32| {
        el().w(w)
            .child(text(txt).font(t.body_font(11.0)).color(k.c.text_faint))
    };

    let sort_hdr_fixed = |key: &'static str, txt: &str, w: f32, col: ProjectSortCol| {
        let active = (s.project_sort.col == col).then_some(s.project_sort.dir);
        sortable_header(key, txt, w, active, t, move |st: &mut AppState| {
            st.project_sort.toggle(col);
            st.detail_page = 0;
            st.dispatch_refresh_details();
        })
    };

    let sort_hdr_flex =
        |key: &'static str, txt: &str, weight: f32, min_w: f32, col: ProjectSortCol| {
            let active = (s.project_sort.col == col).then_some(s.project_sort.dir);
            sortable_header_flex(
                key,
                txt,
                weight,
                min_w,
                active,
                t,
                move |st: &mut AppState| {
                    st.project_sort.toggle(col);
                    st.detail_page = 0;
                    st.dispatch_refresh_details();
                },
            )
        };

    const W_PROJ: (f32, f32) = (2.6, 160.0);
    const W_SESS: (f32, f32) = (0.85, 58.0);
    const W_REQ: (f32, f32) = (0.9, 62.0);
    const W_TOK: (f32, f32) = (1.1, 78.0);
    const W_CACHE: (f32, f32) = (0.9, 64.0);
    const W_COST: (f32, f32) = (1.15, 86.0);

    let header_row = row()
        .key("details-table-header")
        .w_full()
        .pt(8.0)
        .pb(8.0)
        .pl(8.0)
        .pr(18.0)
        .gap(10.0)
        .items_center()
        .child(hdr("应用", 68.0))
        .child(
            el().grow(W_PROJ.0)
                .shrink()
                .min_w(W_PROJ.1)
                .child(text("项目").font(t.body_font(11.0)).color(k.c.text_faint)),
        )
        .child(sort_hdr_flex(
            "proj-sort-sessions",
            "会话",
            W_SESS.0,
            W_SESS.1,
            ProjectSortCol::Sessions,
        ))
        .child(sort_hdr_flex(
            "proj-sort-reqs",
            "请求",
            W_REQ.0,
            W_REQ.1,
            ProjectSortCol::Requests,
        ))
        .child(sort_hdr_flex(
            "proj-sort-tok",
            "Token",
            W_TOK.0,
            W_TOK.1,
            ProjectSortCol::TotalTokens,
        ))
        .child(sort_hdr_flex(
            "proj-sort-cache",
            "缓存",
            W_CACHE.0,
            W_CACHE.1,
            ProjectSortCol::CacheHitRate,
        ))
        .child(sort_hdr_flex(
            "proj-sort-cost",
            "费用",
            W_COST.0,
            W_COST.1,
            ProjectSortCol::Cost,
        ))
        .child(sort_hdr_fixed(
            "proj-sort-last",
            "最后活跃",
            88.0,
            ProjectSortCol::LastActive,
        ));

    let mut list = col().w_full().gap(4.0);

    if s.snapshot.projects.is_empty() {
        return (
            header_row,
            list.child(
                el().w_full().h(140.0).center().child(
                    text("没有匹配的项目记录")
                        .font(t.body_font(12.5))
                        .color(k.c.text_faint),
                ),
            ),
        );
    }

    for (idx, p) in s.snapshot.projects.iter().enumerate() {
        let row_bg = if idx % 2 == 0 {
            t.subtle_bg.alpha(0.35)
        } else {
            rune::Color::TRANSPARENT
        };

        let mut app_icons = row().w(68.0).gap(5.0).items_center();
        for ag in &p.agents {
            app_icons = app_icons.child(agent_icon_tip(*ag, 16.0, t));
        }

        let proj_cell = if let Some(ref name) = p.project_name {
            let name_click = name.clone();
            row()
                .grow(W_PROJ.0)
                .shrink()
                .min_w(W_PROJ.1)
                .items_center()
                .child(
                    el().key(format!("proj-drill-{idx}"))
                        .pt(2.0)
                        .pb(2.0)
                        .pl(7.0)
                        .pr(7.0)
                        .min_w(0.0)
                        .shrink()
                        .radius(k.radius.sm)
                        .fill(t.subtle_bg)
                        .hover(k.c.hover)
                        .cursor(Cursor::Pointer)
                        .help("点击跳转到「会话」并筛选该项目")
                        .on_press(move |st: &mut AppState| {
                            st.drill_into_project_sessions(&name_click);
                        })
                        .child(
                            text(name.as_str())
                                .font(t.title_font(12.0))
                                .color(k.c.text_base)
                                .truncate(),
                        ),
                )
        } else {
            row()
                .grow(W_PROJ.0)
                .shrink()
                .min_w(W_PROJ.1)
                .items_center()
                .child(
                    el().pl(7.0).min_w(0.0).shrink().child(
                        text("未识别项目")
                            .font(t.body_font(12.0))
                            .color(k.c.text_faint)
                            .truncate(),
                    ),
                )
        };

        let cost_cell = if p.unpriced_requests == p.requests {
            Badge::new("未定价").variant(BadgeVariant::Warning).build(k)
        } else if p.unpriced_requests > 0 {
            row()
                .gap(4.0)
                .items_center()
                .child(
                    text(format_usd(p.total_cost_usd))
                        .font(t.mono_font(11.5))
                        .color(k.c.text_base),
                )
                .child(
                    text("*")
                        .font(t.mono_font(11.0))
                        .color(k.c.warning.fg)
                        .help(format!("含 {} 条未定价请求", p.unpriced_requests)),
                )
        } else {
            text(format_usd(p.total_cost_usd))
                .font(t.mono_font(11.5))
                .color(k.c.text_base)
        };

        list = list.child(
            row()
                .key(format!("proj-row-{idx}"))
                .w_full()
                .pt(7.0)
                .pb(7.0)
                .pl(8.0)
                .pr(8.0)
                .gap(10.0)
                .radius(k.radius.sm)
                .fill(row_bg)
                .items_center()
                .child(app_icons)
                .child(proj_cell)
                .child(
                    el().grow(W_SESS.0).shrink().min_w(W_SESS.1).child(
                        text(format_tokens_exact(p.sessions))
                            .font(t.mono_font(11.5))
                            .color(k.c.text_base),
                    ),
                )
                .child(
                    el().grow(W_REQ.0).shrink().min_w(W_REQ.1).child(
                        text(format_tokens_exact(p.requests))
                            .font(t.mono_font(11.5))
                            .color(k.c.text_muted),
                    ),
                )
                .child(
                    el().grow(W_TOK.0).shrink().min_w(W_TOK.1).child(
                        text(format_tokens(p.total_tokens))
                            .font(t.mono_font(11.5))
                            .color(k.c.text_base),
                    ),
                )
                .child(
                    el().grow(W_CACHE.0).shrink().min_w(W_CACHE.1).child(
                        text(format!("{:.1}%", p.cache_hit_rate * 100.0))
                            .font(t.mono_font(11.5))
                            .color(t.agy),
                    ),
                )
                .child(
                    el().grow(W_COST.0)
                        .shrink()
                        .min_w(W_COST.1)
                        .child(cost_cell),
                )
                .child(
                    el().w(88.0).child(
                        text(format_ts_short(p.last_ts_ms))
                            .font(t.mono_font(11.0))
                            .color(k.c.text_faint),
                    ),
                ),
        );
    }

    (header_row, list)
}
