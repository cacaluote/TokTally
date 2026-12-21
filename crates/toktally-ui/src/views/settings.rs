use rune::{El, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, SegmentedControl, Switch};
use toktally_core::format_tokens_exact;
use toktally_core::logging;
use toktally_core::model::ThemePreference;
use toktally_core::storage::{data_dir, default_db_path, logs_dir};
use toktally_core::update::{CURRENT_VERSION, GITHUB_REPO_URL};

use crate::desktop;
use crate::icons;
use crate::state::{AppState, UpdateUiState};
use crate::theme::AppTheme;
use crate::views::{agent_icon_tip, format_ts_full, panel};

const LOG_INTERVAL_OPTIONS: [u32; 4] = [0, 1, 5, 10];
const PRICING_INTERVAL_OPTIONS: [u32; 4] = [0, 6, 12, 24];

pub fn build_settings(s: &AppState, t: &AppTheme) -> El {
    let k = &t.kit;
    let settings = &s.snapshot.settings;

    // 1. Appearance Card
    let theme_idx = match settings.theme {
        ThemePreference::System => 0,
        ThemePreference::Dark => 1,
        ThemePreference::Light => 2,
    };
    let theme_seg = SegmentedControl::new(&["跟随系统", "深色模式", "浅色模式"], Some(theme_idx))
        .fit()
        .on_pick(|st: &mut AppState, i, tx| {
            let pref = match i {
                1 => ThemePreference::Dark,
                2 => ThemePreference::Light,
                _ => ThemePreference::System,
            };
            st.force_theme = None;
            tx.set_color_scheme(desktop::theme_to_color_scheme(pref));
            let mut next = st.snapshot.settings.clone();
            next.theme = pref;
            st.update_settings(next);
        })
        .build(k);

    let appearance_card = panel(t)
        .key("settings-appearance")
        .child(
            text("外观与主题")
                .font(t.title_font(14.0))
                .color(k.c.text_base),
        )
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    text("界面主题")
                        .font(t.body_font(13.0))
                        .color(k.c.text_base),
                )
                .child(theme_seg),
        );

    // 2. Desktop Integration & System Tray Card
    let close_to_tray_switch = Switch::new(settings.close_to_tray)
        .label("关闭窗口时最小化到系统托盘")
        .hide_label()
        .control_size(ControlSize::Regular)
        .on_toggle(|st: &mut AppState| {
            let mut next = st.snapshot.settings.clone();
            next.close_to_tray = !next.close_to_tray;
            st.update_settings(next);
        })
        .build(k)
        .key("settings-close-to-tray-switch");

    let launch_at_login_switch = Switch::new(settings.launch_at_login)
        .label("开机自动启动")
        .hide_label()
        .control_size(ControlSize::Regular)
        .on_toggle(|st: &mut AppState| {
            let mut next = st.snapshot.settings.clone();
            next.launch_at_login = !next.launch_at_login;
            st.update_settings(next);
        })
        .build(k)
        .key("settings-launch-at-login-switch");

    let desktop_card = panel(t)
        .key("settings-desktop")
        .gap(12.0)
        .child(
            text("桌面集成与系统托盘")
                .font(t.title_font(14.0))
                .color(k.c.text_base),
        )
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    col()
                        .gap(2.0)
                        .child(
                            text("关闭窗口时最小化到系统托盘")
                                .font(t.body_font(13.0))
                                .color(k.c.text_base),
                        )
                        .child(
                            text("关闭主窗口后保持后台实时监听，左键托盘图标可随时恢复")
                                .font(t.body_font(11.5))
                                .color(k.c.text_faint),
                        ),
                )
                .child(close_to_tray_switch),
        )
        .child(el().w_full().h(1.0).fill(k.c.border_muted))
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    col()
                        .gap(2.0)
                        .child(
                            text("开机自动启动")
                                .font(t.body_font(13.0))
                                .color(k.c.text_base),
                        )
                        .child(
                            text("登录 Windows 时自动启动（开启托盘常驻时静默启动到系统托盘）")
                                .font(t.body_font(11.5))
                                .color(k.c.text_faint),
                        ),
                )
                .child(launch_at_login_switch),
        );

    // 2. Sync Schedule Card
    let log_idx = LOG_INTERVAL_OPTIONS
        .iter()
        .position(|&v| v == settings.log_refresh_interval_mins)
        .unwrap_or(2);
    let log_seg = SegmentedControl::new(&["关闭", "1 分钟", "5 分钟", "10 分钟"], Some(log_idx))
        .fit()
        .on_pick(|st: &mut AppState, i, _| {
            let mut next = st.snapshot.settings.clone();
            next.log_refresh_interval_mins = LOG_INTERVAL_OPTIONS.get(i).copied().unwrap_or(5);
            st.update_settings(next);
        })
        .build(k);

    let pricing_idx = PRICING_INTERVAL_OPTIONS
        .iter()
        .position(|&v| v == settings.pricing_sync_interval_hours)
        .unwrap_or(1);
    let pricing_seg =
        SegmentedControl::new(&["关闭", "6 小时", "12 小时", "24 小时"], Some(pricing_idx))
            .fit()
            .on_pick(|st: &mut AppState, i, _| {
                let mut next = st.snapshot.settings.clone();
                next.pricing_sync_interval_hours =
                    PRICING_INTERVAL_OPTIONS.get(i).copied().unwrap_or(6);
                st.update_settings(next);
            })
            .build(k);

    let live_watch_switch = Switch::new(settings.live_watch_enabled)
        .label("实时监听本地日志")
        .hide_label()
        .control_size(ControlSize::Regular)
        .on_toggle(|st: &mut AppState| {
            let mut next = st.snapshot.settings.clone();
            next.live_watch_enabled = !next.live_watch_enabled;
            st.update_settings(next);
        })
        .build(k)
        .key("settings-live-watch-switch");

    let sync_card = panel(t)
        .key("settings-sync")
        .gap(12.0)
        .child(
            text("自动同步策略")
                .font(t.title_font(14.0))
                .color(k.c.text_base),
        )
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    col()
                        .gap(2.0)
                        .child(
                            text("实时监听本地日志")
                                .font(t.body_font(13.0))
                                .color(k.c.text_base),
                        )
                        .child(
                            text("日志更新时自动实时刷新")
                                .font(t.body_font(11.5))
                                .color(k.c.text_faint),
                        ),
                )
                .child(live_watch_switch),
        )
        .child(el().w_full().h(1.0).fill(k.c.border_muted))
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    col()
                        .gap(2.0)
                        .child(
                            text("定时扫描本地日志")
                                .font(t.body_font(13.0))
                                .color(k.c.text_base),
                        )
                        .child(
                            text("定期增量扫描变更文件，作为实时监听的兜底")
                                .font(t.body_font(11.5))
                                .color(k.c.text_faint),
                        ),
                )
                .child(log_seg),
        )
        .child(el().w_full().h(1.0).fill(k.c.border_muted))
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    col()
                        .gap(2.0)
                        .child(
                            text("价格自动同步周期")
                                .font(t.body_font(13.0))
                                .color(k.c.text_base),
                        )
                        .child(
                            text("定期从 models.dev 更新单价，仅补齐未定价记录")
                                .font(t.body_font(11.5))
                                .color(k.c.text_faint),
                        ),
                )
                .child(pricing_seg),
        );

    // 3. Local Data Source Diagnostics Card
    let mut diag_rows = col().w_full().gap(8.0);
    for d in &s.snapshot.diagnostics {
        let last_str = d
            .last_event_ms
            .map(format_ts_full)
            .unwrap_or_else(|| "无记录".to_owned());
        let roots_str = d.root_paths.join("  |  ");

        diag_rows = diag_rows.child(
            col()
                .key(format!("diag-{}", d.agent.as_str()))
                .w_full()
                .pt(10.0)
                .pb(10.0)
                .pl(12.0)
                .pr(12.0)
                .gap(6.0)
                .radius(k.radius.md)
                .fill(t.subtle_bg.alpha(0.55))
                .border(1.0, k.c.border_muted)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .child(
                            row()
                                .gap(8.0)
                                .items_center()
                                .child(agent_icon_tip(d.agent, 17.0, t))
                                .child(
                                    text(d.agent.display_name())
                                        .font(t.title_font(13.0))
                                        .color(k.c.text_base),
                                ),
                        )
                        .child(
                            row()
                                .gap(8.0)
                                .items_center()
                                .child(
                                    Badge::new(format!("{} 个文件", d.files_indexed))
                                        .variant(BadgeVariant::Subtle)
                                        .build(k),
                                )
                                .child(
                                    Badge::new(format!(
                                        "{} 条事件",
                                        format_tokens_exact(d.total_events)
                                    ))
                                    .variant(BadgeVariant::Accent)
                                    .build(k),
                                ),
                        ),
                )
                .child(
                    text(format!("扫描目录：{roots_str}"))
                        .font(t.mono_font(11.0))
                        .color(k.c.text_muted)
                        .wrap()
                        .w_full(),
                )
                .child(
                    text(format!("最近事件时间：{last_str}"))
                        .font(t.mono_font(10.5))
                        .color(k.c.text_faint),
                ),
        );
    }

    let db_path_str = default_db_path().to_string_lossy().into_owned();
    let log_path_str = logging::log_file_path().to_string_lossy().into_owned();
    let diag_card = panel(t)
        .key("settings-diag")
        .gap(10.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    text("本机数据源与索引诊断")
                        .font(t.title_font(14.0))
                        .color(k.c.text_base),
                )
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .child(
                            Button::new("重建索引")
                                .icon(&icons::ROTATE_CW)
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .disabled(s.syncing_logs)
                                .on_press(|st: &mut AppState| st.dispatch_reset_and_rescan())
                                .build(k)
                                .key("settings-reset-rescan-btn")
                                .help("清空文件游标并全量重扫本机日志，保留已删除日志的历史记录"),
                        )
                        .child(
                            Button::new("重新扫描日志")
                                .icon(&icons::REFRESH)
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Small)
                                .disabled(s.syncing_logs)
                                .on_press(|st: &mut AppState| st.dispatch_sync_logs())
                                .build(k),
                        ),
                ),
        )
        .child(diag_rows)
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .gap(10.0)
                        .child(
                            text(format!("本地数据文件：{db_path_str}"))
                                .font(t.mono_font(11.0))
                                .color(k.c.text_faint)
                                .wrap()
                                .grow(1.0)
                                .shrink(),
                        )
                        .child(
                            Button::new("打开目录")
                                .icon(&icons::FOLDER_OPEN)
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .on_press(|_: &mut AppState| desktop::open_folder(&data_dir()))
                                .build(k)
                                .key("settings-open-data-dir"),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .gap(10.0)
                        .child(
                            text(format!("运行日志文件：{log_path_str}"))
                                .font(t.mono_font(11.0))
                                .color(k.c.text_faint)
                                .wrap()
                                .grow(1.0)
                                .shrink(),
                        )
                        .child(
                            Button::new("打开日志")
                                .icon(&icons::FOLDER_OPEN)
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .on_press(|_: &mut AppState| desktop::open_folder(&logs_dir()))
                                .build(k)
                                .key("settings-open-log-dir"),
                        ),
                ),
        );

    // 4. About & Version Update Card
    let checking_update = matches!(s.update_state, UpdateUiState::Checking);
    let update_status_row: El = match &s.update_state {
        UpdateUiState::Idle => text(
            "纯本地运行，日志与数据库仅保存在本机；仅在同步 models.dev 价格表或手动检查更新时发起网络请求。",
        )
        .font(t.body_font(11.5))
        .color(k.c.text_faint)
        .wrap()
        .w_full(),
        UpdateUiState::Checking => text("正在检查 GitHub Releases 最新版本...")
            .font(t.body_font(12.0))
            .color(k.c.text_muted),
        UpdateUiState::UpToDate { latest } => text(format!("当前已是最新版本（{latest}）"))
            .font(t.body_font(12.0))
            .color(k.c.text_accent),
        UpdateUiState::Available {
            latest,
            release_url,
            published_at,
        } => {
            let date_note = published_at
                .as_deref()
                .map(|d| format!(" · 发布于 {d}"))
                .unwrap_or_default();
            let dl_url = release_url.clone();
            row()
                .w_full()
                .justify_between()
                .items_center()
                .gap(10.0)
                .pt(8.0)
                .pb(8.0)
                .pl(10.0)
                .pr(10.0)
                .radius(k.radius.md)
                .fill(k.c.bg_accent.alpha(if t.dark { 0.14 } else { 0.10 }))
                .border(1.0, k.c.bg_accent.alpha(0.35))
                .child(
                    text(format!("发现新版本 {latest}{date_note}"))
                        .font(t.title_font(12.5))
                        .color(k.c.text_accent),
                )
                .child(
                    Button::new("前往下载")
                        .icon(&icons::EXTERNAL_LINK)
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Small)
                        .on_press(move |_: &mut AppState| desktop::open_external_url(&dl_url))
                        .build(k)
                        .key("settings-download-update-btn"),
                )
        }
        UpdateUiState::NoReleaseYet => {
            text(format!("GitHub 仓库暂未发布正式 Release（当前版本 v{CURRENT_VERSION}）"))
                .font(t.body_font(12.0))
                .color(k.c.text_muted)
        }
        UpdateUiState::Error(msg) => text(format!("检查更新失败：{msg}"))
            .font(t.body_font(12.0))
            .color(k.c.warning.fg)
            .wrap()
            .w_full(),
    };

    let about_card = panel(t)
        .key("settings-about")
        .gap(12.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    row()
                        .gap(10.0)
                        .items_center()
                        .child(el().size(24.0, 24.0).pixels(desktop::brand_icon_pixels()))
                        .child(
                            text("TokTally")
                                .font(t.title_font(14.5))
                                .color(k.c.text_base),
                        )
                        .child(
                            Badge::new(format!("v{CURRENT_VERSION}"))
                                .variant(BadgeVariant::Accent)
                                .build(k),
                        )
                        .child(Badge::new("MIT").variant(BadgeVariant::Subtle).build(k)),
                )
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .child(
                            Button::new(if checking_update {
                                "检查中..."
                            } else {
                                "检查更新"
                            })
                            .icon(&icons::REFRESH)
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .disabled(checking_update)
                            .on_press(|st: &mut AppState| st.dispatch_check_updates())
                            .build(k)
                            .key("settings-check-update-btn"),
                        )
                        .child(
                            Button::new("GitHub")
                                .icon(&icons::EXTERNAL_LINK)
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .on_press(|_: &mut AppState| {
                                    desktop::open_external_url(GITHUB_REPO_URL)
                                })
                                .build(k)
                                .key("settings-github-btn"),
                        ),
                ),
        )
        .child(update_status_row);

    col()
        .key("settings-root")
        .w_full()
        .gap(14.0)
        .child(appearance_card)
        .child(desktop_card)
        .child(sync_card)
        .child(diag_card)
        .child(about_card)
}
