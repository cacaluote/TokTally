#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod charts;
mod desktop;
mod icons;
mod state;
mod theme;
mod views;
mod watcher;
mod worker;

use rune::{
    App, AppSpec, CloseResponse, Cursor, Cx, El, FontSmoothing, Icon, ScrollSpec, Titlebar, Tx,
    col, el, icon, row, text,
};
use rune_kit::{
    Badge, BadgeVariant, ControlSize, ScrollBar, SegmentedControl, Select, SelectAppearance,
    SelectOption,
};
use toktally_core::format_tokens;
use toktally_core::model::{AgentKind, ModelFilterEntry, PricingStatus, ThemePreference};

use crate::state::{AppState, DatePreset, DetailMode, NavTab, StartupPhase, build_snapshot};
use crate::theme::AppTheme;

const TITLEBAR_HEIGHT: f32 = 44.0;

fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    cx.no_focus_rescue();
    let t = AppTheme::resolve(s.effective_theme_pref(), cx.system_dark());
    let k = &t.kit;
    cx.caption_color(k.c.text_base);
    let trailing_inset = cx.chrome_insets().trailing;
    let mut layer: Vec<El> = Vec::new();

    let unpriced_models = s
        .snapshot
        .observed_pricing
        .iter()
        .filter(|m| m.pricing_status == PricingStatus::Unpriced)
        .count();

    // Left Navigation Sidebar
    let sidebar = build_sidebar(s, t, unpriced_models);

    // Unified 44px top header band: filter controls + sync on data tabs, seamless drag strip on Pricing/Settings.
    let show_filter_bar = matches!(s.nav, NavTab::Dashboard | NavTab::Details);
    let header_bar = if show_filter_bar {
        build_topbar(s, t, trailing_inset, &mut layer)
    } else {
        row()
            .key("page-titlebar")
            .w_full()
            .h(TITLEBAR_HEIGHT)
            .pl(20.0)
            .pr(16.0 + trailing_inset)
            .items_center()
            .fill(k.c.bg_base)
            .window_drag()
    };

    // Active Page Content (Details uses a viewport-locked layout so its table header & paginator stay pinned)
    let page_body = match s.nav {
        NavTab::Dashboard => views::dashboard::build_dashboard(s, t, cx.window_width(), &mut layer),
        NavTab::Details => views::details::build_details(s, t, &mut layer),
        NavTab::Pricing => views::pricing::build_pricing(s, t, &mut layer),
        NavTab::Settings => views::settings::build_settings(s, t),
    };

    let main_area = if s.nav == NavTab::Details {
        col()
            .key("main-fixed")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .pt(14.0)
            .pb(16.0)
            .pl(20.0)
            .pr(20.0)
            .child(page_body)
    } else {
        col()
            .key("main-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .pt(if show_filter_bar { 14.0 } else { 2.0 })
            .pb(24.0)
            .pl(20.0)
            .pr(20.0)
            .child(page_body)
            .scroll_bar(k)
    };

    // Lightweight floating toast shown only during active sync/actions (never occupies a permanent status bar).
    if s.startup_phase == StartupPhase::Ready
        && let Some(ref banner) = s.status_banner
    {
        let is_busy = s.syncing_logs || s.syncing_pricing;
        let toast_pill = row()
            .key("status-toast")
            .gap(8.0)
            .items_center()
            .pt(7.0)
            .pb(7.0)
            .pl(12.0)
            .pr(12.0)
            .radius(k.radius.md)
            .fill(t.card_bg)
            .border(1.0, k.c.border_base)
            .cursor(Cursor::Pointer)
            .help("点击关闭提示")
            .on_press(|st: &mut AppState| {
                st.status_banner = None;
            })
            .child(el().size(6.0, 6.0).radius(3.0).fill(if is_busy {
                k.c.warning.fg
            } else {
                k.c.bg_accent
            }))
            .child(
                text(banner.as_str())
                    .font(t.body_font(11.5))
                    .color(k.c.text_base),
            );
        layer.push(k.elevate(toast_pill, &k.elevation.floating).pin(
            None,
            None,
            Some(18.0),
            Some(14.0),
        ));
    }

    let mut right_col = col()
        .key("right-pane")
        .grow(1.0)
        .shrink()
        .h_full()
        .min_h(0.0)
        .fill(k.c.bg_base)
        .child(header_bar);
    if show_filter_bar {
        right_col = right_col.child(el().w_full().h(1.0).fill(k.c.border_muted));
    }
    right_col = right_col.child(main_area);

    let body = row()
        .key("app-shell")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(k.c.bg_base)
        .child(sidebar)
        .child(el().w(1.0).h_full().fill(k.c.border_muted))
        .child(right_col);

    // One-time cold-start brand splash overlay (renders above all shell chrome and toasts).
    views::splash::build_splash(s, t, &mut layer);

    rune_kit::root(body, layer)
}

fn build_sidebar(s: &AppState, t: &AppTheme, unpriced_models: usize) -> El {
    let k = &t.kit;

    let brand = row()
        .key("sidebar-brand")
        .w_full()
        .h(TITLEBAR_HEIGHT)
        .pl(16.0)
        .pr(14.0)
        .gap(8.0)
        .items_center()
        .window_drag()
        .child(
            el().key("sidebar-brand-icon")
                .size(24.0, 24.0)
                .pixels(desktop::brand_icon_pixels()),
        )
        .child(
            text("TokTally")
                .font(t.title_font(15.5))
                .color(k.c.text_base),
        );

    let nav_item =
        |tab: NavTab, nav_icon: &'static Icon, label: &'static str, badge: Option<El>| {
            let active = s.nav == tab;
            let fg = if active {
                k.c.text_accent
            } else {
                k.c.text_muted
            };
            let mut r = row()
                .key(format!("nav-{tab:?}"))
                .w_full()
                .h(34.0)
                .pl(11.0)
                .pr(10.0)
                .radius(k.radius.md)
                .justify_between()
                .items_center()
                .cursor(Cursor::Pointer)
                .fill(if active {
                    k.c.bg_accent.alpha(if t.dark { 0.18 } else { 0.14 })
                } else {
                    rune::Color::TRANSPARENT
                })
                .on_press(move |st: &mut AppState| {
                    st.nav = tab;
                    st.startup_reveal = false;
                    st.date_popup.open = false;
                    st.model_select_open = false;
                    st.page_size_select_open = false;
                    if tab == NavTab::Details {
                        st.dispatch_refresh_details();
                    }
                })
                .child(
                    row()
                        .gap(9.0)
                        .items_center()
                        .child(icon(nav_icon, 14.5).color(fg))
                        .child(
                            text(label)
                                .font(if active {
                                    t.title_font(13.0)
                                } else {
                                    t.body_font(13.0)
                                })
                                .color(fg),
                        ),
                );
            if let Some(b) = badge {
                r = r.child(b);
            }
            r
        };

    let unpriced_badge = if unpriced_models > 0 {
        Some(
            Badge::new(format!("{unpriced_models}"))
                .variant(BadgeVariant::Warning)
                .build(k),
        )
    } else {
        None
    };

    let nav_group = col()
        .w_full()
        .pl(10.0)
        .pr(10.0)
        .gap(4.0)
        .child(nav_item(
            NavTab::Dashboard,
            &icons::NAV_DASHBOARD,
            "概览看板",
            None,
        ))
        .child(nav_item(
            NavTab::Details,
            &icons::NAV_DETAILS,
            "用量明细",
            None,
        ))
        .child(nav_item(
            NavTab::Pricing,
            &icons::NAV_PRICING,
            "模型定价",
            unpriced_badge,
        ))
        .child(nav_item(
            NavTab::Settings,
            &icons::NAV_SETTINGS,
            "设置与诊断",
            None,
        ));

    // Bottom compact agent health cards
    let mut sources_header = row()
        .w_full()
        .justify_between()
        .items_center()
        .child(text("数据源").font(t.body_font(10.5)).color(k.c.text_faint));
    if s.snapshot.settings.live_watch_enabled {
        let dot_color = if s.live_watch_active {
            k.c.bg_accent
        } else {
            k.c.text_faint
        };
        sources_header = sources_header.child(
            row()
                .gap(4.0)
                .items_center()
                .help(if s.live_watch_active {
                    "已开启本地日志实时监听"
                } else {
                    "实时监听已启用，等待日志目录初始化"
                })
                .child(el().size(5.5, 5.5).radius(3.0).fill(dot_color))
                .child(
                    text("实时")
                        .font(t.body_font(10.0))
                        .color(if s.live_watch_active {
                            k.c.text_accent
                        } else {
                            k.c.text_faint
                        }),
                ),
        );
    }

    let mut agents_footer = col()
        .w_full()
        .pl(12.0)
        .pr(12.0)
        .pb(14.0)
        .gap(6.0)
        .child(sources_header);

    for diag in &s.snapshot.diagnostics {
        agents_footer = agents_footer.child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .pt(5.0)
                .pb(5.0)
                .pl(8.0)
                .pr(8.0)
                .radius(k.radius.sm)
                .fill(t.subtle_bg.alpha(0.65))
                .help(diag.agent.display_name())
                .child(icon(icons::agent_icon(diag.agent), 15.0).color(k.c.text_base))
                .child(
                    text(format!("{} 条", format_tokens(diag.total_events)))
                        .font(t.mono_font(10.5))
                        .color(k.c.text_muted),
                ),
        );
    }

    col()
        .key("sidebar")
        .w(204.0)
        .h_full()
        .justify_between()
        .fill(t.sidebar_bg)
        .instant_changes()
        .child(col().w_full().gap(6.0).child(brand).child(nav_group))
        .child(agents_footer)
}

