use std::collections::HashSet;
use std::sync::mpsc::{Sender, SyncSender};

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveTime, TimeZone, Timelike};
use rune::TextEdit;
use rune_kit::{
    CalendarMonth, DateFieldState, DateValue, HourCycle, TimeFieldState, TimeValue, TimeWheelState,
};
use toktally_core::model::{
    AgentBreakdown, AgentKind, AgentScanDiagnostic, AppSettings, DailyUsagePoint, HourlyUsagePoint,
    KpiSummary, ModelBreakdown, ModelFilterEntry, ModelPricingCacheEntry, ModelPricingOverride,
    ObservedModelPricingRow, ProjectRow, ProjectSort, RequestRow, RequestSort, SessionRow,
    SessionSort, SortDir, ThemePreference, UsageFilter,
};
use toktally_core::pricing::models_dev::ModelsDevFetch;
use toktally_core::pricing::query_observed_models_pricing_view_indexed;
use toktally_core::storage::Storage;
use toktally_core::sync::default_agent_diagnostics;

use crate::watcher::FsWatchBatch;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavTab {
    #[default]
    Dashboard,
    Details,
    Pricing,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StartupPhase {
    /// Frame-0 themed backdrop ready; emblem & wordmark mount on the next animated commit.
    SplashIntro,
    /// Brand emblem, tricolor ambient glow, and wordmark visible briefly before dissolving.
    SplashHold,
    /// Splash finished; normal interactive UI active (default for tests, `--snap`, `--minimized`).
    #[default]
    Ready,
}

pub fn today_date_value() -> DateValue {
    let d = Local::now().date_naive();
    DateValue::new(d.year(), d.month() as u8, d.day() as u8)
        .unwrap_or_else(|| DateValue::new(2026, 1, 1).unwrap())
}

pub fn now_time_value() -> TimeValue {
    let t = Local::now().time();
    TimeValue::hm(t.hour() as u8, t.minute() as u8).unwrap_or(TimeValue::MIDNIGHT)
}

fn naive_to_date_value(d: NaiveDate) -> DateValue {
    DateValue::new(d.year(), d.month() as u8, d.day() as u8).unwrap_or_else(today_date_value)
}

fn date_value_to_naive(d: DateValue) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(d.year(), u32::from(d.month()), u32::from(d.day()))
}

fn local_datetime_to_ts_ms(date: DateValue, time: TimeValue, end_of_minute: bool) -> Option<i64> {
    let nd = date_value_to_naive(date)?;
    let nt = if end_of_minute {
        NaiveTime::from_hms_milli_opt(u32::from(time.hour()), u32::from(time.minute()), 59, 999)?
    } else {
        NaiveTime::from_hms_milli_opt(u32::from(time.hour()), u32::from(time.minute()), 0, 0)?
    };
    let ndt = nd.and_time(nt);
    let mapped = Local.from_local_datetime(&ndt);
    let dt = if end_of_minute {
        mapped.latest().or_else(|| mapped.earliest())
    } else {
        mapped.earliest().or_else(|| mapped.latest())
    }?;
    Some(dt.timestamp_millis())
}

pub fn format_date_value(d: DateValue) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())
}

