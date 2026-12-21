use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    Claude,
    Codex,
    Agy,
}

impl AgentKind {
    pub const ALL: [AgentKind; 3] = [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy];

    pub fn as_str(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Agy => "agy",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude Code",
            AgentKind::Codex => "Codex",
            AgentKind::Agy => "Antigravity",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude",
            AgentKind::Codex => "Codex",
            AgentKind::Agy => "AGY",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" | "claude_code" => Some(AgentKind::Claude),
            "codex" => Some(AgentKind::Codex),
            "agy" | "antigravity" => Some(AgentKind::Agy),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PricingStatus {
    Unpriced,
    ModelsDev,
    Custom,
}

impl PricingStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            PricingStatus::Unpriced => "unpriced",
            PricingStatus::ModelsDev => "models_dev",
            PricingStatus::Custom => "custom",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "models_dev" => PricingStatus::ModelsDev,
            "custom" => PricingStatus::Custom,
            _ => PricingStatus::Unpriced,
        }
    }
}

pub const MIN_STREAM_OUTPUT_TOKENS: u64 = 100;
pub const MIN_ESTIMATED_OUTPUT_TOKENS: u64 = 200;
pub const MIN_TTFT_MS: i64 = 50;
pub const MAX_TTFT_MS: i64 = 120_000;
pub const MAX_VALID_TPS: f64 = 2_000.0;

pub fn sanitize_ttft_ms(ttft_ms: Option<i64>) -> Option<i64> {
    ttft_ms.filter(|&v| (MIN_TTFT_MS..=MAX_TTFT_MS).contains(&v))
}

pub fn compute_output_tps(
    output_tokens: u64,
    duration_ms: Option<i64>,
    speed_estimated: bool,
) -> Option<f64> {
    let dur = duration_ms?;
    let min_tokens = if speed_estimated {
        MIN_ESTIMATED_OUTPUT_TOKENS
    } else {
        MIN_STREAM_OUTPUT_TOKENS
    };
    let min_dur = if speed_estimated { 200 } else { 100 };
    if output_tokens < min_tokens || dur < min_dur {
        return None;
    }
    let tps = (output_tokens as f64) / (dur as f64 / 1000.0);
    if (1.0..=MAX_VALID_TPS).contains(&tps) {
        Some(tps)
    } else {
        None
    }
}