fn build_model_filter_options(
    all_models: &[ModelFilterEntry],
    agent_filter: Option<AgentKind>,
) -> Vec<SelectOption> {
    let mut by_vendor: std::collections::HashMap<&str, Vec<(&ModelFilterEntry, u64)>> =
        std::collections::HashMap::new();
    for m in all_models {
        if !m.matches_agent(agent_filter) {
            continue;
        }
        let toks = m.tokens_for_agent(agent_filter);
        by_vendor
            .entry(m.vendor.as_str())
            .or_default()
            .push((m, toks));
    }

    let mut groups: Vec<(&str, Vec<(&ModelFilterEntry, u64)>)> = by_vendor
        .into_iter()
        .map(|(vendor, mut items)| {
            // Within each vendor group: release_date descending (newest first, undated last),
            // breaking same-day ties by usage descending then model name ascending.
            items.sort_by(|a, b| {
                let a_rd = a.0.release_date.as_deref();
                let b_rd = b.0.release_date.as_deref();
                b_rd.is_some()
                    .cmp(&a_rd.is_some())
                    .then_with(|| b_rd.cmp(&a_rd))
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.0.model_normalized.cmp(&b.0.model_normalized))
            });
            (vendor, items)
        })
        .collect();

    // Across vendor groups: alphabetical A-Z with "其他" always last.
    groups.sort_by(|a, b| {
        let a_other = a.0 == "其他";
        let b_other = b.0 == "其他";
        a_other
            .cmp(&b_other)
            .then_with(|| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()))
            .then_with(|| a.0.cmp(b.0))
    });

    let mut opts = Vec::with_capacity(all_models.len() + 1);
    opts.push(SelectOption::new("__all__", "全部模型"));
    for (vendor, items) in groups {
        for (m, _) in items {
            opts.push(
                SelectOption::new(m.model_normalized.clone(), m.model_normalized.clone())
                    .group(vendor),
            );
        }
    }
    opts
}

fn build_topbar(s: &AppState, t: &AppTheme, trailing_inset: f32, layer: &mut Vec<El>) -> El {
    let k = &t.kit;

    let date_filter = views::date_filter::build_date_filter(s, t, layer);

    let agent_idx = match s.agent_filter {
        None => 0,
        Some(AgentKind::Claude) => 1,
        Some(AgentKind::Codex) => 2,
        Some(AgentKind::Agy) => 3,
    };
    let agent_seg = SegmentedControl::new(
        &["全部", "Claude Code", "Codex", "Antigravity"],
        Some(agent_idx),
    )
    .icons(&[
        None,
        Some(&icons::AGENT_CLAUDE),
        Some(&icons::AGENT_CODEX),
        Some(&icons::AGENT_AGY),
    ])
    .icon_only(true)
    .icon_size(15.0)
    .fit()
    .on_pick(|st: &mut AppState, i, _| {
        let next = match i {
            1 => Some(AgentKind::Claude),
            2 => Some(AgentKind::Codex),
            3 => Some(AgentKind::Agy),
            _ => None,
        };
        st.select_agent_filter(next);
    })
    .build(k);

    let model_opts = build_model_filter_options(&s.snapshot.all_models, s.agent_filter);
    let current_model = s.model_filter.as_deref().unwrap_or("__all__");
    let model_active = s.model_filter.is_some() || s.model_select_open;
    let model_select = Select::options("model-filter", model_opts)
        .label("筛选模型")
        .leading(icon(&icons::LIST_FILTER_PLUS, 14.0).color(if model_active {
            k.c.bg_accent
        } else {
            k.c.icon_muted
        }))
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Large)
        .width(204.0)
        .menu_min_width(268.0)
        .max_height(320.0)
        .current(Some(current_model))
        .open(s.model_select_open)
        .on_toggle_tx(|st: &mut AppState, tx: &mut Tx| {
            st.model_select_open = !st.model_select_open;
            if st.model_select_open {
                st.close_date_popup();
                st.page_size_select_open = false;
            } else if !tx.focus_visible() {
                tx.blur();
            }
        })
        .on_close_tx(|st: &mut AppState, tx: &mut Tx| {
            st.model_select_open = false;
            if !tx.focus_visible() {
                tx.blur();
            }
        })
        .on_choose(|st: &mut AppState, id: &str, tx: &mut Tx| {
            st.model_filter = if id == "__all__" {
                None
            } else {
                Some(id.to_owned())
            };
            st.model_select_open = false;
            st.detail_page = 0;
            st.dispatch_refresh_filter(true);
            if !tx.focus_visible() {
                tx.blur();
            }
        })
        .build(k, layer)
        .keyboard_focus_only();

    let sync_btn_base = el()
        .key("sync-logs-btn")
        .size(28.0, 28.0)
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .center()
        .cursor(if s.syncing_logs {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .help(if s.syncing_logs {
            "正在同步本地日志..."
        } else {
            "立即同步日志"
        })
        .on_press(|st: &mut AppState| {
            if !st.syncing_logs {
                st.dispatch_sync_logs();
            }
        })
        .child(icon(&icons::REFRESH, 14.0).color(if s.syncing_logs {
            k.c.text_accent
        } else {
            k.c.icon_muted
        }));

    let sync_btn = if s.syncing_logs {
        sync_btn_base
            .border(1.0, k.c.bg_accent.alpha(0.55))
            .token_motion(k.motion.control)
    } else {
        k.elevate(sync_btn_base, k.elevation.input())
            .hover(k.c.hover)
            .token_motion(k.motion.control)
    };

    row()
        .key("topbar")
        .w_full()
        .h(TITLEBAR_HEIGHT)
        .pl(20.0)
        .pr(16.0 + trailing_inset)
        .gap(10.0)
        .items_center()
        .fill(t.card_bg)
        .window_drag()
        .child(
            row()
                .gap(10.0)
                .items_center()
                .child(date_filter)
                .child(agent_seg)
                .child(model_select)
                .child(sync_btn),
        )
        .child(el().grow(1.0).h_full())
}

use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

static SHUTDOWN_WORKER_TX: OnceLock<Mutex<Option<Sender<state::WorkerCmd>>>> = OnceLock::new();

/// Invoked by Rune's `fast_exit` hook (and as a fallback if `App::run` returns) after windows hide,
/// tray icons are removed, and the single-instance lock is released. Signals the background worker
/// to finish any in-flight write, drop the filesystem watcher, and checkpoint SQLite WAL with a
/// bounded timeout so exit is both clean and deadlock-proof.
fn flush_worker_on_exit() {
    let tx = SHUTDOWN_WORKER_TX
        .get()
        .and_then(|m| m.lock().ok())
        .and_then(|mut guard| guard.take());
    let Some(tx) = tx else {
        return;
    };
    let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel::<()>(1);
    if tx.send(state::WorkerCmd::Shutdown(Some(ack_tx))).is_ok() {
        match ack_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(()) => toktally_core::logging::info("TokTally exited cleanly"),
            Err(_) => {
                toktally_core::logging::warn("TokTally worker shutdown timed out after 2s; exiting")
            }
        }
    }
}

