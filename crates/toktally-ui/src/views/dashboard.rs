use rune::{Anim, Cursor, Curve, Easing, El, Transition, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, SegmentedControl, glyphs};
use toktally_core::model::SortDir;
use toktally_core::{format_tokens, format_tokens_exact, format_tps, format_ttft_ms, format_usd};

use crate::charts::heatmap::build_heatmap;
use crate::charts::hourly_chart::build_hourly_chart;
use crate::charts::trend_chart::build_trend_chart;
use crate::state::{AppState, ChartMetric, ModelRankSortCol, NavTab, StartupPhase};
use crate::theme::AppTheme;
use crate::views::{agent_icon_tip, panel, sortable_header};

fn format_tokens_compact(n: u64) -> String {
    let f = n as f64;
    let (val, unit) = if n >= 1_000_000_000 {
        (f / 1_000_000_000.0, "B")
    } else if n >= 1_000_000 {
        (f / 1_000_000.0, "M")
    } else if n >= 1_000 {
        (f / 1_000.0, "K")
    } else {
        return n.to_string();
    };
    if val >= 100.0 {
        format!("{val:.0}{unit}")
    } else {
        let s = format!("{val:.1}");
        format!("{}{unit}", s.trim_end_matches('0').trim_end_matches('.'))
    }
}