pub fn format_hm(t: TimeValue) -> String {
    format!("{:02}:{:02}", t.hour(), t.minute())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DatePreset {
    Today,
    Last24Hours,
    Last7Days,
    Last14Days,
    Last30Days,
    #[default]
    All,
    Custom {
        start_date: DateValue,
        start_time: TimeValue,
        end_date: DateValue,
        end_time: TimeValue,
        until_now: bool,
    },
}

impl DatePreset {
    pub fn trigger_label(self) -> String {
        match self {
            DatePreset::Today => "当天".to_owned(),
            DatePreset::Last24Hours => "近 24 小时".to_owned(),
            DatePreset::Last7Days => "近 7 天".to_owned(),
            DatePreset::Last14Days => "近 14 天".to_owned(),
            DatePreset::Last30Days => "近 30 天".to_owned(),
            DatePreset::All => "全部时间".to_owned(),
            DatePreset::Custom {
                start_date,
                start_time,
                end_date,
                end_time,
                until_now,
            } => {
                let this_year = Local::now().date_naive().year();
                let s_hm = format_hm(start_time);
                if until_now {
                    return if start_date.year() == this_year {
                        format!(
                            "{:02}-{:02} {s_hm} ~ 此刻",
                            start_date.month(),
                            start_date.day()
                        )
                    } else {
                        format!("{} {s_hm} ~ 此刻", format_date_value(start_date))
                    };
                }
                let e_hm = format_hm(end_time);
                if start_date == end_date {
                    if start_date.year() == this_year {
                        format!(
                            "{:02}-{:02} {s_hm}–{e_hm}",
                            start_date.month(),
                            start_date.day()
                        )
                    } else {
                        format!("{} {s_hm}–{e_hm}", format_date_value(start_date))
                    }
                } else if start_date.year() == this_year && end_date.year() == this_year {
                    format!(
                        "{:02}-{:02} {s_hm} ~ {:02}-{:02} {e_hm}",
                        start_date.month(),
                        start_date.day(),
                        end_date.month(),
                        end_date.day()
                    )
                } else {
                    format!(
                        "{} {s_hm} ~ {} {e_hm}",
                        format_date_value(start_date),
                        format_date_value(end_date)
                    )
                }
            }
        }
    }

    pub fn is_filtered(self) -> bool {
        !matches!(self, DatePreset::All)
    }

    /// Returns `(start_date, end_date, start_ts_ms, end_ts_ms)` for SQLite filtering.
    pub fn filter_bounds(self) -> (Option<String>, Option<String>, Option<i64>, Option<i64>) {
        let today = Local::now().date_naive();
        let end = today.format("%Y-%m-%d").to_string();
        match self {
            DatePreset::Today => (Some(end.clone()), Some(end), None, None),
            DatePreset::Last24Hours => {
                let now_ms = chrono::Utc::now().timestamp_millis();
                (None, None, Some(now_ms - 86_400_000), Some(now_ms))
            }
            DatePreset::Last7Days => {
                let start = (today - Duration::days(6)).format("%Y-%m-%d").to_string();
                (Some(start), Some(end), None, None)
            }
            DatePreset::Last14Days => {
                let start = (today - Duration::days(13)).format("%Y-%m-%d").to_string();
                (Some(start), Some(end), None, None)
            }
            DatePreset::Last30Days => {
                let start = (today - Duration::days(29)).format("%Y-%m-%d").to_string();
                (Some(start), Some(end), None, None)
            }
            DatePreset::All => (None, None, None, None),
            DatePreset::Custom {
                start_date,
                start_time,
                end_date,
                end_time,
                until_now,
            } => {
                let start_ts = local_datetime_to_ts_ms(start_date, start_time, false);
                let end_ts = if until_now {
                    None
                } else {
                    local_datetime_to_ts_ms(end_date, end_time, true)
                };
                (None, None, start_ts, end_ts)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DatePopupField {
    #[default]
    Start,
    End,
}

pub struct DateFilterPopupState {
    pub open: bool,
    pub active_field: DatePopupField,
    pub view_month: CalendarMonth,
    pub start_date: DateFieldState,
    pub start_time: TimeFieldState,
    pub end_date: DateFieldState,
    pub end_time: TimeFieldState,
    pub time_picker_for: Option<DatePopupField>,
    pub time_wheel: TimeWheelState,
    pub until_now: bool,
    pub error_msg: Option<String>,
}

impl Default for DateFilterPopupState {
    fn default() -> Self {
        let today = today_date_value();
        Self {
            open: false,
            active_field: DatePopupField::Start,
            view_month: CalendarMonth::from_date(today),
            start_date: DateFieldState::new(Some(today)),
            start_time: TimeFieldState::new(TimeValue::hm(0, 0)),
            end_date: DateFieldState::new(Some(today)),
            end_time: TimeFieldState::new(TimeValue::hm(23, 59)),
            time_picker_for: None,
            time_wheel: TimeWheelState::new(TimeValue::MIDNIGHT),
            until_now: false,
            error_msg: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChartMetric {
    #[default]
    Tokens,
    Cost,
    Requests,
}

impl ChartMetric {
    pub const LABELS: [&'static str; 3] = ["Token", "费用", "请求"];

    pub fn index(self) -> usize {
        match self {
            ChartMetric::Tokens => 0,
            ChartMetric::Cost => 1,
            ChartMetric::Requests => 2,
        }
    }

    pub fn from_index(i: usize) -> Self {
        match i {
            1 => ChartMetric::Cost,
            2 => ChartMetric::Requests,
            _ => ChartMetric::Tokens,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModelRankSortCol {
    #[default]
    Tokens,
    ReleaseDate,
    Cost,
    Requests,
    Speed,
    Ttft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelRankSort {
    pub col: ModelRankSortCol,
    pub dir: SortDir,
}

impl Default for ModelRankSort {
    fn default() -> Self {
        Self {
            col: ModelRankSortCol::Tokens,
            dir: SortDir::Desc,
        }
    }
}

impl ModelRankSort {
    pub fn toggle(&mut self, col: ModelRankSortCol) {
        if self.col == col {
            self.dir = self.dir.flip();
        } else {
            self.col = col;
            // Lower P50 TTFT is faster, so clicking TTFT first sorts ascending; others default descending.
            self.dir = if col == ModelRankSortCol::Ttft {
                SortDir::Asc
            } else {
                SortDir::Desc
            };
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DetailMode {
    #[default]
    Requests,
    Sessions,
    Projects,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DaySelection {
    /// Initial default: auto-select the most recent active day in the heatmap.
    #[default]
    Auto,
    /// User clicked a specific date cell in the heatmap.
    Pinned(String),
    /// User explicitly dismissed the day drill-down drawer; keep closed across refreshes.
    Dismissed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PricingFetchTrigger {
    Startup,
    Periodic,
    Manual,
}

#[derive(Debug, Clone)]
pub struct QueryParams {
    pub date_preset: DatePreset,
    pub agent_filter: Option<AgentKind>,
    pub model_filter: Option<String>,
    pub search: Option<String>,
    pub day_selection: DaySelection,
    pub detail_mode: DetailMode,
    pub request_sort: RequestSort,
    pub session_sort: SessionSort,
    pub project_sort: ProjectSort,
    pub detail_page: usize,
    pub detail_page_size: usize,
    pub pricing_catalog_search: String,
}

impl QueryParams {
    pub fn default_with_page_size(page_size: usize) -> Self {
        Self {
            date_preset: DatePreset::All,
            agent_filter: None,
            model_filter: None,
            search: None,
            day_selection: DaySelection::Auto,
            detail_mode: DetailMode::default(),
            request_sort: RequestSort::default(),
            session_sort: SessionSort::default(),
            project_sort: ProjectSort::default(),
            detail_page: 0,
            detail_page_size: page_size.max(1),
            pricing_catalog_search: String::new(),
        }
    }

    /// Resolves fresh `(detail_filter, dashboard_filter, heatmap_filter)` relative to the current
    /// local/UTC clock so relative date presets and the 365-day heatmap never go stale across time.
    pub fn resolve_filters(&self) -> (UsageFilter, UsageFilter, UsageFilter) {
        let (start_date, end_date, start_ts_ms, end_ts_ms) = self.date_preset.filter_bounds();
        let detail_filter = UsageFilter {
            start_date,
            end_date,
            start_ts_ms,
            end_ts_ms,
            agent: self.agent_filter,
            model: self.model_filter.clone(),
            search: self.search.clone(),
        };
        let dashboard_filter = UsageFilter {
            search: None,
            ..detail_filter.clone()
        };

        let today = Local::now().date_naive();
        // Match the 53-week (371-cell) heatmap grid rendered in `charts/heatmap.rs`.
        let hm_start = (today - Duration::days(370)).format("%Y-%m-%d").to_string();
        let hm_end = today.format("%Y-%m-%d").to_string();
        let heatmap_filter = UsageFilter {
            start_date: Some(hm_start),
            end_date: Some(hm_end),
            start_ts_ms: None,
            end_ts_ms: None,
            agent: self.agent_filter,
            model: self.model_filter.clone(),
            search: None,
        };
        (detail_filter, dashboard_filter, heatmap_filter)
    }
}

#[derive(Debug, Clone, Default)]
pub struct UiSnapshot {
    pub kpi: KpiSummary,
    /// Unfiltered total number of usage_events stored in the local database (used by Full Reprice modal).
    pub total_db_requests: u64,
    pub daily_trend: Vec<DailyUsagePoint>,
    pub heatmap_days: Vec<DailyUsagePoint>,
    pub selected_day: Option<String>,
    pub selected_day_kpi: Option<KpiSummary>,
    pub selected_day_hourly: Vec<HourlyUsagePoint>,
    pub agents: Vec<AgentBreakdown>,
    pub models: Vec<ModelBreakdown>,
    pub all_models: Vec<ModelFilterEntry>,
    pub sessions: Vec<SessionRow>,
    pub sessions_total: usize,
    pub projects: Vec<ProjectRow>,
    pub projects_total: usize,
    pub requests: Vec<RequestRow>,
    pub requests_total: usize,
    pub detail_page: usize,
    pub observed_pricing: Vec<ObservedModelPricingRow>,
    pub catalog_matches: Vec<ModelPricingCacheEntry>,
    pub pricing_cache_count: usize,
    pub diagnostics: Vec<AgentScanDiagnostic>,
    pub settings: AppSettings,
}

#[derive(Debug)]
pub enum WorkerCmd {
    /// Surgical refresh for heatmap/trend day drill-down (only 2 single-day SQL queries, <1 ms).
    SelectDay {
        selection: DaySelection,
        qp: QueryParams,
    },
    /// Refresh only the Details table (sessions or requests page/sort/search).
    RefreshDetails(QueryParams),
    /// Refresh only the Pricing catalog search results via SQLite index.
    SearchCatalog(String),
    /// Refresh analytics affected by date/agent/model filter changes (skips pricing & diagnostics).
    RefreshFilter {
        qp: QueryParams,
        refresh_heatmap: bool,
        include_details: bool,
    },
    SyncLogsNow(QueryParams),
    /// Clears all file ingest cursors and re-parses local logs from scratch while preserving history of deleted files.
    ResetAndRescan(QueryParams),
    SyncPricingNow {
        force: bool,
        query: QueryParams,
    },
    /// Background HTTP pricing fetch completed off-worker; Worker commits to SQLite without blocking UI queries.
    PricingFetched {
        trigger: PricingFetchTrigger,
        result: std::result::Result<ModelsDevFetch, String>,
        query: Option<QueryParams>,
    },
    SaveOverride {
        ov: ModelPricingOverride,
        query: QueryParams,
    },
    DeleteOverride {
        model_pattern: String,
        query: QueryParams,
    },
    RepriceModel {
        model_normalized: String,
        query: QueryParams,
    },
    RepriceAll {
        query: QueryParams,
    },
    SaveSettings {
        settings: AppSettings,
        query: QueryParams,
    },
    /// Manual user-triggered GitHub Releases latest version check.
    CheckForUpdates,
    /// Filesystem notification batch pushed from the `notify` watcher callback.
    FsChanged(FsWatchBatch),
    /// Graceful application teardown: drain in-flight writes, stop watcher, checkpoint WAL, and ack.
    Shutdown(Option<SyncSender<()>>),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateUiState {
    #[default]
    Idle,
    Checking,
    UpToDate {
        latest: String,
    },
    Available {
        latest: String,
        release_url: String,
        published_at: Option<String>,
    },
    NoReleaseYet,
    Error(String),
}

pub const DEFAULT_DETAIL_PAGE_SIZE: usize = 20;
pub const DETAIL_PAGE_SIZE_OPTIONS: [usize; 4] = [20, 30, 50, 100];

/// Chooses the smallest page-size preset (`20 / 30 / 50 / 100`) that fills the Details table
/// viewport cleanly at the given logical window height (already DPI-scaled), preventing empty
/// dead space on maximized / high-resolution displays.
pub fn recommended_detail_page_size(logical_window_h: f32) -> usize {
    const FIXED_CHROME_H: f32 = 224.0;
    const MIN_ROW_PITCH: f32 = 35.0;
    let avail_h = (logical_window_h - FIXED_CHROME_H).max(0.0);
    let min_rows = (avail_h / MIN_ROW_PITCH).ceil() as usize;
    DETAIL_PAGE_SIZE_OPTIONS
        .iter()
        .copied()
        .find(|&opt| opt >= min_rows)
        .unwrap_or(*DETAIL_PAGE_SIZE_OPTIONS.last().unwrap())
}

pub struct PricingEditorState {
    pub open: bool,
    pub model_pattern: String,
    pub has_catalog_match: bool,
    pub alias_edit: TextEdit,
    pub input_edit: TextEdit,
    pub output_edit: TextEdit,
    pub cache_read_edit: TextEdit,
    pub cache_write_5m_edit: TextEdit,
    pub cache_write_1h_edit: TextEdit,
    pub input_placeholder: String,
    pub output_placeholder: String,
    pub cache_read_placeholder: String,
    pub cache_write_5m_placeholder: String,
    pub cache_write_1h_placeholder: String,
    pub error_msg: Option<String>,
}

impl Default for PricingEditorState {
    fn default() -> Self {
        Self {
            open: false,
            model_pattern: String::new(),
            has_catalog_match: false,
            alias_edit: TextEdit::new(""),
            input_edit: TextEdit::new(""),
            output_edit: TextEdit::new(""),
            cache_read_edit: TextEdit::new(""),
            cache_write_5m_edit: TextEdit::new(""),
            cache_write_1h_edit: TextEdit::new(""),
            input_placeholder: "例如 4.0".to_owned(),
            output_placeholder: "例如 20.0".to_owned(),
            cache_read_placeholder: "例如 0.2".to_owned(),
            cache_write_5m_placeholder: "例如 5.0".to_owned(),
            cache_write_1h_placeholder: "默认 2×输入".to_owned(),
            error_msg: None,
        }
    }
}

pub struct AppState {
    pub nav: NavTab,
    pub date_preset: DatePreset,
    pub date_popup: DateFilterPopupState,
    pub agent_filter: Option<AgentKind>,
    pub model_filter: Option<String>,
    pub model_select_open: bool,

    pub chart_metric: ChartMetric,
    pub model_rank_sort: ModelRankSort,
    pub model_rank_expanded: bool,
    pub day_selection: DaySelection,
    pub hovered_heatmap_day: Option<String>,
    pub hovered_trend_idx: Option<usize>,
    pub hovered_hour_idx: Option<usize>,

    pub detail_mode: DetailMode,
    pub request_sort: RequestSort,
    pub session_sort: SessionSort,
    pub project_sort: ProjectSort,
    pub detail_page: usize,
    pub detail_page_size: usize,
    pub detail_page_size_manual: bool,
    pub page_size_select_open: bool,
    pub detail_search_edit: TextEdit,

    pub pricing_catalog_search_edit: TextEdit,
    pub pricing_editor: PricingEditorState,
    pub confirm_reprice_all: bool,

    pub snapshot: UiSnapshot,
    pub syncing_logs: bool,
    pub syncing_pricing: bool,
    pub live_watch_active: bool,
    pub highlighted_request_ids: HashSet<i64>,
    pub status_banner: Option<String>,
    pub last_log_sync_ms: Option<i64>,
    pub force_theme: Option<ThemePreference>,
    pub last_window_placement: Option<rune::WindowPlacement>,
    pub tray_available: bool,
    pub update_state: UpdateUiState,
    pub startup_phase: StartupPhase,
    pub startup_reveal: bool,

    pub worker_tx: Option<Sender<WorkerCmd>>,
}

impl AppState {
    pub fn init(worker_tx: Option<Sender<WorkerCmd>>) -> Self {
        let mut state = Self {
            nav: NavTab::Dashboard,
            date_preset: DatePreset::All,
            date_popup: DateFilterPopupState::default(),
            agent_filter: None,
            model_filter: None,
            model_select_open: false,
            chart_metric: ChartMetric::Tokens,
            model_rank_sort: ModelRankSort::default(),
            model_rank_expanded: false,
            day_selection: DaySelection::Auto,
            hovered_heatmap_day: None,
            hovered_trend_idx: None,
            hovered_hour_idx: None,
            detail_mode: DetailMode::Requests,
            request_sort: RequestSort::default(),
            session_sort: SessionSort::default(),
            project_sort: ProjectSort::default(),
            detail_page: 0,
            detail_page_size: DEFAULT_DETAIL_PAGE_SIZE,
            detail_page_size_manual: false,
            page_size_select_open: false,
            detail_search_edit: TextEdit::new(""),
            pricing_catalog_search_edit: TextEdit::new(""),
            pricing_editor: PricingEditorState::default(),
            confirm_reprice_all: false,
            snapshot: UiSnapshot::default(),
            syncing_logs: false,
            syncing_pricing: false,
            live_watch_active: false,
            highlighted_request_ids: HashSet::new(),
            status_banner: None,
            last_log_sync_ms: None,
            force_theme: None,
            last_window_placement: None,
            tray_available: false,
            update_state: UpdateUiState::Idle,
            startup_phase: StartupPhase::Ready,
            startup_reveal: false,
            worker_tx,
        };

        // Load initial cached snapshot synchronously from local SQLite (~10ms)
        // so Frame 1 and headless `--snap` scenes immediately show real data.
        if let Ok(storage) = Storage::open_default() {
            let qp = state.current_query_params();
            if let Ok(snap) = build_snapshot(&storage, &qp) {
                state.snapshot = snap;
            }
        }
        state
    }

    pub fn effective_theme_pref(&self) -> ThemePreference {
        self.force_theme.unwrap_or(self.snapshot.settings.theme)
    }

    /// Dismisses the cold-start splash overlay and triggers the one-time Dashboard card reveal.
    pub fn dismiss_startup_splash(&mut self) {
        if self.startup_phase != StartupPhase::Ready {
            self.startup_phase = StartupPhase::Ready;
            self.startup_reveal = true;
        }
    }

    pub fn current_query_params(&self) -> QueryParams {
        let search_txt = self.detail_search_edit.text.trim().to_owned();
        QueryParams {
            date_preset: self.date_preset,
            agent_filter: self.agent_filter,
            model_filter: self.model_filter.clone(),
            search: if search_txt.is_empty() {
                None
            } else {
                Some(search_txt)
            },
            day_selection: self.day_selection.clone(),
            detail_mode: self.detail_mode,
            request_sort: self.request_sort,
            session_sort: self.session_sort,
            project_sort: self.project_sort,
            detail_page: self.detail_page,
            detail_page_size: self.detail_page_size,
            pricing_catalog_search: self.pricing_catalog_search_edit.text.trim().to_owned(),
        }
    }

    pub fn open_date_popup(&mut self) {
        let today_naive = Local::now().date_naive();
        let today = naive_to_date_value(today_naive);
        let now_t = now_time_value();
        let (start_d, start_t, end_d, end_t, until_now) = match self.date_preset {
            DatePreset::Today => (
                today,
                TimeValue::hm(0, 0),
                today,
                TimeValue::hm(23, 59),
                false,
            ),
            DatePreset::Last24Hours => (
                naive_to_date_value(today_naive - Duration::days(1)),
                Some(now_t),
                today,
                Some(now_t),
                false,
            ),
            DatePreset::Last7Days => (
                naive_to_date_value(today_naive - Duration::days(6)),
                TimeValue::hm(0, 0),
                today,
                TimeValue::hm(23, 59),
                false,
            ),
            DatePreset::Last14Days => (
                naive_to_date_value(today_naive - Duration::days(13)),
                TimeValue::hm(0, 0),
                today,
                TimeValue::hm(23, 59),
                false,
            ),
            DatePreset::Last30Days | DatePreset::All => (
                naive_to_date_value(today_naive - Duration::days(29)),
                TimeValue::hm(0, 0),
                today,
                TimeValue::hm(23, 59),
                false,
            ),
            DatePreset::Custom {
                start_date,
                start_time,
                end_date,
                end_time,
                until_now,
            } => (
                start_date,
                Some(start_time),
                if until_now { today } else { end_date },
                Some(end_time),
                until_now,
            ),
        };
        self.date_popup.active_field = DatePopupField::Start;
        self.date_popup.view_month = CalendarMonth::from_date(start_d);
        self.date_popup.start_date.set_value(Some(start_d));
        self.date_popup.start_time.set_value(start_t);
        self.date_popup.end_date.set_value(Some(end_d));
        self.date_popup.end_time.set_value(end_t);
        self.date_popup.time_picker_for = None;
        self.date_popup.until_now = until_now;
        self.date_popup.error_msg = None;
        self.date_popup.open = true;
        self.model_select_open = false;
        self.page_size_select_open = false;
    }

    pub fn close_date_popup(&mut self) {
        self.date_popup.open = false;
        self.date_popup.time_picker_for = None;
    }

    pub fn toggle_date_popup(&mut self) {
        if self.date_popup.open {
            self.close_date_popup();
        } else {
            self.open_date_popup();
        }
    }

    pub fn select_date_preset(&mut self, preset: DatePreset) {
        self.date_preset = preset;
        self.date_popup.open = false;
        self.date_popup.time_picker_for = None;
        self.date_popup.error_msg = None;
        self.detail_page = 0;
        self.dispatch_refresh_filter(false);
    }

    pub fn select_agent_filter(&mut self, agent: Option<AgentKind>) {
        self.agent_filter = agent;
        if let Some(ref selected_model) = self.model_filter {
            let still_valid = self
                .snapshot
                .all_models
                .iter()
                .any(|m| m.model_normalized == *selected_model && m.matches_agent(agent));
            if !still_valid {
                self.model_filter = None;
            }
        }
        self.detail_page = 0;
        self.dispatch_refresh_filter(true);
    }

    pub fn toggle_date_popup_time_picker(&mut self, field: DatePopupField) {
        if field == DatePopupField::End && self.date_popup.until_now {
            return;
        }
        if self.date_popup.time_picker_for == Some(field) {
            self.date_popup.time_picker_for = None;
            return;
        }
        self.focus_date_popup_field(field);
        let cur = match field {
            DatePopupField::Start => self
                .date_popup
                .start_time
                .value()
                .unwrap_or_else(|| TimeValue::hm(0, 0).unwrap()),
            DatePopupField::End => self
                .date_popup
                .end_time
                .value()
                .unwrap_or_else(|| TimeValue::hm(23, 59).unwrap()),
        };
        self.date_popup
            .time_wheel
            .set_value(cur, HourCycle::H24, 1, false);
        self.date_popup.time_picker_for = Some(field);
    }

    pub fn on_date_popup_time_wheel_change(&mut self, tv: TimeValue) {
        self.date_popup.error_msg = None;
        match self.date_popup.time_picker_for {
            Some(DatePopupField::Start) => {
                self.date_popup.start_time.set_value(Some(tv));
            }
            Some(DatePopupField::End) => {
                self.date_popup.end_time.set_value(Some(tv));
            }
            None => {}
        }
    }

    pub fn set_date_popup_wheel_quick_time(&mut self, tv: TimeValue) {
        self.date_popup
            .time_wheel
            .set_value(tv, HourCycle::H24, 1, false);
        self.on_date_popup_time_wheel_change(tv);
    }

    pub fn focus_date_popup_field(&mut self, field: DatePopupField) {
        if field == DatePopupField::End && self.date_popup.until_now {
            self.date_popup.active_field = DatePopupField::Start;
            return;
        }
        self.date_popup.active_field = field;
        let target_date = match field {
            DatePopupField::Start => self.date_popup.start_date.value(),
            DatePopupField::End => self.date_popup.end_date.value(),
        };
        if let Some(d) = target_date {
            self.date_popup.view_month = CalendarMonth::from_date(d);
        }
    }

    pub fn step_date_popup_month(&mut self, delta: i32) {
        let max_month = CalendarMonth::from_date(today_date_value());
        if let Some(next) = self.date_popup.view_month.add_months(delta)
            && next <= max_month
        {
            self.date_popup.view_month = next;
        }
    }

    pub fn pick_date_popup_day(&mut self, date: DateValue) {
        let today = today_date_value();
        if date > today {
            return;
        }
        self.date_popup.error_msg = None;
        if self.date_popup.active_field == DatePopupField::Start || self.date_popup.until_now {
            self.date_popup.start_date.set_value(Some(date));
            if !self.date_popup.until_now
                && let Some(end_d) = self.date_popup.end_date.value()
                && end_d < date
            {
                self.date_popup.end_date.set_value(Some(date));
            }
        } else {
            self.date_popup.end_date.set_value(Some(date));
            if let Some(start_d) = self.date_popup.start_date.value()
                && start_d > date
            {
                self.date_popup.start_date.set_value(Some(date));
            }
        }
        self.date_popup.view_month = CalendarMonth::from_date(date);
    }

    pub fn on_date_popup_field_change(&mut self, field: DatePopupField, date: Option<DateValue>) {
        self.date_popup.error_msg = None;
        if let Some(d) = date {
            self.date_popup.view_month = CalendarMonth::from_date(d);
            if field == DatePopupField::Start && !self.date_popup.until_now {
                if let Some(end_d) = self.date_popup.end_date.value()
                    && end_d < d
                {
                    self.date_popup.end_date.set_value(Some(d));
                }
            } else if field == DatePopupField::End
                && let Some(start_d) = self.date_popup.start_date.value()
                && start_d > d
            {
                self.date_popup.start_date.set_value(Some(d));
            }
        }
    }

    pub fn toggle_date_popup_until_now(&mut self) {
        self.date_popup.until_now = !self.date_popup.until_now;
        self.date_popup.error_msg = None;
        if self.date_popup.until_now {
            let today = today_date_value();
            self.date_popup.active_field = DatePopupField::Start;
            self.date_popup.end_date.set_value(Some(today));
            if self.date_popup.time_picker_for == Some(DatePopupField::End) {
                self.date_popup.time_picker_for = None;
            }
        }
    }

    pub fn apply_custom_date_popup(&mut self) {
        let today = today_date_value();
        let Some(start_date) = self.date_popup.start_date.value() else {
            self.date_popup.error_msg = Some("请填写有效的开始日期".to_owned());
            return;
        };
        let start_time = self
            .date_popup
            .start_time
            .value()
            .unwrap_or_else(|| TimeValue::hm(0, 0).unwrap());

        if self.date_popup.until_now {
            let end_time = self
                .date_popup
                .end_time
                .value()
                .unwrap_or_else(|| TimeValue::hm(23, 59).unwrap());
            self.date_preset = DatePreset::Custom {
                start_date: start_date.min(today),
                start_time,
                end_date: today,
                end_time,
                until_now: true,
            };
            self.date_popup.open = false;
            self.date_popup.time_picker_for = None;
            self.date_popup.error_msg = None;
            self.detail_page = 0;
            self.dispatch_refresh_filter(false);
            return;
        }

        let Some(end_date) = self.date_popup.end_date.value() else {
            self.date_popup.error_msg = Some("请填写有效的结束日期".to_owned());
            return;
        };
        let end_time = self
            .date_popup
            .end_time
            .value()
            .unwrap_or_else(|| TimeValue::hm(23, 59).unwrap());

        if end_date < start_date || (end_date == start_date && end_time < start_time) {
            self.date_popup.error_msg = Some("结束时间不能早于开始时间".to_owned());
            return;
        }

        self.date_preset = DatePreset::Custom {
            start_date,
            start_time,
            end_date,
            end_time,
            until_now: false,
        };
        self.date_popup.open = false;
        self.date_popup.time_picker_for = None;
        self.date_popup.error_msg = None;
        self.detail_page = 0;
        self.dispatch_refresh_filter(false);
    }

    pub fn dispatch_refresh_filter(&self, refresh_heatmap: bool) {
        if let Some(ref tx) = self.worker_tx {
            let _ = tx.send(WorkerCmd::RefreshFilter {
                qp: self.current_query_params(),
                refresh_heatmap,
                include_details: self.nav == NavTab::Details,
            });
        }
    }

    pub fn dispatch_refresh_details(&self) {
        if let Some(ref tx) = self.worker_tx {
            let _ = tx.send(WorkerCmd::RefreshDetails(self.current_query_params()));
        }
    }

    /// Drills down from a project row straight into 「会话」 filtered to that project.
    pub fn drill_into_project_sessions(&mut self, project_name: &str) {
        self.detail_mode = DetailMode::Sessions;
        self.detail_search_edit = TextEdit::new(project_name);
        self.detail_page = 0;
        self.page_size_select_open = false;
        self.dispatch_refresh_details();
    }

    pub fn dispatch_search_catalog(&self) {
        if let Some(ref tx) = self.worker_tx {
            let _ = tx.send(WorkerCmd::SearchCatalog(
                self.pricing_catalog_search_edit.text.trim().to_owned(),
            ));
        }
    }

    pub fn dispatch_sync_logs(&mut self) {
        if self.syncing_logs {
            return;
        }
        self.syncing_logs = true;
        self.status_banner = Some("正在扫描本机日志...".to_owned());
        if let Some(ref tx) = self.worker_tx
            && tx
                .send(WorkerCmd::SyncLogsNow(self.current_query_params()))
                .is_err()
        {
            self.syncing_logs = false;
            self.status_banner = Some("后台工作线程已停止，无法同步日志，请重启应用".to_owned());
        }
    }

    pub fn dispatch_reset_and_rescan(&mut self) {
        if self.syncing_logs {
            return;
        }
        self.syncing_logs = true;
        self.status_banner = Some("正在清空游标并重建索引...".to_owned());
        if let Some(ref tx) = self.worker_tx
            && tx
                .send(WorkerCmd::ResetAndRescan(self.current_query_params()))
                .is_err()
        {
            self.syncing_logs = false;
            self.status_banner = Some("后台工作线程已停止，无法重建索引，请重启应用".to_owned());
        }
    }

    pub fn dispatch_sync_pricing(&mut self, force: bool) {
        if self.syncing_pricing {
            return;
        }
        self.syncing_pricing = true;
        self.status_banner = Some("正在同步模型价格...".to_owned());
        if let Some(ref tx) = self.worker_tx
            && tx
                .send(WorkerCmd::SyncPricingNow {
                    force,
                    query: self.current_query_params(),
                })
                .is_err()
        {
            self.syncing_pricing = false;
            self.status_banner = Some("后台工作线程已停止，无法同步价格，请重启应用".to_owned());
        }
    }

    pub fn dispatch_check_updates(&mut self) {
        if matches!(self.update_state, UpdateUiState::Checking) {
            return;
        }
        self.update_state = UpdateUiState::Checking;
        if let Some(ref tx) = self.worker_tx
            && tx.send(WorkerCmd::CheckForUpdates).is_err()
        {
            self.update_state =
                UpdateUiState::Error("后台工作线程已停止，请重启应用后重试".to_owned());
        }
    }

    pub fn select_day(&mut self, date: Option<String>) {
        self.hovered_hour_idx = None;
        match date {
            Some(d) => {
                self.day_selection = DaySelection::Pinned(d.clone());
                self.snapshot.selected_day = Some(d);
            }
            None => {
                self.day_selection = DaySelection::Dismissed;
                self.snapshot.selected_day = None;
                self.snapshot.selected_day_kpi = None;
                self.snapshot.selected_day_hourly.clear();
            }
        }
        if let Some(ref tx) = self.worker_tx {
            let qp = self.current_query_params();
            let _ = tx.send(WorkerCmd::SelectDay {
                selection: self.day_selection.clone(),
                qp,
            });
        }
    }

    pub fn open_pricing_editor(&mut self, row: &ObservedModelPricingRow) {
        let fmt_rate_exact = |x: f64| {
            let s = format!("{x:.6}");
            let trimmed = s.trim_end_matches('0').trim_end_matches('.');
            if trimmed == "-0" || trimmed.is_empty() {
                "0".to_owned()
            } else {
                trimmed.to_owned()
            }
        };
        let fmt_override = |v: Option<f64>| v.map(fmt_rate_exact).unwrap_or_default();
        let fmt_hint = |v: Option<f64>, fallback: &str| match v {
            Some(x) => format!("当前 ${}（留空沿用）", fmt_rate_exact(x)),
            None => fallback.to_owned(),
        };

        let ov = row.override_entry.as_ref();
        self.pricing_editor = PricingEditorState {
            open: true,
            model_pattern: row.model_normalized.clone(),
            has_catalog_match: row.has_catalog_match,
            alias_edit: TextEdit::new(
                ov.and_then(|o| o.alias_to_model_key.as_deref())
                    .or(row.alias_to_model_key.as_deref())
                    .unwrap_or(""),
            ),
            input_edit: TextEdit::new(fmt_override(ov.and_then(|o| o.input_per_m))),
            output_edit: TextEdit::new(fmt_override(ov.and_then(|o| o.output_per_m))),
            cache_read_edit: TextEdit::new(fmt_override(ov.and_then(|o| o.cache_read_per_m))),
            cache_write_5m_edit: TextEdit::new(fmt_override(
                ov.and_then(|o| o.cache_write_5m_per_m),
            )),
            cache_write_1h_edit: TextEdit::new(fmt_override(
                ov.and_then(|o| o.cache_write_1h_per_m),
            )),
            input_placeholder: fmt_hint(row.effective_input_per_m, "例如 4.0"),
            output_placeholder: fmt_hint(row.effective_output_per_m, "例如 20.0"),
            cache_read_placeholder: fmt_hint(row.effective_cache_read_per_m, "例如 0.2"),
            cache_write_5m_placeholder: fmt_hint(row.effective_cache_write_5m_per_m, "例如 5.0"),
            cache_write_1h_placeholder: fmt_hint(row.effective_cache_write_1h_per_m, "默认 2×输入"),
            error_msg: None,
        };
    }

    pub fn submit_pricing_editor(&mut self) {
        let parse_opt = |txt: &str, label: &str| -> Result<Option<f64>, String> {
            let t = txt.trim();
            if t.is_empty() {
                return Ok(None);
            }
            match t.parse::<f64>() {
                Ok(v) if v.is_finite() && v >= 0.0 => Ok(Some(v)),
                _ => Err(format!("{label} 必须是非负数字")),
            }
        };

        let input_per_m = match parse_opt(&self.pricing_editor.input_edit.text, "输入单价") {
            Ok(v) => v,
            Err(e) => {
                self.pricing_editor.error_msg = Some(e);
                return;
            }
        };
        let output_per_m = match parse_opt(&self.pricing_editor.output_edit.text, "输出单价") {
            Ok(v) => v,
            Err(e) => {
                self.pricing_editor.error_msg = Some(e);
                return;
            }
        };
        let cache_read_per_m =
            match parse_opt(&self.pricing_editor.cache_read_edit.text, "缓存读取单价") {
                Ok(v) => v,
                Err(e) => {
                    self.pricing_editor.error_msg = Some(e);
                    return;
                }
            };
        let cache_write_5m_per_m = match parse_opt(
            &self.pricing_editor.cache_write_5m_edit.text,
            "5m 缓存写入单价",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.pricing_editor.error_msg = Some(e);
                return;
            }
        };
        let cache_write_1h_per_m = match parse_opt(
            &self.pricing_editor.cache_write_1h_edit.text,
            "1h 缓存写入单价",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.pricing_editor.error_msg = Some(e);
                return;
            }
        };

        let alias_raw = self.pricing_editor.alias_edit.text.trim().to_owned();
        let alias_to_model_key = if alias_raw.is_empty() {
            None
        } else {
            Some(alias_raw)
        };

        let has_any_rate = input_per_m.is_some()
            || output_per_m.is_some()
            || cache_read_per_m.is_some()
            || cache_write_5m_per_m.is_some()
            || cache_write_1h_per_m.is_some();

        if alias_to_model_key.is_none() && !has_any_rate {
            self.pricing_editor.error_msg = Some("请填写自定义单价，或填写目录模型别名".to_owned());
            return;
        }
        if alias_to_model_key.is_none()
            && !self.pricing_editor.has_catalog_match
            && (input_per_m.is_none() || output_per_m.is_none())
        {
            self.pricing_editor.error_msg = Some(
                "该模型无目录基础价，未填别名时请同时填写输入和输出单价（免费模型可填 0）"
                    .to_owned(),
            );
            return;
        }

        let ov = ModelPricingOverride {
            model_pattern: self.pricing_editor.model_pattern.clone(),
            alias_to_model_key,
            input_per_m,
            output_per_m,
            cache_read_per_m,
            cache_write_5m_per_m,
            cache_write_1h_per_m,
            locked_from_sync: true,
            updated_at_ms: chrono::Utc::now().timestamp_millis(),
        };

        self.pricing_editor.open = false;
        self.pricing_editor.error_msg = None;
        self.status_banner = Some(format!("正在保存 {} 的定价配置...", ov.model_pattern));
        if let Some(ref tx) = self.worker_tx
            && tx
                .send(WorkerCmd::SaveOverride {
                    ov,
                    query: self.current_query_params(),
                })
                .is_err()
        {
            self.pricing_editor.open = true;
            self.pricing_editor.error_msg =
                Some("后台工作线程已停止，未能保存，请重启应用".to_owned());
            self.status_banner = Some("保存定价失败：后台工作线程已停止".to_owned());
        }
    }

    pub fn sync_auto_page_size(&mut self, logical_window_h: f32) -> bool {
        if self.detail_page_size_manual || !logical_window_h.is_finite() || logical_window_h <= 0.0
        {
            return false;
        }
        let ideal = recommended_detail_page_size(logical_window_h);
        if self.detail_page_size == ideal {
            return false;
        }
        let first_visible = self.detail_page.saturating_mul(self.detail_page_size);
        self.detail_page_size = ideal;
        self.detail_page = first_visible / ideal;
        self.dispatch_refresh_details();
        true
    }

    pub fn update_settings(&mut self, settings: AppSettings) {
        self.snapshot.settings = settings.clone();
        if let Some(ref tx) = self.worker_tx {
            let _ = tx.send(WorkerCmd::SaveSettings {
                settings,
                query: self.current_query_params(),
            });
        }
    }
}

pub type ClampedDetailPage = (
    usize,
    Vec<SessionRow>,
    usize,
    Vec<ProjectRow>,
    usize,
    Vec<RequestRow>,
    usize,
);

pub fn query_detail_page_clamped(
    storage: &Storage,
    detail_filter: &UsageFilter,
    qp: &QueryParams,
) -> toktally_core::error::Result<ClampedDetailPage> {
    let page_size = qp.detail_page_size.max(1);
    let offset = qp.detail_page.saturating_mul(page_size);
    match qp.detail_mode {
        DetailMode::Sessions => {
            let (mut rows, tot) =
                storage.query_sessions(detail_filter, qp.session_sort, page_size, offset)?;
            let clamped = if tot == 0 {
                0
            } else {
                qp.detail_page.min((tot - 1) / page_size)
            };
            if clamped != qp.detail_page {
                let (r2, t2) = storage.query_sessions(
                    detail_filter,
                    qp.session_sort,
                    page_size,
                    clamped.saturating_mul(page_size),
                )?;
                rows = r2;
                return Ok((clamped, rows, t2, Vec::new(), 0, Vec::new(), 0));
            }
            Ok((clamped, rows, tot, Vec::new(), 0, Vec::new(), 0))
        }
        DetailMode::Projects => {
            let (mut rows, tot) =
                storage.query_projects(detail_filter, qp.project_sort, page_size, offset)?;
            let clamped = if tot == 0 {
                0
            } else {
                qp.detail_page.min((tot - 1) / page_size)
            };
            if clamped != qp.detail_page {
                let (r2, t2) = storage.query_projects(
                    detail_filter,
                    qp.project_sort,
                    page_size,
                    clamped.saturating_mul(page_size),
                )?;
                rows = r2;
                return Ok((clamped, Vec::new(), 0, rows, t2, Vec::new(), 0));
            }
            Ok((clamped, Vec::new(), 0, rows, tot, Vec::new(), 0))
        }
        DetailMode::Requests => {
            let (mut rows, tot) =
                storage.query_requests(detail_filter, qp.request_sort, page_size, offset)?;
            let clamped = if tot == 0 {
                0
            } else {
                qp.detail_page.min((tot - 1) / page_size)
            };
            if clamped != qp.detail_page {
                let (r2, t2) = storage.query_requests(
                    detail_filter,
                    qp.request_sort,
                    page_size,
                    clamped.saturating_mul(page_size),
                )?;
                rows = r2;
                return Ok((clamped, Vec::new(), 0, Vec::new(), 0, rows, t2));
            }
            Ok((clamped, Vec::new(), 0, Vec::new(), 0, rows, tot))
        }
    }
}

pub fn build_snapshot(
    storage: &Storage,
    qp: &QueryParams,
) -> toktally_core::error::Result<UiSnapshot> {
    let (detail_filter, dashboard_filter, heatmap_filter) = qp.resolve_filters();

    let kpi = storage.query_kpi(&dashboard_filter)?;
    let total_db_requests = storage.query_total_event_count()?;
    let daily_trend = storage.query_daily_usage(&dashboard_filter)?;
    let heatmap_days = storage.query_daily_usage(&heatmap_filter)?;

    // Respect explicit dismissal while defaulting to the most recent active day on initial load.
    let selected_day = match &qp.day_selection {
        DaySelection::Pinned(d) => Some(d.clone()),
        DaySelection::Dismissed => None,
        DaySelection::Auto => heatmap_days.last().map(|d| d.local_date.clone()),
    };

    let (selected_day_kpi, selected_day_hourly) = if let Some(ref day) = selected_day {
        let mut day_f = heatmap_filter.clone();
        day_f.start_date = Some(day.clone());
        day_f.end_date = Some(day.clone());
        let d_kpi = storage.query_kpi(&day_f)?;
        let hourly = storage.query_hourly_usage(day, &heatmap_filter)?;
        (Some(d_kpi), hourly)
    } else {
        (None, Vec::new())
    };

    let agents = storage.query_agent_breakdown(&dashboard_filter)?;
    let models = storage.query_model_breakdown(&dashboard_filter)?;
    let all_models = storage.query_model_filter_entries()?;

    let (detail_page, sessions, sessions_total, projects, projects_total, requests, requests_total) =
        query_detail_page_clamped(storage, &detail_filter, qp)?;

    let observed_pricing = query_observed_models_pricing_view_indexed(storage)?;
    let catalog_limit = if qp.pricing_catalog_search.is_empty() {
        25
    } else {
        40
    };
    let catalog_matches =
        storage.search_pricing_catalog(&qp.pricing_catalog_search, catalog_limit)?;
    let pricing_cache_count = storage.pricing_cache_count()?;
    let diagnostics = default_agent_diagnostics(storage)?;
    let settings = storage.load_settings()?;

    Ok(UiSnapshot {
        kpi,
        total_db_requests,
        daily_trend,
        heatmap_days,
        selected_day,
        selected_day_kpi,
        selected_day_hourly,
        agents,
        models,
        all_models,
        sessions,
        sessions_total,
        projects,
        projects_total,
        requests,
        requests_total,
        detail_page,
        observed_pricing,
        catalog_matches,
        pricing_cache_count,
        diagnostics,
        settings,
    })
}
