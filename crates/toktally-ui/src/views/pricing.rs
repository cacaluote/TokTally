use rune::{El, col, el, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, Dialog, TextInput,
};
use toktally_core::model::PricingStatus;
use toktally_core::{format_tokens, format_tokens_exact, format_usd};

use crate::icons;
use crate::state::{AppState, WorkerCmd};
use crate::theme::AppTheme;
use crate::views::{format_ts_full, panel};

fn fmt_rate(v: Option<f64>) -> String {
    match v {
        Some(x) if x > 0.0 => {
            let s = if x < 0.01 {
                format!("${x:.6}")
            } else {
                format!("${x:.4}")
            };
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        }
        Some(_) => "$0".to_owned(),
        None => "—".to_owned(),
    }
}

pub fn build_pricing(s: &AppState, t: &AppTheme, layer: &mut Vec<El>) -> El {
    let k = &t.kit;
    let unpriced_models = s
        .snapshot
        .observed_pricing
        .iter()
        .filter(|m| m.pricing_status == PricingStatus::Unpriced)
        .count();

    let last_sync_str = match s.snapshot.settings.last_pricing_sync_ms {
        Some(ms) => format_ts_full(ms),
        None => "尚未同步".to_owned(),
    };

    // 1. Header & Global Pricing Controls Card
    let mut header_card = panel(t)
        .key("pricing-header")
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    col()
                        .gap(3.0)
                        .child(
                            row()
                                .gap(8.0)
                                .items_center()
                                .child(
                                    text("模型定价管理")
                                        .font(t.title_font(15.0))
                                        .color(k.c.text_base),
                                )
                                .child(
                                    Badge::new(format!("已缓存 {} 模型", s.snapshot.pricing_cache_count))
                                        .variant(BadgeVariant::Accent)
                                        .build(k),
                                ),
                        )
                        .child(
                            text(format!(
                                "上次同步：{last_sync_str}  ·  已使用 {} 个模型（未定价 {unpriced_models}）",
                                s.snapshot.observed_pricing.len()
                            ))
                            .font(t.body_font(11.5))
                            .color(k.c.text_muted),
                        ),
                )
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .child(
                            Button::new(if s.syncing_pricing {
                                "同步中..."
                            } else {
                                "同步 models.dev"
                            })
                            .icon(&icons::CLOUD_SYNC)
                            .variant(ButtonVariant::Contrast)
                            .control_size(ControlSize::Regular)
                            .disabled(s.syncing_pricing)
                            .on_press(|st: &mut AppState| st.dispatch_sync_pricing(false))
                            .build(k),
                        )
                        .child(
                            Button::new("强制刷新")
                                .icon(&icons::ROTATE_CW)
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Regular)
                                .disabled(s.syncing_pricing)
                                .on_press(|st: &mut AppState| st.dispatch_sync_pricing(true))
                                .build(k),
                        )
                        .child(
                            Button::new("全量重算历史费用")
                                .icon(&icons::CALCULATOR)
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Regular)
                                .on_press(|st: &mut AppState| st.confirm_reprice_all = true)
                                .build(k),
                        ),
                ),
        );

    if let Some(ref err) = s.snapshot.settings.last_pricing_error {
        header_card = header_card.child(
            Callout::warning()
                .title("上次价格同步异常（当前继续使用本地缓存）")
                .description(err.as_str())
                .build(k),
        );
    }

    // 2. Observed Models Table (unpriced pinned at top)
    let hdr = |txt: &str, w: f32| {
        el().w(w)
            .child(text(txt).font(t.body_font(11.0)).color(k.c.text_faint))
    };

    let obs_header = row()
        .w_full()
        .pt(4.0)
        .pb(6.0)
        .pl(8.0)
        .pr(8.0)
        .gap(8.0)
        .items_center()
        .child(
            el().grow(1.0).shrink().min_w(0.0).child(
                text("模型 / 匹配定价")
                    .font(t.body_font(11.0))
                    .color(k.c.text_faint),
            ),
        )
        .child(hdr("来源状态", 84.0))
        .child(hdr("输入/输出 (1M)", 112.0))
        .child(hdr("缓存读/写 (1M)", 112.0))
        .child(hdr("累计 Token / 费用", 118.0))
        .child(hdr("操作", 222.0));

    let mut obs_rows = col().w_full().gap(4.0).child(obs_header);
    if s.snapshot.observed_pricing.is_empty() {
        obs_rows = obs_rows.child(
            el().w_full().h(80.0).center().child(
                text("本地尚未扫描到任何模型使用记录")
                    .font(t.body_font(12.0))
                    .color(k.c.text_faint),
            ),
        );
    } else {
        for (idx, m) in s.snapshot.observed_pricing.iter().enumerate() {
            let is_builtin_zero = m.matched_pricing_key.as_deref()
                == Some(toktally_core::pricing::BUILTIN_ZERO_COST_KEY);
            let status_badge = match m.pricing_status {
                PricingStatus::Unpriced => {
                    Badge::new("未定价").variant(BadgeVariant::Warning).build(k)
                }
                PricingStatus::Custom => {
                    Badge::new("自定义").variant(BadgeVariant::Accent).build(k)
                }
                PricingStatus::ModelsDev if is_builtin_zero => {
                    Badge::new("内置·$0").variant(BadgeVariant::Subtle).build(k)
                }
                PricingStatus::ModelsDev => {
                    Badge::new("目录").variant(BadgeVariant::Subtle).build(k)
                }
            };

            let matched_sub = m
                .alias_to_model_key
                .as_deref()
                .map(|a| format!("别名 → {a}"))
                .or_else(|| {
                    if is_builtin_zero {
                        Some("内置免计费模型".to_owned())
                    } else {
                        m.matched_pricing_key.clone()
                    }
                })
                .unwrap_or_else(|| "未匹配到价格条目".to_owned());

            let cost_str = if m.requests > 0 && m.unpriced_requests == m.requests {
                "—".to_owned()
            } else {
                format_usd(m.total_cost_usd)
            };

            let row_clone = m.clone();
            let model_for_reprice = m.model_normalized.clone();
            let model_for_reset = m.model_normalized.clone();

            let mut actions = row()
                .w(222.0)
                .gap(6.0)
                .items_center()
                .child(
                    Button::new("编辑")
                        .icon(&icons::PENCIL)
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| {
                            st.open_pricing_editor(&row_clone);
                        })
                        .build(k),
                )
                .child(
                    Button::new("重算历史")
                        .icon(&icons::CALCULATOR)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| {
                            if let Some(ref tx) = st.worker_tx {
                                let _ = tx.send(WorkerCmd::RepriceModel {
                                    model_normalized: model_for_reprice.clone(),
                                    query: st.current_query_params(),
                                });
                            }
                        })
                        .build(k),
                );
            if m.has_override {
                actions = actions.child(
                    Button::new("还原")
                        .icon(&icons::UNDO)
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| {
                            if let Some(ref tx) = st.worker_tx {
                                let _ = tx.send(WorkerCmd::DeleteOverride {
                                    model_pattern: model_for_reset.clone(),
                                    query: st.current_query_params(),
                                });
                            }
                        })
                        .build(k),
                );
            }

            let row_bg = if m.pricing_status == PricingStatus::Unpriced {
                k.c.warning.bg.alpha(0.35)
            } else if idx % 2 == 0 {
                t.subtle_bg.alpha(0.35)
            } else {
                rune::Color::TRANSPARENT
            };

            obs_rows = obs_rows.child(
                row()
                    .key(format!("obs-price-{idx}"))
                    .w_full()
                    .pt(7.0)
                    .pb(7.0)
                    .pl(8.0)
                    .pr(8.0)
                    .gap(8.0)
                    .radius(k.radius.sm)
                    .fill(row_bg)
                    .items_center()
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .gap(1.0)
                            .child(
                                text(m.model_normalized.as_str())
                                    .font(t.mono_font(12.0))
                                    .color(k.c.text_base)
                                    .truncate(),
                            )
                            .child(
                                text(matched_sub)
                                    .font(t.mono_font(10.5))
                                    .color(k.c.text_faint)
                                    .truncate(),
                            ),
                    )
                    .child(el().w(84.0).child(status_badge))
                    .child(
                        el().w(112.0).child(
                            text(format!(
                                "{} / {}",
                                fmt_rate(m.effective_input_per_m),
                                fmt_rate(m.effective_output_per_m)
                            ))
                            .font(t.mono_font(11.0))
                            .color(k.c.text_base),
                        ),
                    )
                    .child(
                        el().w(112.0).child(
                            text(format!(
                                "{} / {}",
                                fmt_rate(m.effective_cache_read_per_m),
                                fmt_rate(m.effective_cache_write_5m_per_m)
                            ))
                            .font(t.mono_font(11.0))
                            .color(k.c.text_muted),
                        ),
                    )
                    .child(
                        col()
                            .w(118.0)
                            .gap(1.0)
                            .child(
                                text(format_tokens(m.total_tokens))
                                    .font(t.mono_font(11.5))
                                    .color(k.c.text_base),
                            )
                            .child(text(cost_str).font(t.mono_font(11.0)).color(k.c.text_muted)),
                    )
                    .child(actions),
            );
        }
    }

    let observed_card = panel(t)
        .key("observed-pricing-card")
        .child(
            text("已使用模型定价")
                .font(t.title_font(14.0))
                .color(k.c.text_base),
        )
        .child(obs_rows);

    // 3. Catalog Reference Search Card
    let mut catalog_search_builder = TextInput::new(&s.pricing_catalog_search_edit)
        .label("搜索价格目录")
        .placeholder("搜索价格目录（如 claude / gpt / gemini / minimax）...")
        .width(Some(360.0))
        .on_edit(|st: &mut AppState| &mut st.pricing_catalog_search_edit)
        .on_change(|st: &mut AppState, _| st.dispatch_search_catalog());
    if !s.pricing_catalog_search_edit.text.is_empty() {
        catalog_search_builder = catalog_search_builder
            .clear_button()
            .clear_button_label("清除搜索")
            .on_action(|st: &mut AppState, _| {
                st.pricing_catalog_search_edit = rune::TextEdit::new("");
                st.dispatch_search_catalog();
            });
    }
    let catalog_search = catalog_search_builder.build(k);

    let mut cat_list = col().w_full().gap(3.0).child(
        row()
            .w_full()
            .pt(4.0)
            .pb(6.0)
            .pl(8.0)
            .pr(8.0)
            .gap(8.0)
            .child(
                el().grow(1.0).shrink().min_w(0.0).child(
                    text("目录模型键")
                        .font(t.body_font(11.0))
                        .color(k.c.text_faint),
                ),
            )
            .child(hdr("输入 (1M)", 86.0))
            .child(hdr("输出 (1M)", 86.0))
            .child(hdr("缓存读 (1M)", 86.0))
            .child(hdr("缓存写 (1M)", 86.0)),
    );

    for (idx, c) in s.snapshot.catalog_matches.iter().take(15).enumerate() {
        let row_bg = if idx % 2 == 0 {
            t.subtle_bg.alpha(0.32)
        } else {
            rune::Color::TRANSPARENT
        };
        cat_list = cat_list.child(
            row()
                .key(format!("cat-row-{idx}"))
                .w_full()
                .pt(5.0)
                .pb(5.0)
                .pl(8.0)
                .pr(8.0)
                .gap(8.0)
                .radius(k.radius.sm)
                .fill(row_bg)
                .items_center()
                .child(
                    el().grow(1.0).shrink().min_w(0.0).child(
                        text(c.model_key.as_str())
                            .font(t.mono_font(11.5))
                            .color(k.c.text_base)
                            .truncate(),
                    ),
                )
                .child(
                    el().w(86.0).child(
                        text(fmt_rate(Some(c.input_per_m)))
                            .font(t.mono_font(11.0))
                            .color(k.c.text_base),
                    ),
                )
                .child(
                    el().w(86.0).child(
                        text(fmt_rate(Some(c.output_per_m)))
                            .font(t.mono_font(11.0))
                            .color(k.c.text_base),
                    ),
                )
                .child(
                    el().w(86.0).child(
                        text(fmt_rate(c.cache_read_per_m))
                            .font(t.mono_font(11.0))
                            .color(k.c.text_muted),
                    ),
                )
                .child(
                    el().w(86.0).child(
                        text(fmt_rate(c.cache_write_per_m))
                            .font(t.mono_font(11.0))
                            .color(k.c.text_muted),
                    ),
                ),
        );
    }

    let catalog_card = panel(t)
        .key("catalog-card")
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    text("价格目录速查（USD / 百万 Token）")
                        .font(t.title_font(14.0))
                        .color(k.c.text_base),
                )
                .child(catalog_search),
        )
        .child(cat_list);

    // 4. Mount Edit Pricing Modal Dialog (if open)
    if s.pricing_editor.open {
        let mut form = col()
            .w_full()
            .gap(10.0)
            .child(
                col()
                    .w_full()
                    .gap(4.0)
                    .child(
                        text("复用目录模型价格（可选，如 google/gemini-4-neon）")
                            .font(t.body_font(11.5))
                            .color(k.c.text_muted),
                    )
                    .child(
                        TextInput::new(&s.pricing_editor.alias_edit)
                            .label("目录模型别名")
                            .placeholder("留空则使用下方自定义单价")
                            .width(None)
                            .on_edit(|st: &mut AppState| &mut st.pricing_editor.alias_edit)
                            .build(k),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(10.0)
                    .child(
                        col()
                            .grow(1.0)
                            .gap(4.0)
                            .child(text("输入单价 ($/1M)").font(t.body_font(11.5)).color(k.c.text_muted))
                            .child(
                                TextInput::new(&s.pricing_editor.input_edit)
                                    .label("输入单价")
                                    .placeholder(s.pricing_editor.input_placeholder.as_str())
                                    .width(None)
                                    .on_edit(|st: &mut AppState| &mut st.pricing_editor.input_edit)
                                    .build(k),
                            ),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .gap(4.0)
                            .child(text("输出单价 ($/1M)").font(t.body_font(11.5)).color(k.c.text_muted))
                            .child(
                                TextInput::new(&s.pricing_editor.output_edit)
                                    .label("输出单价")
                                    .placeholder(s.pricing_editor.output_placeholder.as_str())
                                    .width(None)
                                    .on_edit(|st: &mut AppState| &mut st.pricing_editor.output_edit)
                                    .build(k),
                            ),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(10.0)
                    .child(
                        col()
                            .grow(1.0)
                            .gap(4.0)
                            .child(text("缓存读 ($/1M)").font(t.body_font(11.5)).color(k.c.text_muted))
                            .child(
                                TextInput::new(&s.pricing_editor.cache_read_edit)
                                    .label("缓存读取单价")
                                    .placeholder(s.pricing_editor.cache_read_placeholder.as_str())
                                    .width(None)
                                    .on_edit(|st: &mut AppState| &mut st.pricing_editor.cache_read_edit)
                                    .build(k),
                            ),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .gap(4.0)
                            .child(text("缓存写 5m ($/1M)").font(t.body_font(11.5)).color(k.c.text_muted))
                            .child(
                                TextInput::new(&s.pricing_editor.cache_write_5m_edit)
                                    .label("5m 缓存写入单价")
                                    .placeholder(s.pricing_editor.cache_write_5m_placeholder.as_str())
                                    .width(None)
                                    .on_edit(|st: &mut AppState| &mut st.pricing_editor.cache_write_5m_edit)
                                    .build(k),
                            ),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .gap(4.0)
                            .child(text("缓存写 1h ($/1M)").font(t.body_font(11.5)).color(k.c.text_muted))
                            .child(
                                TextInput::new(&s.pricing_editor.cache_write_1h_edit)
                                    .label("1h 缓存写入单价")
                                    .placeholder(s.pricing_editor.cache_write_1h_placeholder.as_str())
                                    .width(None)
                                    .on_edit(|st: &mut AppState| &mut st.pricing_editor.cache_write_1h_edit)
                                    .build(k),
                            ),
                    ),
            )
            .child(
                text("留空的单价字段将沿用目录别名或默认目录价；自定义定价持久生效，不会被自动价格同步覆盖。")
                    .font(t.body_font(11.0))
                    .color(k.c.text_faint)
                    .wrap()
                    .w_full(),
            );

        if let Some(ref err) = s.pricing_editor.error_msg {
            form = form.child(
                text(err.as_str())
                    .font(t.body_font(11.5))
                    .color(k.c.danger.fg),
            );
        }

        let footer = row()
            .w_full()
            .justify_between()
            .items_center()
            .child(
                text("保存后自动回填未定价历史；已有历史需点击「重算历史」")
                    .font(t.body_font(11.0))
                    .color(k.c.text_faint),
            )
            .child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("取消")
                            .variant(ButtonVariant::Neutral)
                            .on_press(|st: &mut AppState| st.pricing_editor.open = false)
                            .build(k),
                    )
                    .child(
                        Button::new("保存定价")
                            .variant(ButtonVariant::Contrast)
                            .on_press(|st: &mut AppState| st.submit_pricing_editor())
                            .build(k),
                    ),
            );

        Dialog::new(
            "pricing-edit-dialog",
            format!("编辑模型定价 · {}", s.pricing_editor.model_pattern),
        )
        .open(true)
        .width(560.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.pricing_editor.open = false)
        .child(form)
        .footer(footer)
        .build(k, layer);
    }

    // 5. Mount Confirm Reprice-All Modal Dialog (if open)
    if s.confirm_reprice_all {
        let footer = row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                Button::new("取消")
                    .variant(ButtonVariant::Neutral)
                    .on_press(|st: &mut AppState| st.confirm_reprice_all = false)
                    .build(k),
            )
            .child(
                Button::new("确认全量重算")
                    .variant(ButtonVariant::Danger)
                    .on_press(|st: &mut AppState| {
                        if let Some(ref tx) = st.worker_tx {
                            let _ = tx.send(WorkerCmd::RepriceAll {
                                query: st.current_query_params(),
                            });
                        }
                    })
                    .build(k),
            );

        Dialog::new("confirm-reprice-all", "确认全量重算历史费用？")
            .open(true)
            .width(460.0)
            .fit()
            .body_padded(true)
            .on_close(|st: &mut AppState| st.confirm_reprice_all = false)
            .child(
                text(format!(
                    "此操作将忽略当前筛选条件，按最新价格重新计算本地数据库中全部 {} 条历史记录的费用（覆盖已有历史费用，不可撤销），确定继续吗？",
                    format_tokens_exact(s.snapshot.total_db_requests)
                ))
                .font(t.body_font(12.5))
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
            )
            .footer(footer)
            .build(k, layer);
    }

    col()
        .key("pricing-root")
        .w_full()
        .gap(14.0)
        .child(header_card)
        .child(observed_card)
        .child(catalog_card)
}