/// Computes end-to-end request wall time in milliseconds across all 3 local log formats:
/// - Antigravity (`agy`): `duration_ms` already stores `ttft + stream`.
/// - Claude / Codex with `speed_estimated = true`: `duration_ms` already stores end-to-end elapsed time.
/// - Claude / Codex with `speed_estimated = false`: `duration_ms` is streaming-only, so total = `ttft + duration`.
pub fn compute_total_duration_ms(
    agent: AgentKind,
    ttft_ms: Option<i64>,
    duration_ms: Option<i64>,
    speed_estimated: bool,
) -> Option<i64> {
    let raw = match agent {
        AgentKind::Agy => duration_ms.or(ttft_ms),
        AgentKind::Claude | AgentKind::Codex => {
            if speed_estimated {
                duration_ms
            } else {
                match (ttft_ms, duration_ms) {
                    (Some(t), Some(d)) => Some(t.saturating_add(d)),
                    (Some(t), None) => Some(t),
                    (None, Some(d)) => Some(d),
                    (None, None) => None,
                }
            }
        }
    }?;
    (raw > 0 && raw <= 600_000).then_some(raw)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedEvent {
    pub agent: AgentKind,
    pub dedup_key: String,
    pub session_id: String,
    pub project_name: Option<String>,
    pub timestamp_ms: i64,
    pub local_date: String,
    pub local_hour: u8,
    pub model_raw: String,
    pub model_normalized: String,
    pub uncached_input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_5m_tokens: u64,
    pub cache_write_1h_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub is_subagent: bool,
    pub source_file: String,
    /// Time to first token in milliseconds (native or streaming-block estimated).
    pub ttft_ms: Option<i64>,
    /// Generation duration window in milliseconds used to compute output tok/s.
    pub duration_ms: Option<i64>,
    /// True when `duration_ms` is a coarse end-to-end estimate (includes TTFT, displayed with `≈`).
    pub speed_estimated: bool,
}

impl ParsedEvent {
    pub fn total_tokens(&self) -> u64 {
        self.uncached_input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_5m_tokens)
            .saturating_add(self.cache_write_1h_tokens)
            .saturating_add(self.output_tokens)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PricedCost {
    pub input_cost_usd: f64,
    pub output_cost_usd: f64,
    pub cache_read_cost_usd: f64,
    pub cache_write_cost_usd: f64,
    pub total_cost_usd: f64,
    pub pricing_status: PricingStatus,
    pub matched_pricing_key: Option<String>,
}

impl PricedCost {
    pub fn unpriced() -> Self {
        Self {
            input_cost_usd: 0.0,
            output_cost_usd: 0.0,
            cache_read_cost_usd: 0.0,
            cache_write_cost_usd: 0.0,
            total_cost_usd: 0.0,
            pricing_status: PricingStatus::Unpriced,
            matched_pricing_key: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct IngestCursor {
    pub file_path: String,
    pub agent: AgentKind,
    pub file_size: u64,
    pub mtime_ns: i64,
    pub byte_offset: u64,
    pub parser_state_json: Option<String>,
    pub content_sig: Option<String>,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone)]
pub struct SessionMetaUpsert {
    pub agent: AgentKind,
    pub session_id: String,
    pub title: Option<String>,
    pub project_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPricingCacheEntry {
    pub model_key: String,
    pub provider_id: String,
    pub model_id: String,
    pub display_name: String,
    pub input_per_m: f64,
    pub output_per_m: f64,
    pub cache_read_per_m: Option<f64>,
    pub cache_write_per_m: Option<f64>,
    pub release_date: Option<String>,
    pub synced_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPricingOverride {
    pub model_pattern: String,
    pub alias_to_model_key: Option<String>,
    pub input_per_m: Option<f64>,
    pub output_per_m: Option<f64>,
    pub cache_read_per_m: Option<f64>,
    pub cache_write_5m_per_m: Option<f64>,
    pub cache_write_1h_per_m: Option<f64>,
    pub locked_from_sync: bool,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    #[default]
    System,
    Dark,
    Light,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    /// Minutes between automatic incremental log refreshes (0 = disabled).
    pub log_refresh_interval_mins: u32,
    /// Hours between automatic models.dev pricing syncs (0 = disabled).
    pub pricing_sync_interval_hours: u32,
    /// Watch local agent log directories in real time via OS filesystem notifications.
    pub live_watch_enabled: bool,
    /// Keep running in the Windows system tray when clicking the window close button.
    pub close_to_tray: bool,
    /// Start TokTally automatically on Windows user sign-in (minimized to tray when close_to_tray is on).
    pub launch_at_login: bool,
    pub theme: ThemePreference,
    pub last_pricing_sync_ms: Option<i64>,
    pub last_pricing_etag: Option<String>,
    pub last_pricing_error: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            log_refresh_interval_mins: 5,
            pricing_sync_interval_hours: 6,
            live_watch_enabled: true,
            close_to_tray: true,
            launch_at_login: false,
            theme: ThemePreference::System,
            last_pricing_sync_ms: None,
            last_pricing_etag: None,
            last_pricing_error: None,
        }
    }
}

/// Persisted desktop window geometry saved in `~/.toktally/window_state.json`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SavedWindowState {
    pub position: (i32, i32),
    pub content_position: (i32, i32),
    pub content_size: (u32, u32),
    pub scale: f64,
    pub maximized: bool,
    pub restore: Option<((i32, i32), (u32, u32))>,
    pub display: Option<((i32, i32), (u32, u32))>,
    pub work_area: Option<((i32, i32), (u32, u32))>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageFilter {
    /// Inclusive local date `YYYY-MM-DD`.
    pub start_date: Option<String>,
    /// Inclusive local date `YYYY-MM-DD`.
    pub end_date: Option<String>,
    /// Inclusive start UTC epoch timestamp in milliseconds (minute/second precision).
    pub start_ts_ms: Option<i64>,
    /// Inclusive end UTC epoch timestamp in milliseconds (minute/second precision).
    pub end_ts_ms: Option<i64>,
    pub agent: Option<AgentKind>,
    pub model: Option<String>,
    pub search: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct KpiSummary {
    pub requests: u64,
    pub sessions: u64,
    pub uncached_input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_5m_tokens: u64,
    pub cache_write_1h_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
    pub cache_hit_rate: f64,
    pub total_cost_usd: f64,
    pub priced_requests: u64,
    pub unpriced_requests: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DailyUsagePoint {
    pub local_date: String,
    pub requests: u64,
    pub total_tokens: u64,
    pub uncached_input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub total_cost_usd: f64,
    pub unpriced_requests: u64,
    pub claude_tokens: u64,
    pub codex_tokens: u64,
    pub agy_tokens: u64,
    pub claude_cost_usd: f64,
    pub codex_cost_usd: f64,
    pub agy_cost_usd: f64,
    pub claude_requests: u64,
    pub codex_requests: u64,
    pub agy_requests: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct HourlyUsagePoint {
    pub local_hour: u8,
    pub requests: u64,
    pub total_tokens: u64,
    pub uncached_input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub total_cost_usd: f64,
    pub unpriced_requests: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentBreakdown {
    pub agent: AgentKind,
    pub requests: u64,
    pub sessions: u64,
    pub total_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_hit_rate: f64,
    pub total_cost_usd: f64,
    pub unpriced_requests: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelBreakdown {
    pub model_normalized: String,
    pub agents: Vec<AgentKind>,
    pub requests: u64,
    pub uncached_input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub cache_hit_rate: f64,
    pub total_cost_usd: f64,
    pub priced_requests: u64,
    pub unpriced_requests: u64,
    pub matched_pricing_key: Option<String>,
    pub release_date: Option<String>,
    pub median_tps: Option<f64>,
    pub median_ttft_ms: Option<i64>,
    pub speed_samples: u64,
    pub speed_estimated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFilterEntry {
    pub model_normalized: String,
    pub vendor: String,
    pub release_date: Option<String>,
    pub agent_tokens: Vec<(AgentKind, u64)>,
    pub total_tokens: u64,
}

impl ModelFilterEntry {
    pub fn tokens_for_agent(&self, agent: Option<AgentKind>) -> u64 {
        match agent {
            None => self.total_tokens,
            Some(a) => self
                .agent_tokens
                .iter()
                .find(|(k, _)| *k == a)
                .map(|(_, t)| *t)
                .unwrap_or(0),
        }
    }

    pub fn matches_agent(&self, agent: Option<AgentKind>) -> bool {
        match agent {
            None => true,
            Some(a) => self.agent_tokens.iter().any(|(k, _)| *k == a),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortDir {
    Asc,
    #[default]
    Desc,
}

impl SortDir {
    pub fn flip(self) -> Self {
        match self {
            SortDir::Asc => SortDir::Desc,
            SortDir::Desc => SortDir::Asc,
        }
    }

    pub fn sql(self) -> &'static str {
        match self {
            SortDir::Asc => "ASC",
            SortDir::Desc => "DESC",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionSortCol {
    Requests,
    TotalTokens,
    CacheHitRate,
    Cost,
    #[default]
    LastActive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionSort {
    pub col: SessionSortCol,
    pub dir: SortDir,
}

impl Default for SessionSort {
    fn default() -> Self {
        Self {
            col: SessionSortCol::LastActive,
            dir: SortDir::Desc,
        }
    }
}

impl SessionSort {
    pub fn new(col: SessionSortCol, dir: SortDir) -> Self {
        Self { col, dir }
    }

    pub fn toggle(&mut self, col: SessionSortCol) {
        if self.col == col {
            self.dir = self.dir.flip();
        } else {
            self.col = col;
            self.dir = SortDir::Desc;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProjectSortCol {
    #[default]
    LastActive,
    Sessions,
    Requests,
    TotalTokens,
    CacheHitRate,
    Cost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectSort {
    pub col: ProjectSortCol,
    pub dir: SortDir,
}

impl Default for ProjectSort {
    fn default() -> Self {
        Self {
            col: ProjectSortCol::LastActive,
            dir: SortDir::Desc,
        }
    }
}

impl ProjectSort {
    pub fn new(col: ProjectSortCol, dir: SortDir) -> Self {
        Self { col, dir }
    }

    pub fn toggle(&mut self, col: ProjectSortCol) {
        if self.col == col {
            self.dir = self.dir.flip();
        } else {
            self.col = col;
            self.dir = SortDir::Desc;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RequestSortCol {
    #[default]
    Timestamp,
    UncachedInput,
    CacheRead,
    CacheWrite,
    Output,
    Ttft,
    TotalDuration,
    Speed,
    Cost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestSort {
    pub col: RequestSortCol,
    pub dir: SortDir,
}

impl Default for RequestSort {
    fn default() -> Self {
        Self {
            col: RequestSortCol::Timestamp,
            dir: SortDir::Desc,
        }
    }
}

impl RequestSort {
    pub fn new(col: RequestSortCol, dir: SortDir) -> Self {
        Self { col, dir }
    }

    pub fn toggle(&mut self, col: RequestSortCol) {
        if self.col == col {
            self.dir = self.dir.flip();
        } else {
            self.col = col;
            // Lower TTFT is faster, so clicking TTFT first sorts ascending; others default descending.
            self.dir = if col == RequestSortCol::Ttft {
                SortDir::Asc
            } else {
                SortDir::Desc
            };
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionRow {
    pub agent: AgentKind,
    pub session_id: String,
    pub project_name: Option<String>,
    pub session_title: Option<String>,
    pub first_ts_ms: i64,
    pub last_ts_ms: i64,
    pub requests: u64,
    pub primary_model: String,
    pub total_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_hit_rate: f64,
    pub total_cost_usd: f64,
    pub unpriced_requests: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectRow {
    pub project_name: Option<String>,
    pub agents: Vec<AgentKind>,
    pub last_ts_ms: i64,
    pub sessions: u64,
    pub requests: u64,
    pub uncached_input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub cache_hit_rate: f64,
    pub total_cost_usd: f64,
    pub unpriced_requests: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RequestRow {
    pub id: i64,
    pub agent: AgentKind,
    pub session_id: String,
    pub project_name: Option<String>,
    pub timestamp_ms: i64,
    pub local_date: String,
    pub local_hour: u8,
    pub model_raw: String,
    pub model_normalized: String,
    pub uncached_input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
    pub total_cost_usd: Option<f64>,
    pub pricing_status: PricingStatus,
    pub ttft_ms: Option<i64>,
    pub duration_ms: Option<i64>,
    pub total_duration_ms: Option<i64>,
    pub output_tps: Option<f64>,
    pub speed_estimated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ObservedModelPricingRow {
    pub model_normalized: String,
    pub requests: u64,
    pub total_tokens: u64,
    pub total_cost_usd: f64,
    pub unpriced_requests: u64,
    pub pricing_status: PricingStatus,
    pub matched_pricing_key: Option<String>,
    pub effective_input_per_m: Option<f64>,
    pub effective_output_per_m: Option<f64>,
    pub effective_cache_read_per_m: Option<f64>,
    pub effective_cache_write_5m_per_m: Option<f64>,
    pub effective_cache_write_1h_per_m: Option<f64>,
    pub has_override: bool,
    pub has_catalog_match: bool,
    pub alias_to_model_key: Option<String>,
    pub locked_from_sync: bool,
    pub override_entry: Option<ModelPricingOverride>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AgentSyncStats {
    pub files_discovered: usize,
    pub files_parsed: usize,
    pub events_upserted: usize,
    pub malformed_lines: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SyncReport {
    pub claude: AgentSyncStats,
    pub codex: AgentSyncStats,
    pub agy: AgentSyncStats,
    pub elapsed_ms: u64,
    pub synced_at_ms: i64,
}

impl SyncReport {
    pub fn total_events_upserted(&self) -> usize {
        self.claude.events_upserted + self.codex.events_upserted + self.agy.events_upserted
    }

    pub fn total_files_parsed(&self) -> usize {
        self.claude.files_parsed + self.codex.files_parsed + self.agy.files_parsed
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentScanDiagnostic {
    pub agent: AgentKind,
    pub root_paths: Vec<String>,
    pub files_indexed: u64,
    pub total_events: u64,
    pub last_event_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PricingSyncReport {
    pub models_cached: usize,
    pub not_modified: bool,
    pub unpriced_backfilled: usize,
    pub synced_at_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RepriceReport {
    pub events_updated: usize,
    pub events_now_priced: usize,
    pub events_still_unpriced: usize,
}