fn main() {
    let spec = AppSpec::<AppState> {
        scenes: &[
            ("splash-dark", |s| {
                s.nav = NavTab::Dashboard;
                s.startup_phase = StartupPhase::SplashHold;
                s.force_theme = Some(ThemePreference::Dark);
            }),
            ("splash-light", |s| {
                s.nav = NavTab::Dashboard;
                s.startup_phase = StartupPhase::SplashHold;
                s.force_theme = Some(ThemePreference::Light);
            }),
            ("dashboard-dark", |s| {
                s.nav = NavTab::Dashboard;
                s.force_theme = Some(ThemePreference::Dark);
            }),
            ("dashboard-light", |s| {
                s.nav = NavTab::Dashboard;
                s.force_theme = Some(ThemePreference::Light);
            }),
            ("dashboard-hover", |s| {
                s.nav = NavTab::Dashboard;
                s.force_theme = Some(ThemePreference::Dark);
                if let Some((idx, _)) = s
                    .snapshot
                    .selected_day_hourly
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, h)| h.total_tokens)
                {
                    s.hovered_hour_idx = Some(idx);
                }
                let trend_len = s.snapshot.daily_trend.len().min(31);
                if trend_len > 0 {
                    s.hovered_trend_idx = Some(trend_len - 1);
                }
            }),
            ("date-popover", |s| {
                s.nav = NavTab::Dashboard;
                s.force_theme = Some(ThemePreference::Dark);
                s.date_preset = DatePreset::All;
                s.open_date_popup();
            }),
            ("date-popover-light", |s| {
                s.nav = NavTab::Dashboard;
                s.force_theme = Some(ThemePreference::Light);
                s.date_preset = DatePreset::Last7Days;
                s.open_date_popup();
            }),
            ("date-popover-until-now", |s| {
                s.nav = NavTab::Dashboard;
                s.force_theme = Some(ThemePreference::Dark);
                s.date_preset = DatePreset::Last7Days;
                s.open_date_popup();
                s.toggle_date_popup_until_now();
            }),
            ("date-popover-time-wheel", |s| {
                s.nav = NavTab::Dashboard;
                s.force_theme = Some(ThemePreference::Dark);
                s.date_preset = DatePreset::Last7Days;
                s.open_date_popup();
                s.date_popup
                    .start_time
                    .set_value(rune_kit::TimeValue::hm(19, 46));
                s.toggle_date_popup_time_picker(crate::state::DatePopupField::Start);
            }),
            ("model-select-open", |s| {
                s.nav = NavTab::Dashboard;
                s.force_theme = Some(ThemePreference::Dark);
                s.model_select_open = true;
            }),
            ("details-dark", |s| {
                s.nav = NavTab::Details;
                s.force_theme = Some(ThemePreference::Dark);
            }),
            ("details-sessions-dark", |s| {
                s.nav = NavTab::Details;
                s.detail_mode = DetailMode::Sessions;
                s.force_theme = Some(ThemePreference::Dark);
                if let Ok(storage) = toktally_core::storage::Storage::open_default() {
                    let qp = s.current_query_params();
                    if let Ok(snap) = build_snapshot(&storage, &qp) {
                        s.snapshot = snap;
                    }
                }
            }),
            ("details-requests-dark", |s| {
                s.nav = NavTab::Details;
                s.detail_mode = DetailMode::Requests;
                s.force_theme = Some(ThemePreference::Dark);
                if let Ok(storage) = toktally_core::storage::Storage::open_default() {
                    let qp = s.current_query_params();
                    if let Ok(snap) = build_snapshot(&storage, &qp) {
                        s.snapshot = snap;
                    }
                }
            }),
            ("details-projects-dark", |s| {
                s.nav = NavTab::Details;
                s.detail_mode = DetailMode::Projects;
                s.force_theme = Some(ThemePreference::Dark);
                if let Ok(storage) = toktally_core::storage::Storage::open_default() {
                    let qp = s.current_query_params();
                    if let Ok(snap) = build_snapshot(&storage, &qp) {
                        s.snapshot = snap;
                    }
                }
            }),
            ("details-search-clear-dark", |s| {
                s.nav = NavTab::Details;
                s.detail_mode = DetailMode::Sessions;
                s.detail_search_edit = rune::TextEdit::new("TokTally");
                s.force_theme = Some(ThemePreference::Dark);
                if let Ok(storage) = toktally_core::storage::Storage::open_default() {
                    let qp = s.current_query_params();
                    if let Ok(snap) = build_snapshot(&storage, &qp) {
                        s.snapshot = snap;
                    }
                }
            }),
            ("details-live-highlight", |s| {
                s.nav = NavTab::Details;
                s.detail_mode = DetailMode::Requests;
                s.live_watch_active = true;
                s.force_theme = Some(ThemePreference::Dark);
                s.status_banner = Some("实时同步：新增 2 条请求".to_owned());
                for r in s.snapshot.requests.iter().take(2) {
                    s.highlighted_request_ids.insert(r.id);
                }
            }),
            ("pricing-dark", |s| {
                s.nav = NavTab::Pricing;
                s.force_theme = Some(ThemePreference::Dark);
            }),
            ("pricing-light", |s| {
                s.nav = NavTab::Pricing;
                s.force_theme = Some(ThemePreference::Light);
            }),
            ("pricing-modal", |s| {
                s.nav = NavTab::Pricing;
                s.force_theme = Some(ThemePreference::Dark);
                if let Some(first) = s.snapshot.observed_pricing.first().cloned() {
                    s.open_pricing_editor(&first);
                }
            }),
            ("settings-dark", |s| {
                s.nav = NavTab::Settings;
                s.force_theme = Some(ThemePreference::Dark);
            }),
            ("settings-light", |s| {
                s.nav = NavTab::Settings;
                s.force_theme = Some(ThemePreference::Light);
            }),
        ],
        families: (
            "Inter, 'Noto Sans SC', 'HarmonyOS Sans SC', 'PingFang SC', 'Microsoft YaHei UI', 'Microsoft YaHei', sans-serif",
            "ui-monospace, 'Cascadia Mono', 'Consolas', 'Noto Sans SC', 'Microsoft YaHei UI', 'Microsoft YaHei'",
        ),
        min_size: Some(desktop::MIN_WINDOW_SIZE),
        ..AppSpec::new(
            "TokTally · 本地编程应用用量统计",
            (1260.0, 820.0),
            || AppState::init(None),
            view,
        )
    };

    toktally_core::logging::install_panic_hook();
    let headless = desktop::is_headless_cli_run();
    if headless {
        App::new(spec)
            .titlebar(Titlebar::new(TITLEBAR_HEIGHT))
            .font_smoothing(FontSmoothing::Off)
            .run();
        return;
    }

    if !rune::single_instance(desktop::APP_INSTANCE_ID) {
        toktally_core::logging::info("Secondary launch forwarded to existing TokTally instance");
        return;
    }

    #[cfg(target_os = "windows")]
    rune::set_app_icon_resource(1);

    toktally_core::logging::info("TokTally starting");

    // Load persisted settings early to configure initial window theme and `--minimized` behavior.
    let initial_settings = toktally_core::storage::Storage::open_default()
        .ok()
        .and_then(|s| s.load_settings().ok())
        .unwrap_or_default();
    desktop::sync_launch_at_login_path_if_enabled(initial_settings.launch_at_login);

    let saved_placement = desktop::load_window_placement();
    let initial_logical_h = saved_placement
        .map(|p| {
            let scale = if p.scale.is_finite() && p.scale > 0.0 {
                p.scale
            } else {
                1.0
            };
            p.content_size.1 as f32 / scale as f32
        })
        .unwrap_or(820.0);
    let initial_page_size = state::recommended_detail_page_size(initial_logical_h);

    let app = App::new(spec);
    let handle = app.handle();
    let tray = desktop::spawn_tray(handle.clone());
    let tray_available = tray.is_some();
    let (worker_tx, _worker_join) =
        worker::spawn_worker(handle.clone(), tray.clone(), initial_page_size);
    let _ = SHUTDOWN_WORKER_TX.set(Mutex::new(Some(worker_tx.clone())));
    rune::fast_exit(flush_worker_on_exit);
    let init_tx = worker_tx.clone();
    let start_minimized =
        desktop::launched_minimized() && tray_available && initial_settings.close_to_tray;
    let show_startup_anim = !start_minimized;

    let mut app = app
        .init(move || {
            let mut st = AppState::init(Some(init_tx));
            st.tray_available = tray_available;
            if show_startup_anim {
                st.startup_phase = StartupPhase::SplashIntro;
            }
            if st.detail_page_size != initial_page_size {
                st.detail_page_size = initial_page_size;
                if let Ok(storage) = toktally_core::storage::Storage::open_default() {
                    let qp = st.current_query_params();
                    if let Ok(snap) = build_snapshot(&storage, &qp) {
                        st.snapshot = snap;
                    }
                }
            }
            st
        })
        .titlebar(Titlebar::new(TITLEBAR_HEIGHT))
        .font_smoothing(FontSmoothing::Off)
        .color_scheme(desktop::theme_to_color_scheme(initial_settings.theme))
        .keep_running()
        .on_placement(|s, placement, _| {
            if !placement.minimized {
                s.last_window_placement = Some(placement);
                let scale = if placement.scale.is_finite() && placement.scale > 0.0 {
                    placement.scale
                } else {
                    1.0
                };
                let logical_h = placement.content_size.1 as f32 / scale as f32;
                return s.sync_auto_page_size(logical_h);
            }
            false
        })
        .on_close(|s, _| {
            if let Some(p) = s.last_window_placement {
                desktop::save_window_placement(&p);
            }
        })
        .on_close_request(|s, tx| {
            if let Some(p) = s.last_window_placement {
                desktop::save_window_placement(&p);
            }
            if s.tray_available && s.snapshot.settings.close_to_tray {
                CloseResponse::Close
            } else {
                tx.quit();
                CloseResponse::Close
            }
        })
        .on_quit(|s, _| {
            if let Some(p) = s.last_window_placement {
                desktop::save_window_placement(&p);
            }
            toktally_core::logging::info("TokTally shutting down");
        });

    if let Some(saved) = saved_placement {
        app = app.window_placement(saved);
    } else {
        app = app.centered();
    }

    if start_minimized {
        toktally_core::logging::info("Starting minimized in system tray");
        app = app.windowless();
    } else if show_startup_anim {
        let anim_handle = handle.clone();
        let mut anim_started = false;
        app = app.on_frame_drawn(move |_| {
            if anim_started {
                return;
            }
            anim_started = true;
            let h = anim_handle.clone();
            let _ = std::thread::Builder::new()
                .name("toktally-startup-anim".into())
                .spawn(move || {
                    // Wait one beat after Frame 0 draws so the emblem springs in smoothly.
                    std::thread::sleep(Duration::from_millis(10));
                    h.update(|s, tx| {
                        if s.startup_phase == StartupPhase::SplashIntro {
                            tx.animated();
                            s.startup_phase = StartupPhase::SplashHold;
                        }
                    });
                    std::thread::sleep(Duration::from_millis(750));
                    h.update(|s, tx| {
                        if s.startup_phase != StartupPhase::Ready {
                            tx.animated();
                            s.startup_phase = StartupPhase::Ready;
                            s.startup_reveal = true;
                        }
                    });
                    // Clear the one-time reveal flag once the 4 staggered Dashboard tiers settle.
                    std::thread::sleep(Duration::from_millis(460));
                    h.update(|s, _| {
                        s.startup_reveal = false;
                    });
                });
        });
    }

    app.run();

    // Fallback teardown if `app.run()` returns on an error path (idempotent with `fast_exit`).
    drop(tray);
    flush_worker_on_exit();
    rune::release_instance();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn sidebar_navigation_switches_between_all_four_views() {
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = Runtime::new(AppState::init(None), view, (1260.0, 820.0), env);
        rt.frame(0.0);
        assert_eq!(rt.state.nav, NavTab::Dashboard);

        for (key, expected, expects_topbar) in [
            ("nav-Details", NavTab::Details, true),
            ("nav-Pricing", NavTab::Pricing, false),
            ("nav-Settings", NavTab::Settings, false),
            ("nav-Dashboard", NavTab::Dashboard, true),
        ] {
            let (x, y) = rt.find(key).expect("nav item should be mounted");
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
            assert_eq!(rt.state.nav, expected);
            assert_eq!(
                rt.find("topbar").is_some(),
                expects_topbar,
                "topbar visibility mismatch on {expected:?}"
            );
            if expected == NavTab::Details {
                assert_eq!(rt.state.detail_mode, DetailMode::Requests);
                assert_eq!(rt.state.detail_page_size, 20);
                assert!(
                    rt.find("main-fixed").is_some(),
                    "Details should use viewport-locked pane"
                );
                assert!(
                    rt.find("details-table-header").is_some(),
                    "fixed table header should mount"
                );
                assert!(
                    rt.find("req-sort-dur").is_some(),
                    "total duration sort header should mount"
                );
                assert!(
                    rt.find("details-pager").is_some(),
                    "fixed modern paginator should mount"
                );

                // Click sortable Speed header twice to verify column switch + direction flip.
                let (sx, sy) = rt
                    .find("req-sort-speed")
                    .expect("request speed sort header should mount");
                rt.pointer_down(sx, sy);
                rt.pointer_up(sx, sy);
                rt.frame(1.0 / 60.0);
                assert_eq!(
                    rt.state.request_sort,
                    toktally_core::model::RequestSort::new(
                        toktally_core::model::RequestSortCol::Speed,
                        toktally_core::model::SortDir::Desc
                    )
                );
                rt.pointer_down(sx, sy);
                rt.pointer_up(sx, sy);
                rt.frame(1.0 / 60.0);
                assert_eq!(
                    rt.state.request_sort,
                    toktally_core::model::RequestSort::new(
                        toktally_core::model::RequestSortCol::Speed,
                        toktally_core::model::SortDir::Asc
                    )
                );

                if rt.state.snapshot.requests_total > rt.state.detail_page_size {
                    let (nx, ny) = rt
                        .find("pager-next")
                        .expect("next page button should mount");
                    rt.pointer_down(nx, ny);
                    rt.pointer_up(nx, ny);
                    rt.frame(1.0 / 60.0);
                    assert_eq!(rt.state.detail_page, 1);
                    let (fx, fy) = rt
                        .find("pager-first")
                        .expect("first page button should mount");
                    rt.pointer_down(fx, fy);
                    rt.pointer_up(fx, fy);
                    rt.frame(1.0 / 60.0);
                    assert_eq!(rt.state.detail_page, 0);
                }

                // Verify Projects tab default sort (LastActive Desc), sortable Cost header, and drill-down into Sessions.
                rt.update(|s, _| {
                    s.detail_mode = DetailMode::Projects;
                    if let Ok(storage) = toktally_core::storage::Storage::open_default() {
                        let qp = s.current_query_params();
                        let (filter, _, _) = qp.resolve_filters();
                        if let Ok((rows, tot)) =
                            storage.query_projects(&filter, qp.project_sort, qp.detail_page_size, 0)
                        {
                            s.snapshot.projects = rows;
                            s.snapshot.projects_total = tot;
                        }
                    }
                });
                rt.frame(1.0 / 60.0);
                assert_eq!(
                    rt.state.project_sort,
                    toktally_core::model::ProjectSort::new(
                        toktally_core::model::ProjectSortCol::LastActive,
                        toktally_core::model::SortDir::Desc
                    )
                );
                let (cx, cy) = rt
                    .find("proj-sort-cost")
                    .expect("project cost sort header should mount");
                let (lx, _) = rt
                    .find("proj-sort-last")
                    .expect("project last-active sort header should mount");
                assert!(
                    lx > cx,
                    "最后活跃 column should be placed after 费用 as the last column"
                );
                rt.pointer_down(cx, cy);
                rt.pointer_up(cx, cy);
                rt.frame(1.0 / 60.0);
                assert_eq!(
                    rt.state.project_sort,
                    toktally_core::model::ProjectSort::new(
                        toktally_core::model::ProjectSortCol::Cost,
                        toktally_core::model::SortDir::Desc
                    )
                );
                assert!(
                    rt.find("action").is_none(),
                    "search clear button should stay hidden when search input is empty"
                );
                if let Some((idx, expected_proj)) = rt
                    .state
                    .snapshot
                    .projects
                    .iter()
                    .enumerate()
                    .find_map(|(i, p)| p.project_name.clone().map(|n| (i, n)))
                {
                    let (px, py) = rt
                        .find(&format!("proj-drill-{idx}"))
                        .expect("project drill pill should mount");
                    rt.pointer_down(px, py);
                    rt.pointer_up(px, py);
                    rt.frame(1.0 / 60.0);
                    assert_eq!(rt.state.detail_mode, DetailMode::Sessions);
                    assert_eq!(rt.state.detail_search_edit.text, expected_proj);
                    let (clx, cly) = rt
                        .find("action")
                        .expect("inline clear button should mount when search has text");
                    rt.pointer_down(clx, cly);
                    rt.pointer_up(clx, cly);
                    rt.frame(1.0 / 60.0);
                    assert!(rt.state.detail_search_edit.text.is_empty());
                    assert!(
                        rt.find("action").is_none(),
                        "inline clear button should disappear after clearing search"
                    );
                    rt.update(|s, _| {
                        s.detail_mode = DetailMode::Requests;
                    });
                    rt.frame(1.0 / 60.0);
                }
            }
            if expected == NavTab::Settings {
                let before = rt.state.snapshot.settings.live_watch_enabled;
                let (wx, wy) = rt
                    .find("settings-live-watch-switch")
                    .expect("live watch switch should mount on Settings");
                rt.pointer_down(wx, wy);
                rt.pointer_up(wx, wy);
                rt.frame(1.0 / 60.0);
                assert_eq!(rt.state.snapshot.settings.live_watch_enabled, !before);
                // Toggle back to restore initial state.
                rt.pointer_down(wx, wy);
                rt.pointer_up(wx, wy);
                rt.frame(1.0 / 60.0);
                assert_eq!(rt.state.snapshot.settings.live_watch_enabled, before);

                // Verify desktop integration switches (close-to-tray & launch-at-login) mount and toggle cleanly.
                let tray_before = rt.state.snapshot.settings.close_to_tray;
                let (tx, ty) = rt
                    .find("settings-close-to-tray-switch")
                    .expect("close-to-tray switch should mount on Settings");
                rt.pointer_down(tx, ty);
                rt.pointer_up(tx, ty);
                rt.frame(1.0 / 60.0);
                assert_eq!(rt.state.snapshot.settings.close_to_tray, !tray_before);
                rt.pointer_down(tx, ty);
                rt.pointer_up(tx, ty);
                rt.frame(1.0 / 60.0);
                assert_eq!(rt.state.snapshot.settings.close_to_tray, tray_before);

                let login_before = rt.state.snapshot.settings.launch_at_login;
                let (lx, ly) = rt
                    .find("settings-launch-at-login-switch")
                    .expect("launch-at-login switch should mount on Settings");
                rt.pointer_down(lx, ly);
                rt.pointer_up(lx, ly);
                rt.frame(1.0 / 60.0);
                assert_eq!(rt.state.snapshot.settings.launch_at_login, !login_before);
                rt.pointer_down(lx, ly);
                rt.pointer_up(lx, ly);
                rt.frame(1.0 / 60.0);
                assert_eq!(rt.state.snapshot.settings.launch_at_login, login_before);

                // Expand viewport height so the bottom About & Update card is inside the scroll clip.
                rt.set_viewport((1260.0, 1400.0), 1.0);
                rt.frame(1.0 / 60.0);
                assert!(
                    rt.find("settings-about").is_some(),
                    "About card should mount"
                );
                let (ux, uy) = rt
                    .find("settings-check-update-btn")
                    .expect("Check for updates button should mount");
                rt.pointer_down(ux, uy);
                rt.pointer_up(ux, uy);
                rt.frame(1.0 / 60.0);
                assert_eq!(rt.state.update_state, crate::state::UpdateUiState::Checking);
                rt.update(|s, _| {
                    s.update_state = crate::state::UpdateUiState::Available {
                        latest: "v0.2.0".to_owned(),
                        release_url: toktally_core::update::GITHUB_RELEASES_URL.to_owned(),
                        published_at: Some("2026-12-25".to_owned()),
                    };
                });
                rt.frame(1.0 / 60.0);
                assert!(
                    rt.find("settings-download-update-btn").is_some(),
                    "Download button should mount when an update is available"
                );
                rt.set_viewport((1260.0, 820.0), 1.0);
                rt.frame(1.0 / 60.0);
            }
        }

        // Permanent bottom status bar is gone; transient status_banner appears as a dismissible toast.
        assert!(rt.find("status-bar").is_none());
        rt.update(|s, _| s.status_banner = Some("测试提示".to_owned()));
        rt.frame(1.0 / 60.0);
        let (tx, ty) = rt
            .find("status-toast")
            .expect("floating toast should mount when status_banner is set");
        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.status_banner.is_none());
        assert!(rt.find("status-toast").is_none());

        // Verify Dashboard Model Ranking clickable table header sorting (ReleaseDate Desc->Asc, TTFT Asc->Desc).
        // Expand viewport height so Tier 4 Model Ranking header is inside the scroll clip.
        rt.set_viewport((1260.0, 1500.0), 1.0);
        rt.frame(1.0 / 60.0);
        let (rx, ry) = rt
            .find("mdl-sort-rel")
            .expect("model ranking release-date sort header should mount");
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.model_rank_sort,
            crate::state::ModelRankSort {
                col: crate::state::ModelRankSortCol::ReleaseDate,
                dir: toktally_core::model::SortDir::Desc,
            }
        );
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.model_rank_sort,
            crate::state::ModelRankSort {
                col: crate::state::ModelRankSortCol::ReleaseDate,
                dir: toktally_core::model::SortDir::Asc,
            }
        );
        let (mx, my) = rt
            .find("mdl-sort-ttft")
            .expect("model ranking P50 TTFT sort header should mount");
        rt.pointer_down(mx, my);
        rt.pointer_up(mx, my);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.model_rank_sort,
            crate::state::ModelRankSort {
                col: crate::state::ModelRankSortCol::Ttft,
                dir: toktally_core::model::SortDir::Asc,
            }
        );
        rt.pointer_down(mx, my);
        rt.pointer_up(mx, my);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.model_rank_sort,
            crate::state::ModelRankSort {
                col: crate::state::ModelRankSortCol::Ttft,
                dir: toktally_core::model::SortDir::Desc,
            }
        );
        rt.set_viewport((1260.0, 820.0), 1.0);
        rt.frame(1.0 / 60.0);

        // Clicking "立即同步" disables the button while syncing; focus must NOT rescue onto model-filter.
        let (sx, sy) = rt
            .find("sync-logs-btn")
            .expect("sync button should mount on Dashboard");
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.syncing_logs);
        let focused_after_sync = rt
            .elements()
            .into_iter()
            .find(|e| e.focused)
            .and_then(|e| e.key);
        assert_ne!(
            focused_after_sync.as_deref(),
            Some("model-filter-trigger"),
            "disabling sync button must not rescue focus onto the model filter select"
        );
        rt.state.syncing_logs = false;
        rt.frame(1.0 / 60.0);

        // Verify vendor-grouped model selector & app-filter linkage auto-clearing incompatible model.
        let grouped_all = build_model_filter_options(&rt.state.snapshot.all_models, None);
        assert_eq!(grouped_all[0].id(), "__all__");
        if grouped_all.len() > 1 {
            let (mx, my) = rt
                .find("model-filter-trigger")
                .expect("model filter trigger should mount");
            rt.pointer_down(mx, my);
            rt.pointer_up(mx, my);
            rt.frame(1.0 / 60.0);
            rt.frame(1.0 / 60.0);
            assert!(rt.state.model_select_open);
            let has_group_header = rt
                .elements()
                .into_iter()
                .any(|e| e.key.as_deref() == Some("group1"));
            assert!(
                has_group_header,
                "opening grouped model selector should mount vendor group header after __all__"
            );
            // Click outside to dismiss the model dropdown cleanly via real pointer input.
            rt.pointer_down(10.0, 10.0);
            rt.pointer_up(10.0, 10.0);
            rt.frame(0.5);
            rt.frame(0.5);
            assert!(!rt.state.model_select_open);
            let focused_after_close = rt
                .elements()
                .into_iter()
                .find(|e| e.focused)
                .and_then(|e| e.key);
            assert_ne!(
                focused_after_close.as_deref(),
                Some("model-filter-trigger"),
                "dismissing model dropdown by click must not leave blue focus ring stuck on trigger"
            );

            // Re-open and click the trigger itself to collapse: must not leave focus ring stuck.
            rt.pointer_down(mx, my);
            rt.pointer_up(mx, my);
            rt.frame(1.0 / 60.0);
            rt.frame(1.0 / 60.0);
            assert!(rt.state.model_select_open);
            rt.pointer_down(mx, my);
            rt.pointer_up(mx, my);
            rt.frame(0.5);
            rt.frame(0.5);
            assert!(!rt.state.model_select_open);
            let focused_after_reclick = rt
                .elements()
                .into_iter()
                .find(|e| e.focused)
                .and_then(|e| e.key);
            assert_ne!(
                focused_after_reclick.as_deref(),
                Some("model-filter-trigger"),
                "clicking trigger again to collapse dropdown must not leave focus ring stuck"
            );

            // Re-open and pick an option: closing after selection must also blur the trigger.
            rt.pointer_down(mx, my);
            rt.pointer_up(mx, my);
            rt.frame(1.0 / 60.0);
            rt.frame(1.0 / 60.0);
            assert!(rt.state.model_select_open);
            if let Some((ox, oy)) = rt.find("model-filter-option-__all__") {
                rt.pointer_down(ox, oy);
                rt.pointer_up(ox, oy);
                rt.frame(0.5);
                rt.frame(0.5);
                assert!(!rt.state.model_select_open);
                let focused_after_choose = rt
                    .elements()
                    .into_iter()
                    .find(|e| e.focused)
                    .and_then(|e| e.key);
                assert_ne!(
                    focused_after_choose.as_deref(),
                    Some("model-filter-trigger"),
                    "choosing a model option by click must not leave blue focus ring stuck on trigger"
                );
            }
        }
        if let Some(codex_only) = rt
            .state
            .snapshot
            .all_models
            .iter()
            .find(|m| {
                m.matches_agent(Some(AgentKind::Codex)) && !m.matches_agent(Some(AgentKind::Claude))
            })
            .map(|m| m.model_normalized.clone())
        {
            rt.state.model_filter = Some(codex_only);
            rt.state.select_agent_filter(Some(AgentKind::Claude));
            assert_eq!(
                rt.state.model_filter, None,
                "switching app filter must clear a model that does not belong to the new app"
            );
            let claude_opts =
                build_model_filter_options(&rt.state.snapshot.all_models, Some(AgentKind::Claude));
            assert!(
                claude_opts.len() < grouped_all.len(),
                "selecting a single app should narrow model dropdown options"
            );
            rt.state.select_agent_filter(None);
            rt.frame(1.0 / 60.0);
        }

        // Verify date-time range popover opens with calendar + HH:MM fields and applies custom range.
        let (dx, dy) = rt
            .find("date-filter-trigger")
            .expect("date filter trigger should be mounted on Dashboard");
        rt.pointer_down(dx, dy);
        rt.pointer_up(dx, dy);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.date_popup.open);
        assert!(
            rt.find("date-range-cal-grid").is_some(),
            "calendar grid should mount"
        );
        assert!(
            rt.find("start-date-field").is_some(),
            "start date field should mount"
        );
        assert!(
            rt.find("start-time-field").is_some(),
            "start time field should mount"
        );
        assert!(
            rt.find("end-date-field").is_some(),
            "end date field should mount"
        );
        assert!(
            rt.find("end-time-field").is_some(),
            "end time field should mount"
        );

        // Click the start clock icon to open the hour/minute TimeWheel popover and pick a quick time.
        let (cx, cy) = rt
            .find("start-time-clock-btn")
            .expect("start clock icon button should mount");
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.date_popup.time_picker_for,
            Some(crate::state::DatePopupField::Start)
        );
        assert!(
            rt.find("date-time-wheel-hour").is_some(),
            "hour wheel column should mount in time popover"
        );
        assert!(
            rt.find("date-time-wheel-minute").is_some(),
            "minute wheel column should mount in time popover"
        );
        let (qx, qy) = rt
            .find("time-quick-2359")
            .expect("quick time shortcut should mount");
        rt.pointer_down(qx, qy);
        rt.pointer_up(qx, qy);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.date_popup.start_time.value(),
            rune_kit::TimeValue::hm(23, 59)
        );
        // Close time wheel by pressing clock button again (or clicking back to 00:00 first).
        let (z0x, z0y) = rt
            .find("time-quick-00")
            .expect("00:00 shortcut should mount");
        rt.pointer_down(z0x, z0y);
        rt.pointer_up(z0x, z0y);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.date_popup.start_time.value(),
            rune_kit::TimeValue::hm(0, 0)
        );
        // Clicking outside the time wheel (e.g. on end card) dismisses only the time wheel, keeping the date popover open.
        let (ex, ey) = rt.find("date-end-card").expect("end card should mount");
        rt.pointer_down(ex, ey);
        rt.pointer_up(ex, ey);
        rt.frame(0.5);
        rt.frame(0.5);
        assert!(
            rt.state.date_popup.open,
            "parent date popover should remain open"
        );
        assert_eq!(rt.state.date_popup.time_picker_for, None);

        // Now click end card to focus End field, then toggle "结束时间跟随当前时刻" checkbox.
        let (ex, ey) = rt.find("date-end-card").expect("end card should mount");
        rt.pointer_down(ex, ey);
        rt.pointer_up(ex, ey);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.date_popup.active_field,
            crate::state::DatePopupField::End
        );

        // Toggle "结束时间跟随当前时刻" checkbox: forces Start active & replaces concrete end fields.
        let (ux, uy) = rt
            .find("date-until-now-checkbox")
            .expect("until-now checkbox should mount");
        rt.pointer_down(ux, uy);
        rt.pointer_up(ux, uy);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.date_popup.until_now);
        assert_eq!(
            rt.state.date_popup.active_field,
            crate::state::DatePopupField::Start
        );
        assert!(
            rt.find("end-time-until-now").is_some(),
            "open-ended live indicator should replace concrete end time field when until_now is checked"
        );
        assert!(rt.find("end-time-field").is_none());

        let (ax, ay) = rt
            .find("date-apply-btn")
            .expect("apply button should mount");
        rt.pointer_down(ax, ay);
        rt.pointer_up(ax, ay);
        rt.frame(0.5);
        rt.frame(0.5);
        assert!(!rt.state.date_popup.open);
        assert!(matches!(
            rt.state.date_preset,
            DatePreset::Custom {
                until_now: true,
                ..
            }
        ));
        assert!(
            rt.state.date_preset.filter_bounds().3.is_none(),
            "until_now custom range should have an open-ended upper bound (end_ts_ms = None)"
        );
        assert!(rt.state.date_preset.trigger_label().ends_with("~ 此刻"));

        // Verify canvas heatmap hover & click selection works via local coordinates,
        // including after widening the viewport to a maximized 1920px layout.
        rt.set_viewport((1920.0, 1080.0), 1.0);
        rt.frame(1.0 / 60.0);
        let (hx, hy) = rt
            .find("hm-weeks")
            .expect("heatmap canvas should be mounted");
        rt.pointer_move(hx, hy);
        rt.frame(1.0 / 60.0);
        let hovered = rt
            .state
            .hovered_heatmap_day
            .clone()
            .expect("moving over heatmap canvas should select a hovered date");
        rt.pointer_down(hx, hy);
        rt.pointer_up(hx, hy);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.snapshot.selected_day.as_deref(),
            Some(hovered.as_str())
        );

        // Verify hourly bar chart hover mounts its HoverCard overlay.
        if let Some((bx, by)) = rt.find("hr-0") {
            rt.pointer_move(bx, by);
            rt.frame(1.0 / 60.0);
            assert_eq!(rt.state.hovered_hour_idx, Some(0));
            assert!(
                rt.find("hourly-bar-hover-card").is_some(),
                "hovering an hourly bar should mount the HoverCard overlay"
            );
        }

        // Verify stacked daily trend bar chart hover mounts its HoverCard overlay.
        if let Some((tx, ty)) = rt.find("tbar-0") {
            rt.pointer_move(tx, ty);
            rt.frame(1.0 / 60.0);
            assert_eq!(rt.state.hovered_trend_idx, Some(0));
            assert!(
                rt.find("trend-bar-hover-card").is_some(),
                "hovering a daily trend bar should mount the HoverCard overlay"
            );
        }
    }

    #[test]
    fn detail_page_size_adapts_to_logical_height_until_manually_overridden() {
        assert_eq!(state::recommended_detail_page_size(820.0), 20);
        assert_eq!(state::recommended_detail_page_size(1018.7), 30);
        assert_eq!(state::recommended_detail_page_size(1400.0), 50);

        let mut st = AppState::init(None);
        assert_eq!(st.detail_page_size, 20);
        assert!(st.sync_auto_page_size(1018.7));
        assert_eq!(st.detail_page_size, 30);
        assert!(!st.sync_auto_page_size(1024.0));

        // Explicit manual choice locks auto-resizing.
        st.detail_page_size_manual = true;
        st.detail_page_size = 50;
        assert!(!st.sync_auto_page_size(820.0));
        assert_eq!(st.detail_page_size, 50);
    }

    #[test]
    fn model_filter_sorts_vendors_alphabetically_and_models_by_release_date_desc() {
        let entries = vec![
            ModelFilterEntry {
                model_normalized: "gpt-5.4".into(),
                vendor: "OpenAI".into(),
                release_date: Some("2026-03-05".into()),
                agent_tokens: vec![(AgentKind::Codex, 900)],
                total_tokens: 900,
            },
            ModelFilterEntry {
                model_normalized: "codex-auto-review".into(),
                vendor: "OpenAI".into(),
                release_date: None,
                agent_tokens: vec![(AgentKind::Codex, 50)],
                total_tokens: 50,
            },
            ModelFilterEntry {
                model_normalized: "gpt-6.3-astra".into(),
                vendor: "OpenAI".into(),
                release_date: Some("2026-12-11".into()),
                agent_tokens: vec![(AgentKind::Codex, 100)],
                total_tokens: 100,
            },
            ModelFilterEntry {
                model_normalized: "custom-model".into(),
                vendor: "其他".into(),
                release_date: Some("2026-12-15".into()),
                agent_tokens: vec![(AgentKind::Claude, 9999)],
                total_tokens: 9999,
            },
            ModelFilterEntry {
                model_normalized: "claude-opus-5-5".into(),
                vendor: "Anthropic".into(),
                release_date: Some("2026-09-22".into()),
                agent_tokens: vec![(AgentKind::Claude, 500)],
                total_tokens: 500,
            },
            ModelFilterEntry {
                model_normalized: "claude-fable-5-2".into(),
                vendor: "Anthropic".into(),
                release_date: Some("2026-11-09".into()),
                agent_tokens: vec![(AgentKind::Claude, 10)],
                total_tokens: 10,
            },
            ModelFilterEntry {
                model_normalized: "gemini-4-neon-high".into(),
                vendor: "Google".into(),
                release_date: Some("2026-11-18".into()),
                agent_tokens: vec![(AgentKind::Agy, 20)],
                total_tokens: 20,
            },
            ModelFilterEntry {
                model_normalized: "gemini-4-neon-xhigh".into(),
                vendor: "Google".into(),
                release_date: Some("2026-11-18".into()),
                agent_tokens: vec![(AgentKind::Agy, 800)],
                total_tokens: 800,
            },
        ];

        let opts = build_model_filter_options(&entries, None);
        let ids: Vec<&str> = opts.iter().map(|o| o.id()).collect();
        assert_eq!(
            ids,
            vec![
                "__all__",
                // Anthropic (A) — newest first
                "claude-fable-5-2",
                "claude-opus-5-5",
                // Google (G) — same release date broken by higher usage first
                "gemini-4-neon-xhigh",
                "gemini-4-neon-high",
                // OpenAI (O) — newest first, undated last
                "gpt-6.3-astra",
                "gpt-5.4",
                "codex-auto-review",
                // 其他 always last
                "custom-model",
            ]
        );
    }

    #[test]
    fn heatmap_hover_preserves_day_across_gaps_and_clears_on_leave() {
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = Runtime::new(AppState::init(None), view, (1260.0, 820.0), env);
        rt.frame(0.0);

        // Ensure a selected day is active (so any hover drop to None would flicker back to it).
        rt.update(|s, _| {
            s.snapshot.selected_day = Some("2026-12-16".to_owned());
        });
        rt.frame(1.0 / 60.0);

        let grid_rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("hm-weeks"))
            .expect("heatmap grid hm-weeks should mount")
            .rect;
        let gx = grid_rect[0];
        let gy = grid_rect[1];
        let gw = grid_rect[2];
        // At 1260px width: 53 cells + 52 gaps -> derive exact step from actual rendered grid width.
        // Sweep across two adjacent week cells around week 10..11 in row 0.
        let approx_step = gw / 53.0;
        let y_row0 = gy + 6.0;
        let x_cell_a = gx + 10.0 * approx_step + 6.0;
        let x_cell_b = gx + 11.0 * approx_step + 6.0;

        rt.pointer_move(x_cell_a, y_row0);
        rt.frame(1.0 / 60.0);
        let day_a = rt
            .state
            .hovered_heatmap_day
            .clone()
            .expect("hovering week 10 cell should set hovered_heatmap_day");

        rt.pointer_move(x_cell_b, y_row0);
        rt.frame(1.0 / 60.0);
        let day_b = rt
            .state
            .hovered_heatmap_day
            .clone()
            .expect("hovering week 11 cell should set hovered_heatmap_day");
        assert_ne!(day_a, day_b);

        // Sweep pixel-by-pixel from cell A across the inter-cell gap into cell B:
        // hovered_heatmap_day must NEVER drop to None (no flicker back to selected_day).
        rt.pointer_move(x_cell_a, y_row0);
        rt.frame(1.0 / 60.0);
        let start_px = x_cell_a.round() as i32;
        let end_px = x_cell_b.round() as i32;
        for px in start_px..=end_px {
            rt.pointer_move(px as f32, y_row0);
            rt.frame(1.0 / 60.0);
            let cur = rt.state.hovered_heatmap_day.as_deref();
            assert!(
                cur == Some(day_a.as_str()) || cur == Some(day_b.as_str()),
                "hover must never flicker to None while crossing gap at x={px}: got {cur:?}"
            );
        }
        assert_eq!(
            rt.state.hovered_heatmap_day.as_deref(),
            Some(day_b.as_str())
        );

        // Moving outside the heatmap grid clears hover cleanly back to selected_day readout.
        rt.pointer_move(10.0, 10.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.hovered_heatmap_day, None);
    }

    #[test]
    fn request_live_insert_pushes_existing_rows_down_smoothly() {
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = Runtime::new(AppState::init(None), view, (1260.0, 820.0), env);
        rt.frame(0.0);

        let make_row = |id: i64, ts_ms: i64| toktally_core::model::RequestRow {
            id,
            agent: AgentKind::Agy,
            session_id: format!("sess-{id}"),
            project_name: Some("TokTally".to_owned()),
            timestamp_ms: ts_ms,
            local_date: "2026-12-16".to_owned(),
            local_hour: 23,
            model_raw: "gemini-4-neon-xhigh".to_owned(),
            model_normalized: "gemini-4-neon-xhigh".to_owned(),
            uncached_input_tokens: 1_200,
            cache_read_tokens: 40_000,
            cache_write_tokens: 0,
            output_tokens: 450,
            reasoning_tokens: 0,
            total_tokens: 41_650,
            total_cost_usd: Some(0.025),
            pricing_status: PricingStatus::ModelsDev,
            ttft_ms: Some(1_200),
            duration_ms: Some(4_500),
            total_duration_ms: Some(4_500),
            output_tps: Some(92.0),
            speed_estimated: false,
        };

        rt.update(|s, tx| {
            tx.instant();
            s.nav = NavTab::Details;
            s.detail_mode = DetailMode::Requests;
            s.snapshot.requests = vec![
                make_row(102, 1_797_430_000_000),
                make_row(101, 1_797_429_900_000),
                make_row(100, 1_797_429_800_000),
            ];
            s.snapshot.requests_total = 3;
        });
        rt.frame(0.0);

        let rect_of = |rt: &Runtime<AppState>, key: &str| -> [f32; 4] {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("expected element {key} to be mounted"))
                .rect
        };

        let y0_before = rect_of(&rt, "req-row-102")[1];
        let y1_before = rect_of(&rt, "req-row-101")[1];
        let row_step = y1_before - y0_before;
        assert!(
            row_step > 20.0,
            "expected realistic row pitch, got {row_step}"
        );

        // Simulate a live-watcher insert of a brand-new row at index 0 with `tx.animated()`.
        rt.update(|s, tx| {
            tx.animated();
            s.highlighted_request_ids.insert(103);
            s.snapshot
                .requests
                .insert(0, make_row(103, 1_797_430_100_000));
            s.snapshot.requests_total = 4;
        });

        // Step ~67ms (4 frames at 60Hz): existing row 102 must be mid-glide downward
        // (strictly past its old y0, strictly short of its final y0 + row_step).
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        let y_mid = rect_of(&rt, "req-row-102")[1];
        let y_expected_final = y0_before + row_step;
        assert!(
            y_mid > y0_before + 1.0 && y_mid < y_expected_final - 1.0,
            "existing row 102 should glide smoothly downward mid-flight: before={y0_before}, mid={y_mid}, expected_final={y_expected_final}"
        );

        // Settle the growth spring: row 103 lands at y0 and row 102 lands cleanly at y0 + row_step.
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        let r_new = rect_of(&rt, "req-row-103");
        let r_old = rect_of(&rt, "req-row-102");
        assert!(
            (r_new[1] - y0_before).abs() < 0.5,
            "new row 103 should settle at top y0={y0_before}, got {}",
            r_new[1]
        );
        assert!(
            (r_old[1] - y_expected_final).abs() < 0.5,
            "old row 102 should settle at y={y_expected_final}, got {}",
            r_old[1]
        );
    }

    #[test]
    fn empty_snapshot_renders_all_tabs_without_panic() {
        let env = Env {
            system_dark: true,
            scale: 1.5,
        };
        let mut st = AppState::init(None);
        st.snapshot = crate::state::UiSnapshot::default();
        let mut rt = Runtime::new(st, view, (1260.0, 820.0), env);
        for tab in [
            NavTab::Dashboard,
            NavTab::Details,
            NavTab::Pricing,
            NavTab::Settings,
        ] {
            rt.update(|s, _| s.nav = tab);
            rt.frame(0.0);
            if tab == NavTab::Details {
                for mode in [
                    DetailMode::Requests,
                    DetailMode::Sessions,
                    DetailMode::Projects,
                ] {
                    rt.update(|s, _| s.detail_mode = mode);
                    rt.frame(0.0);
                }
            }
        }
        assert!(rt.find("settings-root").is_some());
        assert!(rt.find("settings-reset-rescan-btn").is_some());
    }

    #[test]
    fn pricing_editor_prefills_only_explicit_overrides_and_supports_alias_only_save() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut st = AppState::init(Some(tx));

        // 1. Catalog-priced model with NO override: opening editor leaves numeric inputs empty
        //    so filling ONLY an alias works without prefilled rates shadowing it.
        let catalog_row = toktally_core::model::ObservedModelPricingRow {
            model_normalized: "gpt-6.3-astra".to_owned(),
            requests: 10,
            total_tokens: 10_000,
            total_cost_usd: 0.5,
            unpriced_requests: 0,
            pricing_status: PricingStatus::ModelsDev,
            matched_pricing_key: Some("openai/gpt-6.3-astra".to_owned()),
            effective_input_per_m: Some(2.0),
            effective_output_per_m: Some(12.0),
            effective_cache_read_per_m: Some(0.2),
            effective_cache_write_5m_per_m: Some(0.0),
            effective_cache_write_1h_per_m: Some(0.0),
            has_override: false,
            has_catalog_match: true,
            alias_to_model_key: None,
            locked_from_sync: false,
            override_entry: None,
        };
        st.open_pricing_editor(&catalog_row);
        assert!(st.pricing_editor.input_edit.text.is_empty());
        assert!(st.pricing_editor.output_edit.text.is_empty());
        assert!(st.pricing_editor.input_placeholder.contains("$2"));

        st.pricing_editor.alias_edit = rune::TextEdit::new("anthropic/claude-opus-5-5");
        st.submit_pricing_editor();
        assert!(!st.pricing_editor.open);
        assert!(st.pricing_editor.error_msg.is_none());
        match rx.try_recv().expect("expected SaveOverride command") {
            state::WorkerCmd::SaveOverride { ov, .. } => {
                assert_eq!(
                    ov.alias_to_model_key.as_deref(),
                    Some("anthropic/claude-opus-5-5")
                );
                assert_eq!(ov.input_per_m, None);
                assert_eq!(ov.output_per_m, None);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // 2. Unpriced model without catalog match: partial input without output fails validation.
        let unpriced_row = toktally_core::model::ObservedModelPricingRow {
            model_normalized: "mystery-model".to_owned(),
            requests: 2,
            total_tokens: 500,
            total_cost_usd: 0.0,
            unpriced_requests: 2,
            pricing_status: PricingStatus::Unpriced,
            matched_pricing_key: None,
            effective_input_per_m: None,
            effective_output_per_m: None,
            effective_cache_read_per_m: None,
            effective_cache_write_5m_per_m: None,
            effective_cache_write_1h_per_m: None,
            has_override: false,
            has_catalog_match: false,
            alias_to_model_key: None,
            locked_from_sync: false,
            override_entry: None,
        };
        st.open_pricing_editor(&unpriced_row);
        st.pricing_editor.input_edit = rune::TextEdit::new("1.5");
        st.submit_pricing_editor();
        assert!(st.pricing_editor.open);
        assert!(st.pricing_editor.error_msg.is_some());

        // 3. Existing override with >4 decimals preserves full precision on reopen.
        let precise_row = toktally_core::model::ObservedModelPricingRow {
            has_override: true,
            override_entry: Some(toktally_core::model::ModelPricingOverride {
                model_pattern: "mystery-model".to_owned(),
                alias_to_model_key: None,
                input_per_m: Some(0.00015),
                output_per_m: Some(0.0006),
                cache_read_per_m: None,
                cache_write_5m_per_m: None,
                cache_write_1h_per_m: None,
                locked_from_sync: true,
                updated_at_ms: 1,
            }),
            ..unpriced_row
        };
        st.open_pricing_editor(&precise_row);
        assert_eq!(st.pricing_editor.input_edit.text, "0.00015");
        assert_eq!(st.pricing_editor.output_edit.text, "0.0006");
        assert!(st.pricing_editor.cache_read_edit.text.is_empty());
    }

    #[test]
    fn day_selection_dismissed_and_reprice_modal_total_db_count() {
        let mut storage = toktally_core::storage::Storage::open_in_memory().unwrap();
        let mk = |k: &str, date: &str, agent: AgentKind| {
            (
                toktally_core::model::ParsedEvent {
                    agent,
                    dedup_key: k.to_owned(),
                    session_id: "s1".to_owned(),
                    project_name: None,
                    timestamp_ms: 1_797_000_000_000,
                    local_date: date.to_owned(),
                    local_hour: 10,
                    model_raw: "gpt-6.3-astra".to_owned(),
                    model_normalized: "gpt-6.3-astra".to_owned(),
                    uncached_input_tokens: 100,
                    cache_read_tokens: 0,
                    cache_write_5m_tokens: 0,
                    cache_write_1h_tokens: 0,
                    output_tokens: 50,
                    reasoning_tokens: 0,
                    is_subagent: false,
                    source_file: "f.jsonl".to_owned(),
                    ttft_ms: None,
                    duration_ms: None,
                    speed_estimated: false,
                },
                toktally_core::model::PricedCost::unpriced(),
            )
        };
        storage
            .upsert_events_batch(
                &[
                    mk("e1", "2026-12-10", AgentKind::Codex),
                    mk("e2", "2026-12-11", AgentKind::Codex),
                    mk("e3", "2026-12-11", AgentKind::Claude),
                ],
                None,
            )
            .unwrap();

        let mut qp = state::QueryParams::default_with_page_size(20);
        // Filter to Claude only (1 request), while DB holds 3 total requests.
        qp.agent_filter = Some(AgentKind::Claude);
        qp.day_selection = state::DaySelection::Auto;
        let snap_auto = build_snapshot(&storage, &qp).unwrap();
        assert_eq!(snap_auto.kpi.requests, 1);
        assert_eq!(snap_auto.total_db_requests, 3);
        assert_eq!(snap_auto.selected_day.as_deref(), Some("2026-12-11"));

        // Explicit dismissal must stay closed on snapshot rebuild.
        qp.day_selection = state::DaySelection::Dismissed;
        let snap_dismissed = build_snapshot(&storage, &qp).unwrap();
        assert_eq!(snap_dismissed.selected_day, None);
        assert!(snap_dismissed.selected_day_kpi.is_none());
        assert!(snap_dismissed.selected_day_hourly.is_empty());
    }

    #[test]
    fn pricing_fetched_prefers_latest_query_clamps_page_aligns_heatmap_and_resets_on_disconnect() {
        // 1. Async PricingFetched prefers latest `last_query` over stale pre-download query.
        let default_qp = state::QueryParams::default_with_page_size(20);
        let stale_qp = default_qp.clone();
        let mut latest_qp = default_qp.clone();
        latest_qp.model_filter = Some("claude-opus-5-5".to_owned());

        let chosen =
            worker::select_pricing_fetched_query(Some(&latest_qp), Some(&stale_qp), &default_qp);
        assert_eq!(chosen.model_filter.as_deref(), Some("claude-opus-5-5"));

        // 2. Heatmap filter spans full 371-day (53-week) grid inclusive.
        let (_, _, hm) = default_qp.resolve_filters();
        let s_date =
            chrono::NaiveDate::parse_from_str(hm.start_date.as_deref().unwrap(), "%Y-%m-%d")
                .unwrap();
        let e_date =
            chrono::NaiveDate::parse_from_str(hm.end_date.as_deref().unwrap(), "%Y-%m-%d").unwrap();
        assert_eq!((e_date - s_date).num_days(), 370);

        // 3. Out-of-bounds detail_page automatically clamps to last valid page with rows.
        let mut storage = toktally_core::storage::Storage::open_in_memory().unwrap();
        let ev = toktally_core::model::ParsedEvent {
            agent: AgentKind::Codex,
            dedup_key: "pg-1".to_owned(),
            session_id: "s1".to_owned(),
            project_name: None,
            timestamp_ms: 1_797_000_000_000,
            local_date: "2026-12-16".to_owned(),
            local_hour: 10,
            model_raw: "gpt-6.3-astra".to_owned(),
            model_normalized: "gpt-6.3-astra".to_owned(),
            uncached_input_tokens: 100,
            cache_read_tokens: 0,
            cache_write_5m_tokens: 0,
            cache_write_1h_tokens: 0,
            output_tokens: 50,
            reasoning_tokens: 0,
            is_subagent: false,
            source_file: "pg.jsonl".to_owned(),
            ttft_ms: None,
            duration_ms: None,
            speed_estimated: false,
        };
        storage
            .upsert_events_batch(&[(ev, toktally_core::model::PricedCost::unpriced())], None)
            .unwrap();
        let mut oob_qp = state::QueryParams::default_with_page_size(20);
        oob_qp.detail_page = 99;
        let snap = build_snapshot(&storage, &oob_qp).unwrap();
        assert_eq!(snap.detail_page, 0);
        assert_eq!(snap.requests_total, 1);
        assert_eq!(snap.requests.len(), 1);

        // 4. Disconnected worker channel resets busy flags immediately instead of wedging UI buttons.
        let (tx, rx) = std::sync::mpsc::channel();
        drop(rx);
        let mut st = AppState::init(Some(tx));
        st.dispatch_sync_logs();
        assert!(!st.syncing_logs);
        st.dispatch_sync_pricing(false);
        assert!(!st.syncing_pricing);
        st.dispatch_reset_and_rescan();
        assert!(!st.syncing_logs);
        st.dispatch_check_updates();
        assert!(matches!(st.update_state, state::UpdateUiState::Error(_)));
    }

    #[test]
    fn startup_splash_choreography_click_skip_and_dashboard_reveal() {
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };

        // 1. Default AppState::init(None) starts directly in Ready with no splash overlay.
        let default_st = AppState::init(None);
        assert_eq!(default_st.startup_phase, StartupPhase::Ready);
        assert!(!default_st.startup_reveal);

        // 2. Cold-start GUI launches in SplashIntro: full-window backdrop covers Dashboard tiers
        //    and hides transient toasts until the splash finishes.
        let mut st = AppState::init(None);
        st.startup_phase = StartupPhase::SplashIntro;
        st.status_banner = Some("正在后台同步模型价格...".to_owned());
        let mut rt = Runtime::new(st, view, (1260.0, 820.0), env);
        rt.frame(0.0);
        assert!(rt.find("startup-splash").is_some());
        assert!(rt.find("splash-brand-icon").is_none());
        assert!(rt.find("kpi-row").is_none());
        assert!(rt.find("status-toast").is_none());

        // 3. Animated transition to SplashHold mounts emblem, aura, wordmark, and tagline.
        rt.update(|s, tx| {
            tx.animated();
            s.startup_phase = StartupPhase::SplashHold;
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("splash-aura").is_some());
        assert!(rt.find("splash-brand-icon").is_some());
        assert!(rt.find("splash-wordmark").is_some());
        assert!(rt.find("splash-tagline").is_some());

        // 4. Clicking anywhere on the splash skips straight to Ready and triggers Dashboard reveal.
        let (sx, sy) = rt
            .find("startup-splash")
            .expect("startup-splash should be mounted");
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.startup_phase, StartupPhase::Ready);
        assert!(rt.state.startup_reveal);
        assert!(rt.find("kpi-row").is_some());
        assert!(rt.find("heatmap-card").is_some());
        assert!(rt.find("analytics-row").is_some());
        assert!(rt.find("model-ranking-card").is_some());
        assert!(rt.find("status-toast").is_some());

        // 5. Settle exit + stagger animations cleanly: splash unmounts completely.
        for _ in 0..45 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("startup-splash").is_none());

        // 6. Switching tabs clears startup_reveal so returning to Dashboard never replays stagger.
        let (dx, dy) = rt.find("nav-Details").expect("nav-Details should mount");
        rt.pointer_down(dx, dy);
        rt.pointer_up(dx, dy);
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.startup_reveal);
    }
}