pub fn build_dashboard(s: &AppState, t: &AppTheme, window_width: f32, layer: &mut Vec<El>) -> El {
    // Keep the root container mounted during the cold-start splash so its 4 content tiers mount
    // freshly and glide up in a staggered wave the instant the splash dissolves.
    if s.startup_phase != StartupPhase::Ready {
        return col().key("dashboard-root").w_full().gap(14.0);
    }

    let k = &t.kit;
    let kpi = &s.snapshot.kpi;

    // 1. Top 4 KPI cards
    let kpi_tokens = kpi_card(
        t,
        "总 Token 消耗",
        &format_tokens(kpi.total_tokens),
        &format!(
            "输入 {} · 缓存 {} · 输出 {}",
            format_tokens_compact(kpi.uncached_input_tokens),
            format_tokens_compact(kpi.cache_read_tokens),
            format_tokens_compact(kpi.output_tokens),
        ),
        Some(format!(
            "精确值 {}\n输入 {} · 缓存读 {} · 输出 {}",
            format_tokens_exact(kpi.total_tokens),
            format_tokens(kpi.uncached_input_tokens),
            format_tokens(kpi.cache_read_tokens),
            format_tokens(kpi.output_tokens),
        )),
        k.c.bg_accent,
    );

    let cost_main = if kpi.requests > 0 && kpi.unpriced_requests == kpi.requests {
        "—".to_owned()
    } else {
        format_usd(kpi.total_cost_usd)
    };
    let mut kpi_cost_col = col()
        .grow(1.0)
        .shrink()
        .pt(14.0)
        .pb(14.0)
        .pl(16.0)
        .pr(16.0)
        .gap(6.0)
        .radius(k.radius.lg)
        .fill(t.card_bg)
        .border(1.0, k.c.border_muted)
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    text("估算总费用")
                        .font(t.body_font(12.0))
                        .color(k.c.text_muted),
                )
                .child(el().size(7.0, 7.0).radius(4.0).fill(t.claude)),
        )
        .child(text(cost_main).font(t.mono_font(22.0)).color(k.c.text_base));
    if kpi.unpriced_requests > 0 {
        kpi_cost_col = kpi_cost_col.child(
            row()
                .gap(6.0)
                .items_center()
                .cursor(Cursor::Pointer)
                .on_press(|st: &mut AppState| st.nav = NavTab::Pricing)
                .child(
                    Badge::new(format!("含 {} 条未定价 · 去补价", kpi.unpriced_requests))
                        .variant(BadgeVariant::Warning)
                        .build(k),
                ),
        );
    } else {
        kpi_cost_col = kpi_cost_col.child(
            text(format!(
                "已计价 {} 次",
                format_tokens_exact(kpi.priced_requests)
            ))
            .font(t.body_font(11.0))
            .color(k.c.text_faint),
        );
    }

    let reqs_sub = if kpi.sessions > 0 {
        format!(
            "{} 个会话 · 均 {:.0} 次/会话",
            format_tokens_exact(kpi.sessions),
            kpi.requests as f64 / kpi.sessions as f64
        )
    } else {
        "0 个会话".to_owned()
    };
    let kpi_reqs = kpi_card(
        t,
        "请求与会话",
        &format!("{} 次", format_tokens_exact(kpi.requests)),
        &reqs_sub,
        None,
        t.codex,
    );

    let hit_pct = kpi.cache_hit_rate * 100.0;
    let kpi_cache = col()
        .grow(1.0)
        .shrink()
        .pt(14.0)
        .pb(14.0)
        .pl(16.0)
        .pr(16.0)
        .gap(6.0)
        .radius(k.radius.lg)
        .fill(t.card_bg)
        .border(1.0, k.c.border_muted)
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    text("缓存命中率")
                        .font(t.body_font(12.0))
                        .color(k.c.text_muted),
                )
                .child(el().size(7.0, 7.0).radius(4.0).fill(t.agy)),
        )
        .child(
            text(format!("{hit_pct:.1}%"))
                .font(t.mono_font(22.0))
                .color(k.c.text_base),
        )
        .child(
            // Thin visual progress bar aligned with sibling cards' subtitle row
            el().w_full().pt(5.0).child(progress_bar(
                hit_pct.clamp(0.0, 100.0) as f32,
                5.0,
                t.agy,
                t.subtle_bg,
            )),
        );

    let kpi_row = row()
        .key("kpi-row")
        .w_full()
        .gap(12.0)
        .child(kpi_tokens)
        .child(kpi_cost_col)
        .child(kpi_reqs)
        .child(kpi_cache);

    // 2. Heatmap + Click Day Drill-Down Card
    let metric_seg = SegmentedControl::new(&ChartMetric::LABELS, Some(s.chart_metric.index()))
        .fit()
        .on_pick(|st: &mut AppState, i, _| {
            st.chart_metric = ChartMetric::from_index(i);
        })
        .build(k);

    let mut heatmap_card = panel(t)
        .key("heatmap-card")
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .child(
                            text("年度用量热力图")
                                .font(t.title_font(14.0))
                                .color(k.c.text_base),
                        )
                        .child(
                            Badge::new("近 365 天")
                                .variant(BadgeVariant::Subtle)
                                .build(k),
                        ),
                )
                .child(metric_seg),
        )
        .child(build_heatmap(s, t, window_width));

    // Selected-day drill-down drawer
    if let (Some(day), Some(day_kpi)) = (&s.snapshot.selected_day, &s.snapshot.selected_day_kpi) {
        let day_cost = if day_kpi.requests > 0 && day_kpi.unpriced_requests == day_kpi.requests {
            "—".to_owned()
        } else {
            format_usd(day_kpi.total_cost_usd)
        };
        let drilldown = col()
            .key("day-drilldown")
            .w_full()
            .pt(12.0)
            .pb(12.0)
            .pl(14.0)
            .pr(14.0)
            .gap(10.0)
            .radius(k.radius.md)
            .fill(t.subtle_bg)
            .border(1.0, k.c.border_muted)
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(
                        row()
                            .gap(10.0)
                            .items_center()
                            .child(
                                text(format!("{day} 当日详情"))
                                    .font(t.title_font(13.0))
                                    .color(k.c.text_base),
                            )
                            .child(mini_stat(t, "Token", &format_tokens(day_kpi.total_tokens)))
                            .child(mini_stat(t, "费用", &day_cost))
                            .child(mini_stat(t, "请求", &format!("{} 次", day_kpi.requests)))
                            .child(mini_stat(
                                t,
                                "缓存命中",
                                &format!("{:.1}%", day_kpi.cache_hit_rate * 100.0),
                            )),
                    )
                    .child(
                        Button::new("收起")
                            .variant(ButtonVariant::GhostMuted)
                            .control_size(ControlSize::Small)
                            .on_press(|st: &mut AppState| st.select_day(None))
                            .build(k),
                    ),
            )
            .child(build_hourly_chart(s, t, layer));

        heatmap_card = heatmap_card.child(drilldown);
    }

    // 3. Two-column balanced analytics row: Stacked Daily Trend (left) + Agent Breakdown (right)
    let trend_card = panel(t)
        .key("trend-card")
        .grow(1.55)
        .shrink()
        .child(
            row().w_full().justify_between().items_center().child(
                text("每日用量趋势")
                    .font(t.title_font(14.0))
                    .color(k.c.text_base),
            ),
        )
        .child(build_trend_chart(s, t, layer));

    let agent_card = build_agent_card(s, t);

    let analytics_row = row()
        .key("analytics-row")
        .w_full()
        .gap(12.0)
        .items_stretch()
        .child(trend_card)
        .child(agent_card);

    // 4. Full-width structured Model Ranking & Performance table card
    let model_ranking_card = build_model_ranking_card(s, t);

    let reveal = |card: El, delay_s: f32| -> El {
        if s.startup_reveal {
            card.transition(Transition::offset(0.0, 10.0).combined(Transition::opacity()))
                .transition_motion(Curve::tween(0.24, Easing::EASE_OUT), Anim::INSTANT)
                .enter_delay(delay_s)
        } else {
            card
        }
    };

    col()
        .key("dashboard-root")
        .w_full()
        .gap(14.0)
        .child(reveal(kpi_row, 0.025))
        .child(reveal(heatmap_card, 0.060))
        .child(reveal(analytics_row, 0.095))
        .child(reveal(model_ranking_card, 0.130))
}

fn kpi_card(
    t: &AppTheme,
    title: &str,
    primary: &str,
    sub: &str,
    extra: Option<String>,
    dot_color: rune::Color,
) -> El {
    let k = &t.kit;
    let mut c = col()
        .grow(1.0)
        .shrink()
        .pt(14.0)
        .pb(14.0)
        .pl(16.0)
        .pr(16.0)
        .gap(6.0)
        .radius(k.radius.lg)
        .fill(t.card_bg)
        .border(1.0, k.c.border_muted)
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(text(title).font(t.body_font(12.0)).color(k.c.text_muted))
                .child(el().size(7.0, 7.0).radius(4.0).fill(dot_color)),
        )
        .child(text(primary).font(t.mono_font(22.0)).color(k.c.text_base))
        .child(
            text(sub)
                .font(t.body_font(11.0))
                .color(k.c.text_faint)
                .truncate(),
        );
    if let Some(ex) = extra {
        c = c.help(ex);
    }
    c
}

fn progress_bar(pct: f32, height: f32, fill: rune::Color, track: rune::Color) -> El {
    let clamped = pct.clamp(0.0, 100.0);
    let rest = (100.0 - clamped).max(0.0);
    let r = height * 0.5;
    let mut bar = row()
        .w_full()
        .h(height)
        .radius(r)
        .fill(track)
        .clip_rounded(r);
    if clamped > 0.0 {
        bar = bar.child(el().grow(clamped).h(height).radius(r).fill(fill));
    }
    if rest > 0.0 {
        bar = bar.child(el().grow(rest).h(height));
    }
    bar
}

fn mini_stat(t: &AppTheme, label: &str, val: &str) -> El {
    let k = &t.kit;
    row()
        .gap(4.0)
        .items_center()
        .pt(2.0)
        .pb(2.0)
        .pl(8.0)
        .pr(8.0)
        .radius(k.radius.sm)
        .fill(t.card_bg)
        .border(1.0, k.c.border_muted)
        .child(text(label).font(t.body_font(10.5)).color(k.c.text_faint))
        .child(text(val).font(t.mono_font(11.5)).color(k.c.text_base))
}

fn build_agent_card(s: &AppState, t: &AppTheme) -> El {
    let k = &t.kit;
    let total_tok = s.snapshot.kpi.total_tokens.max(1) as f64;

    let mut agent_list = col().w_full().gap(14.0);
    if s.snapshot.agents.is_empty() {
        agent_list = agent_list.child(
            el().w_full().h(120.0).center().child(
                text("暂无应用数据")
                    .font(t.body_font(12.0))
                    .color(k.c.text_faint),
            ),
        );
    } else {
        for a in &s.snapshot.agents {
            let pct = (a.total_tokens as f64 / total_tok * 100.0).clamp(0.0, 100.0);
            let cost_str = if a.requests > 0 && a.unpriced_requests == a.requests {
                "—".to_owned()
            } else {
                format_usd(a.total_cost_usd)
            };
            let agent_kind = a.agent;
            let bar_color = t.agent_color(a.agent);
            let active = s.agent_filter == Some(agent_kind);

            agent_list = agent_list.child(
                col()
                    .key(format!("ag-{}", a.agent.as_str()))
                    .w_full()
                    .pt(6.0)
                    .pb(6.0)
                    .pl(8.0)
                    .pr(8.0)
                    .gap(5.0)
                    .radius(k.radius.sm)
                    .fill(if active {
                        k.c.hover
                    } else {
                        rune::Color::TRANSPARENT
                    })
                    .cursor(Cursor::Pointer)
                    .on_press(move |st: &mut AppState| {
                        let next = if st.agent_filter == Some(agent_kind) {
                            None
                        } else {
                            Some(agent_kind)
                        };
                        st.select_agent_filter(next);
                    })
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(
                                row()
                                    .gap(7.0)
                                    .items_center()
                                    .child(agent_icon_tip(a.agent, 17.0, t))
                                    .child(
                                        text(format!("{pct:.1}%"))
                                            .font(t.mono_font(11.5))
                                            .color(k.c.text_muted),
                                    ),
                            )
                            .child(
                                text(format!("{} · {}", format_tokens(a.total_tokens), cost_str))
                                    .font(t.mono_font(11.5))
                                    .color(k.c.text_base),
                            ),
                    )
                    .child(progress_bar(
                        pct.max(1.0) as f32,
                        6.0,
                        bar_color,
                        t.subtle_bg,
                    ))
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(
                                text(format!(
                                    "{} 会话 · {} 次请求",
                                    a.sessions,
                                    format_tokens_exact(a.requests)
                                ))
                                .font(t.mono_font(10.5))
                                .color(k.c.text_faint),
                            )
                            .child(
                                text(format!("缓存命中 {:.1}%", a.cache_hit_rate * 100.0))
                                    .font(t.mono_font(10.5))
                                    .color(k.c.text_faint),
                            ),
                    ),
            );
        }
    }

    panel(t)
        .key("agent-card")
        .grow(1.0)
        .shrink()
        .gap(12.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    text("应用占比")
                        .font(t.title_font(14.0))
                        .color(k.c.text_base),
                )
                .child(
                    text(format!("{} 个活跃应用", s.snapshot.agents.len()))
                        .font(t.body_font(11.0))
                        .color(k.c.text_faint),
                ),
        )
        .child(agent_list)
}

fn build_model_ranking_card(s: &AppState, t: &AppTheme) -> El {
    const TOP_N: usize = 8;
    let k = &t.kit;
    let total_tok = s.snapshot.kpi.total_tokens.max(1) as f64;
    let max_model_tok = s
        .snapshot
        .models
        .iter()
        .map(|m| m.total_tokens)
        .max()
        .unwrap_or(1)
        .max(1) as f64;
    let total_models = s.snapshot.models.len();

    let mut ranked: Vec<&toktally_core::model::ModelBreakdown> = s.snapshot.models.iter().collect();
    let dir = s.model_rank_sort.dir;
    let apply_dir = |ord: std::cmp::Ordering| match dir {
        SortDir::Asc => ord,
        SortDir::Desc => ord.reverse(),
    };
    match s.model_rank_sort.col {
        ModelRankSortCol::Tokens => {
            ranked.sort_by(|a, b| apply_dir(a.total_tokens.cmp(&b.total_tokens)));
        }
        ModelRankSortCol::ReleaseDate => {
            ranked.sort_by(
                |a, b| match (a.release_date.as_deref(), b.release_date.as_deref()) {
                    (Some(da), Some(db)) => {
                        apply_dir(da.cmp(db)).then_with(|| b.total_tokens.cmp(&a.total_tokens))
                    }
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => b.total_tokens.cmp(&a.total_tokens),
                },
            );
        }
        ModelRankSortCol::Cost => {
            ranked.sort_by(|a, b| {
                let ca = (a.requests == 0 || a.unpriced_requests < a.requests)
                    .then_some(a.total_cost_usd);
                let cb = (b.requests == 0 || b.unpriced_requests < b.requests)
                    .then_some(b.total_cost_usd);
                match (ca, cb) {
                    (Some(va), Some(vb)) => apply_dir(va.total_cmp(&vb))
                        .then_with(|| b.total_tokens.cmp(&a.total_tokens)),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => b.total_tokens.cmp(&a.total_tokens),
                }
            });
        }
        ModelRankSortCol::Requests => {
            ranked.sort_by(|a, b| {
                apply_dir(a.requests.cmp(&b.requests))
                    .then_with(|| b.total_tokens.cmp(&a.total_tokens))
            });
        }
        ModelRankSortCol::Speed => {
            ranked.sort_by(|a, b| match (a.median_tps, b.median_tps) {
                (Some(va), Some(vb)) => {
                    apply_dir(va.total_cmp(&vb)).then_with(|| b.total_tokens.cmp(&a.total_tokens))
                }
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => b.total_tokens.cmp(&a.total_tokens),
            });
        }
        ModelRankSortCol::Ttft => {
            ranked.sort_by(|a, b| match (a.median_ttft_ms, b.median_ttft_ms) {
                (Some(va), Some(vb)) => {
                    apply_dir(va.cmp(&vb)).then_with(|| b.total_tokens.cmp(&a.total_tokens))
                }
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => b.total_tokens.cmp(&a.total_tokens),
            });
        }
    }

    let show_count = if s.model_rank_expanded || total_models <= TOP_N {
        total_models
    } else {
        TOP_N
    };

    let hdr = |txt: &str, w: f32| {
        el().w(w)
            .child(text(txt).font(t.body_font(11.0)).color(k.c.text_faint))
    };
    let sort_hdr = |key: &'static str, txt: &str, w: f32, col: ModelRankSortCol| {
        let active = (s.model_rank_sort.col == col).then_some(s.model_rank_sort.dir);
        sortable_header(key, txt, w, active, t, move |st: &mut AppState| {
            st.model_rank_sort.toggle(col);
        })
    };

    let header_row = row()
        .w_full()
        .pt(4.0)
        .pb(6.0)
        .pl(8.0)
        .pr(8.0)
        .gap(10.0)
        .items_center()
        .child(hdr("#", 26.0))
        .child(
            el().grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(text("模型").font(t.body_font(11.0)).color(k.c.text_faint)),
        )
        .child(sort_hdr(
            "mdl-sort-rel",
            "发布时间",
            88.0,
            ModelRankSortCol::ReleaseDate,
        ))
        .child(hdr("占比", 132.0))
        .child(sort_hdr(
            "mdl-sort-tok",
            "总 Token",
            84.0,
            ModelRankSortCol::Tokens,
        ))
        .child(sort_hdr(
            "mdl-sort-cost",
            "估算费用",
            84.0,
            ModelRankSortCol::Cost,
        ))
        .child(sort_hdr(
            "mdl-sort-req",
            "请求数",
            68.0,
            ModelRankSortCol::Requests,
        ))
        .child(sort_hdr(
            "mdl-sort-speed",
            "P50 速度",
            96.0,
            ModelRankSortCol::Speed,
        ))
        .child(sort_hdr(
            "mdl-sort-ttft",
            "P50 首字",
            72.0,
            ModelRankSortCol::Ttft,
        ));

    let mut rows_col = col().w_full().gap(3.0).child(header_row);
    if ranked.is_empty() {
        rows_col = rows_col.child(
            el().w_full().h(88.0).center().child(
                text("当前筛选范围内暂无模型数据")
                    .font(t.body_font(12.0))
                    .color(k.c.text_faint),
            ),
        );
    } else {
        for (idx, m) in ranked.into_iter().take(show_count).enumerate() {
            let pct = (m.total_tokens as f64 / total_tok * 100.0).clamp(0.0, 100.0);
            let bar_pct = (m.total_tokens as f64 / max_model_tok * 100.0).clamp(2.5, 100.0);
            let cost_str = if m.requests > 0 && m.unpriced_requests == m.requests {
                "—".to_owned()
            } else {
                format_usd(m.total_cost_usd)
            };
            let tps_str = m
                .median_tps
                .map(|v| format_tps(v, m.speed_estimated))
                .unwrap_or_else(|| "—".to_owned());
            let ttft_str = m
                .median_ttft_ms
                .map(format_ttft_ms)
                .unwrap_or_else(|| "—".to_owned());
            let m_name = m.model_normalized.clone();
            let active = s.model_filter.as_deref() == Some(m.model_normalized.as_str());
            let dot_color = m
                .agents
                .first()
                .map(|a| t.agent_color(*a))
                .unwrap_or(k.c.bg_accent);

            let row_bg = if active {
                k.c.bg_accent.alpha(if t.dark { 0.16 } else { 0.12 })
            } else if idx % 2 == 0 {
                t.subtle_bg.alpha(0.35)
            } else {
                rune::Color::TRANSPARENT
            };

            let mut model_icons = row().gap(4.0).items_center();
            if m.agents.is_empty() {
                model_icons = model_icons.child(el().size(7.0, 7.0).radius(3.5).fill(dot_color));
            } else {
                for ag in &m.agents {
                    model_icons = model_icons.child(agent_icon_tip(*ag, 15.0, t));
                }
            }

            rows_col = rows_col.child(
                row()
                    .key(format!("mdl-row-{idx}"))
                    .w_full()
                    .pt(7.0)
                    .pb(7.0)
                    .pl(8.0)
                    .pr(8.0)
                    .gap(10.0)
                    .radius(k.radius.sm)
                    .fill(row_bg)
                    .items_center()
                    .cursor(Cursor::Pointer)
                    .on_press(move |st: &mut AppState| {
                        st.model_filter = if st.model_filter.as_deref() == Some(m_name.as_str()) {
                            None
                        } else {
                            Some(m_name.clone())
                        };
                        st.detail_page = 0;
                        st.dispatch_refresh_filter(true);
                    })
                    .child(
                        el().w(26.0).child(
                            text(format!("{}", idx + 1))
                                .font(t.mono_font(11.0))
                                .color(k.c.text_faint),
                        ),
                    )
                    .child(
                        row()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .gap(7.0)
                            .items_center()
                            .child(model_icons)
                            .child(
                                text(m.model_normalized.as_str())
                                    .font(t.mono_font(12.0))
                                    .color(k.c.text_base)
                                    .truncate(),
                            ),
                    )
                    .child(
                        el().w(88.0).child(
                            text(m.release_date.as_deref().unwrap_or("—"))
                                .font(t.mono_font(11.0))
                                .color(if m.release_date.is_some() {
                                    k.c.text_muted
                                } else {
                                    k.c.text_faint
                                }),
                        ),
                    )
                    .child(
                        row()
                            .w(132.0)
                            .gap(8.0)
                            .items_center()
                            .child(el().grow(1.0).child(progress_bar(
                                bar_pct as f32,
                                5.0,
                                dot_color,
                                t.subtle_bg,
                            )))
                            .child(
                                el().w(44.0).child(
                                    text(format!("{pct:.1}%"))
                                        .font(t.mono_font(11.0))
                                        .color(k.c.text_muted),
                                ),
                            ),
                    )
                    .child(
                        el().w(84.0).child(
                            text(format_tokens(m.total_tokens))
                                .font(t.mono_font(11.5))
                                .color(k.c.text_base),
                        ),
                    )
                    .child(
                        el().w(84.0)
                            .child(text(cost_str).font(t.mono_font(11.5)).color(k.c.text_base)),
                    )
                    .child(
                        el().w(68.0).child(
                            text(format_tokens_exact(m.requests))
                                .font(t.mono_font(11.0))
                                .color(k.c.text_muted),
                        ),
                    )
                    .child(
                        el().w(96.0)
                            .child(text(tps_str).font(t.mono_font(11.0)).color(
                                match m.median_tps {
                                    Some(_) if !m.speed_estimated => t.codex,
                                    Some(_) => k.c.text_muted,
                                    None => k.c.text_faint,
                                },
                            )),
                    )
                    .child(
                        el().w(72.0)
                            .child(text(ttft_str).font(t.mono_font(11.0)).color(
                                if m.median_ttft_ms.is_some() {
                                    k.c.text_muted
                                } else {
                                    k.c.text_faint
                                },
                            )),
                    ),
            );
        }
    }

    let mut card = panel(t)
        .key("model-ranking-card")
        .gap(10.0)
        .child(
            row().w_full().justify_between().items_center().child(
                row()
                    .gap(8.0)
                    .items_center()
                    .child(
                        text("模型排行")
                            .font(t.title_font(14.0))
                            .color(k.c.text_base),
                    )
                    .child(
                        Badge::new(format!("{total_models} 个模型"))
                            .variant(BadgeVariant::Subtle)
                            .build(k),
                    ),
            ),
        )
        .child(el().w_full().h(1.0).fill(k.c.border_muted))
        .child(rows_col);

    if total_models > TOP_N {
        let toggle_label = if s.model_rank_expanded {
            format!("收起，仅看 Top {TOP_N}")
        } else {
            format!("展开全部 {total_models} 个模型")
        };
        let toggle_icon = if s.model_rank_expanded {
            &glyphs::CHEVRON_UP
        } else {
            &glyphs::CHEVRON_DOWN
        };
        card = card
            .child(el().w_full().h(1.0).fill(k.c.border_muted))
            .child(
                row().w_full().justify_center().pt(2.0).child(
                    Button::new(toggle_label)
                        .icon(toggle_icon)
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .on_press(|st: &mut AppState| {
                            st.model_rank_expanded = !st.model_rank_expanded;
                        })
                        .build(k)
                        .key("model-rank-expand-btn"),
                ),
            );
    }

    card
}
