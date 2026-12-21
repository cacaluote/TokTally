pub mod queries;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use directories::BaseDirs;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::error::{Result, TokTallyError};
use crate::model::{
    AgentKind, AppSettings, IngestCursor, ModelPricingCacheEntry, ModelPricingOverride,
    ParsedEvent, PricedCost, PricingStatus, SessionMetaUpsert,
};

/// Monotonic SQLite schema version stored in `PRAGMA user_version`.
pub const SCHEMA_VERSION: i32 = 2;

/// Describes a completely parsed source file whose existing DB rows should be reconciled inside
/// the commit transaction: surviving events are upserted FIRST (preserving historical costs),
/// and any stale `dedup_key` previously stored for `(agent, source_file)` that no longer appears
/// in `surviving_dedup_keys` is then pruned cleanly.
#[derive(Debug, Clone)]
pub struct SourceReconcile {
    pub agent: AgentKind,
    pub source_file: String,
    pub surviving_dedup_keys: HashSet<String>,
}

/// Shared SQL condition deciding whether an already-priced event retains its historical cost
/// snapshot during `ON CONFLICT(agent, dedup_key) DO UPDATE`:
/// - compares ONLY the 5 actually-billed token columns (excludes `reasoning_tokens`), AND
/// - requires `model_normalized` to match AND either `model_raw` or `matched_pricing_key` to match
///   (so archive re-ingest & catalog price changes preserve history, while a raw model version
///   switch onto a differently-priced catalog key updates accurately).
const PRESERVE_COST_COND: &str = "usage_events.pricing_status != 'unpriced'
    AND excluded.model_normalized = usage_events.model_normalized
    AND (
        excluded.model_raw = usage_events.model_raw
        OR COALESCE(excluded.matched_pricing_key, '') = COALESCE(usage_events.matched_pricing_key, '')
    )
    AND excluded.uncached_input_tokens = usage_events.uncached_input_tokens
    AND excluded.cache_read_tokens = usage_events.cache_read_tokens
    AND excluded.cache_write_5m_tokens = usage_events.cache_write_5m_tokens
    AND excluded.cache_write_1h_tokens = usage_events.cache_write_1h_tokens
    AND excluded.output_tokens = usage_events.output_tokens";

pub struct Storage {
    pub(crate) conn: Connection,
}

/// Primary TokTally data directory under the user's home folder (`~/.toktally`,
/// e.g. `C:\Users\<User>\.toktally`, matching `.claude` and `.codex`).
/// Can be overridden via the `TOKTALLY_DATA_DIR` environment variable (useful for portable
/// deployments or isolated testing).
pub fn data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("TOKTALLY_DATA_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(base) = BaseDirs::new() {
        return base.home_dir().join(".toktally");
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"))
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join(".toktally");
    }
    PathBuf::from(".toktally")
}

pub fn default_db_path() -> PathBuf {
    data_dir().join("toktally.db")
}

pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

pub fn window_state_path() -> PathBuf {
    data_dir().join("window_state.json")
}

impl Storage {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let mut storage = Self { conn };
        storage.init_pragmas()?;
        storage.init_schema()?;
        Ok(storage)
    }

    pub fn open_default() -> Result<Self> {
        Self::open(&default_db_path())
    }

    /// Flushes WAL frames back into the main SQLite file cleanly before process exit.
    pub fn checkpoint_wal(&self) {
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let mut storage = Self { conn };
        storage.init_pragmas()?;
        storage.init_schema()?;
        Ok(storage)
    }

    fn init_pragmas(&self) -> Result<()> {
        self.conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA temp_store = MEMORY;
             PRAGMA busy_timeout = 5000;",
        )?;
        Ok(())
    }

    fn init_schema(&mut self) -> Result<()> {
        let current_ver: i32 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if current_ver > SCHEMA_VERSION {
            return Err(TokTallyError::InvalidData(format!(
                "Database schema version {current_ver} is newer than supported version {SCHEMA_VERSION}"
            )));
        }

        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS ingest_cursors (
                file_path TEXT PRIMARY KEY,
                agent TEXT NOT NULL,
                file_size INTEGER NOT NULL,
                mtime_ns INTEGER NOT NULL,
                byte_offset INTEGER NOT NULL,
                parser_state_json TEXT,
                content_sig TEXT,
                updated_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS usage_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                agent TEXT NOT NULL,
                dedup_key TEXT NOT NULL,
                session_id TEXT NOT NULL,
                project_name TEXT,
                timestamp_ms INTEGER NOT NULL,
                local_date TEXT NOT NULL,
                local_hour INTEGER NOT NULL,
                model_raw TEXT NOT NULL,
                model_normalized TEXT NOT NULL,
                uncached_input_tokens INTEGER NOT NULL,
                cache_read_tokens INTEGER NOT NULL,
                cache_write_5m_tokens INTEGER NOT NULL,
                cache_write_1h_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                reasoning_tokens INTEGER NOT NULL,
                total_tokens INTEGER NOT NULL,
                input_cost_usd REAL,
                output_cost_usd REAL,
                cache_read_cost_usd REAL,
                cache_write_cost_usd REAL,
                total_cost_usd REAL,
                pricing_status TEXT NOT NULL,
                matched_pricing_key TEXT,
                is_subagent INTEGER NOT NULL DEFAULT 0,
                source_file TEXT NOT NULL,
                ttft_ms INTEGER,
                duration_ms INTEGER,
                speed_estimated INTEGER NOT NULL DEFAULT 0,
                UNIQUE(agent, dedup_key)
            );

            CREATE INDEX IF NOT EXISTS idx_events_ts ON usage_events(timestamp_ms DESC);
            CREATE INDEX IF NOT EXISTS idx_events_date_agent ON usage_events(local_date, agent);
            CREATE INDEX IF NOT EXISTS idx_events_agent_ts ON usage_events(agent, timestamp_ms DESC);
            CREATE INDEX IF NOT EXISTS idx_events_model_ts ON usage_events(model_normalized, timestamp_ms);
            CREATE INDEX IF NOT EXISTS idx_events_pricing_status ON usage_events(pricing_status, model_normalized);
            CREATE INDEX IF NOT EXISTS idx_events_source_file ON usage_events(source_file);
            CREATE INDEX IF NOT EXISTS idx_events_session ON usage_events(agent, session_id);
            CREATE INDEX IF NOT EXISTS idx_events_model_perf
                ON usage_events(model_normalized, local_date, agent, output_tokens, duration_ms, ttft_ms, speed_estimated)
                WHERE duration_ms IS NOT NULL OR ttft_ms IS NOT NULL;

            CREATE TABLE IF NOT EXISTS daily_rollups (
                local_date TEXT NOT NULL,
                agent TEXT NOT NULL,
                model_normalized TEXT NOT NULL,
                requests INTEGER NOT NULL,
                uncached_input_tokens INTEGER NOT NULL,
                cache_read_tokens INTEGER NOT NULL,
                cache_write_5m_tokens INTEGER NOT NULL,
                cache_write_1h_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                reasoning_tokens INTEGER NOT NULL,
                total_tokens INTEGER NOT NULL,
                total_cost_usd REAL NOT NULL,
                priced_requests INTEGER NOT NULL,
                unpriced_requests INTEGER NOT NULL,
                matched_pricing_key TEXT,
                PRIMARY KEY (local_date, agent, model_normalized)
            );

            CREATE INDEX IF NOT EXISTS idx_rollups_agent_model ON daily_rollups(agent, model_normalized);
            CREATE INDEX IF NOT EXISTS idx_rollups_model ON daily_rollups(model_normalized);

            CREATE TABLE IF NOT EXISTS model_pricing_cache (
                model_key TEXT PRIMARY KEY,
                provider_id TEXT NOT NULL,
                model_id TEXT NOT NULL,
                display_name TEXT NOT NULL,
                input_per_m REAL NOT NULL,
                output_per_m REAL NOT NULL,
                cache_read_per_m REAL,
                cache_write_per_m REAL,
                release_date TEXT,
                synced_at_ms INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_pricing_cache_model_id ON model_pricing_cache(model_id);

            CREATE TABLE IF NOT EXISTS model_pricing_overrides (
                model_pattern TEXT PRIMARY KEY,
                alias_to_model_key TEXT,
                input_per_m REAL,
                output_per_m REAL,
                cache_read_per_m REAL,
                cache_write_5m_per_m REAL,
                cache_write_1h_per_m REAL,
                locked_from_sync INTEGER NOT NULL DEFAULT 1,
                updated_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS app_settings (
                key TEXT PRIMARY KEY,
                value_json TEXT NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS session_meta (
                agent TEXT NOT NULL,
                session_id TEXT NOT NULL,
                title TEXT,
                project_name TEXT,
                PRIMARY KEY (agent, session_id)
            );
            "#,
        )?;

        // Sequential schema migrations guarded by `PRAGMA user_version`.
        if current_ver < 1 {
            let tx = self.conn.transaction()?;
            // Unconditionally rebuild `daily_rollups` so even empty-events legacy DBs with
            // stale rollup rows are healed cleanly while keeping existing priced event costs.
            Self::rebuild_all_daily_rollups_tx(&tx)?;
            tx.execute_batch("PRAGMA user_version = 1;")?;
            tx.commit()?;
        }
        if current_ver < 2 {
            let tx = self.conn.transaction()?;
            let has_content_sig = {
                let mut stmt = tx.prepare("PRAGMA table_info(ingest_cursors)")?;
                let cols = stmt.query_map([], |r| r.get::<_, String>(1))?;
                let mut found = false;
                for c in cols {
                    if c? == "content_sig" {
                        found = true;
                        break;
                    }
                }
                found
            };
            if !has_content_sig {
                tx.execute("ALTER TABLE ingest_cursors ADD COLUMN content_sig TEXT", [])?;
            }
            tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
            tx.commit()?;
        }
        Ok(())
    }

    pub fn schema_version(&self) -> Result<i32> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    /// Clears all file ingestion cursors so the next sync re-parses every on-disk log from
    /// offset 0 (preserving historical events whose source logs were deleted and keeping
    /// existing priced cost snapshots when billable fields match).
    pub fn reset_all_cursors(&mut self) -> Result<usize> {
        let deleted = self.conn.execute("DELETE FROM ingest_cursors", [])?;
        Ok(deleted)
    }

    /// Returns the total unfiltered event count across the entire database.
    pub fn query_total_event_count(&self) -> Result<u64> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM usage_events", [], |r| r.get(0))?;
        Ok(n.max(0) as u64)
    }

    pub(crate) fn rebuild_all_daily_rollups_tx(tx: &Transaction<'_>) -> Result<()> {
        tx.execute("DELETE FROM daily_rollups", [])?;
        tx.execute(
            "INSERT INTO daily_rollups (
                 local_date, agent, model_normalized,
                 requests, uncached_input_tokens, cache_read_tokens,
                 cache_write_5m_tokens, cache_write_1h_tokens,
                 output_tokens, reasoning_tokens, total_tokens,
                 total_cost_usd, priced_requests, unpriced_requests,
                 matched_pricing_key
             )
             SELECT
                 local_date, agent, model_normalized,
                 COUNT(*),
                 COALESCE(SUM(uncached_input_tokens), 0),
                 COALESCE(SUM(cache_read_tokens), 0),
                 COALESCE(SUM(cache_write_5m_tokens), 0),
                 COALESCE(SUM(cache_write_1h_tokens), 0),
                 COALESCE(SUM(output_tokens), 0),
                 COALESCE(SUM(reasoning_tokens), 0),
                 COALESCE(SUM(total_tokens), 0),
                 COALESCE(SUM(total_cost_usd), 0.0),
                 COALESCE(SUM(CASE WHEN pricing_status = 'unpriced' THEN 0 ELSE 1 END), 0),
                 COALESCE(SUM(CASE WHEN pricing_status = 'unpriced' THEN 1 ELSE 0 END), 0),
                 MAX(matched_pricing_key)
             FROM usage_events
             GROUP BY local_date, agent, model_normalized",
            [],
        )?;
        Ok(())
    }

    pub(crate) fn refresh_daily_rollups_for_dates_tx(
        tx: &Transaction<'_>,
        dates: &HashSet<String>,
    ) -> Result<()> {
        if dates.is_empty() {
            return Ok(());
        }
        let mut del_stmt = tx.prepare_cached("DELETE FROM daily_rollups WHERE local_date = ?1")?;
        let mut ins_stmt = tx.prepare_cached(
            "INSERT INTO daily_rollups (
                 local_date, agent, model_normalized,
                 requests, uncached_input_tokens, cache_read_tokens,
                 cache_write_5m_tokens, cache_write_1h_tokens,
                 output_tokens, reasoning_tokens, total_tokens,
                 total_cost_usd, priced_requests, unpriced_requests,
                 matched_pricing_key
             )
             SELECT
                 local_date, agent, model_normalized,
                 COUNT(*),
                 COALESCE(SUM(uncached_input_tokens), 0),
                 COALESCE(SUM(cache_read_tokens), 0),
                 COALESCE(SUM(cache_write_5m_tokens), 0),
                 COALESCE(SUM(cache_write_1h_tokens), 0),
                 COALESCE(SUM(output_tokens), 0),
                 COALESCE(SUM(reasoning_tokens), 0),
                 COALESCE(SUM(total_tokens), 0),
                 COALESCE(SUM(total_cost_usd), 0.0),
                 COALESCE(SUM(CASE WHEN pricing_status = 'unpriced' THEN 0 ELSE 1 END), 0),
                 COALESCE(SUM(CASE WHEN pricing_status = 'unpriced' THEN 1 ELSE 0 END), 0),
                 MAX(matched_pricing_key)
             FROM usage_events
             WHERE local_date = ?1
             GROUP BY local_date, agent, model_normalized",
        )?;
        for d in dates {
            del_stmt.execute(params![d])?;
            ins_stmt.execute(params![d])?;
        }
        Ok(())
    }

    pub fn get_cursor(&self, file_path: &str) -> Result<Option<IngestCursor>> {
        let row = self
            .conn
            .query_row(
                "SELECT file_path, agent, file_size, mtime_ns, byte_offset, parser_state_json, content_sig, updated_at_ms
                 FROM ingest_cursors WHERE file_path = ?1",
                params![file_path],
                |r| {
                    let agent_str: String = r.get(1)?;
                    Ok(IngestCursor {
                        file_path: r.get(0)?,
                        agent: AgentKind::from_str_opt(&agent_str).unwrap_or(AgentKind::Claude),
                        file_size: r.get::<_, i64>(2)?.max(0) as u64,
                        mtime_ns: r.get(3)?,
                        byte_offset: r.get::<_, i64>(4)?.max(0) as u64,
                        parser_state_json: r.get(5)?,
                        content_sig: r.get(6)?,
                        updated_at_ms: r.get(7)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn upsert_cursor(&self, cursor: &IngestCursor) -> Result<()> {
        self.conn.execute(
            "INSERT INTO ingest_cursors (file_path, agent, file_size, mtime_ns, byte_offset, parser_state_json, content_sig, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(file_path) DO UPDATE SET
                agent = excluded.agent,
                file_size = excluded.file_size,
                mtime_ns = excluded.mtime_ns,
                byte_offset = excluded.byte_offset,
                parser_state_json = excluded.parser_state_json,
                content_sig = excluded.content_sig,
                updated_at_ms = excluded.updated_at_ms",
            params![
                cursor.file_path,
                cursor.agent.as_str(),
                cursor.file_size as i64,
                cursor.mtime_ns,
                cursor.byte_offset as i64,
                cursor.parser_state_json,
                cursor.content_sig,
                cursor.updated_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn delete_events_for_source_file(&mut self, source_file: &str) -> Result<usize> {
        let tx = self.conn.transaction()?;
        let affected_dates: HashSet<String> = {
            let mut stmt = tx.prepare_cached(
                "SELECT DISTINCT local_date FROM usage_events WHERE source_file = ?1",
            )?;
            let rows = stmt.query_map(params![source_file], |r| r.get::<_, String>(0))?;
            let mut set = HashSet::new();
            for r in rows {
                set.insert(r?);
            }
            set
        };
        let deleted = tx.execute(
            "DELETE FROM usage_events WHERE source_file = ?1",
            params![source_file],
        )?;
        Self::refresh_daily_rollups_for_dates_tx(&tx, &affected_dates)?;
        tx.commit()?;
        Ok(deleted)
    }

    /// Removes `ingest_cursors` entries for `agent` whose file path is no longer present on disk.
    /// Does NOT delete historical `usage_events` (so archived/deleted logs retain their history).
    pub fn prune_missing_cursors_for_agent(
        &mut self,
        agent: AgentKind,
        live_paths: &std::collections::HashSet<String>,
    ) -> Result<usize> {
        let existing: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT file_path FROM ingest_cursors WHERE agent = ?1")?;
            let rows = stmt.query_map(params![agent.as_str()], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        };

        let stale: Vec<String> = existing
            .into_iter()
            .filter(|p| !live_paths.contains(p))
            .collect();
        if stale.is_empty() {
            return Ok(0);
        }

        let tx = self.conn.transaction()?;
        let mut deleted = 0usize;
        {
            let mut stmt = tx.prepare_cached("DELETE FROM ingest_cursors WHERE file_path = ?1")?;
            for path in &stale {
                deleted += stmt.execute(params![path])?;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }

    pub fn upsert_session_metas(&mut self, metas: &[SessionMetaUpsert]) -> Result<usize> {
        if metas.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        let mut count = 0usize;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO session_meta (agent, session_id, title, project_name)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(agent, session_id) DO UPDATE SET
                    title = COALESCE(excluded.title, session_meta.title),
                    project_name = COALESCE(excluded.project_name, session_meta.project_name)",
            )?;
            for m in metas {
                if m.title.is_none() && m.project_name.is_none() {
                    continue;
                }
                count += stmt.execute(params![
                    m.agent.as_str(),
                    m.session_id,
                    m.title,
                    m.project_name,
                ])?;
            }
        }
        tx.commit()?;
        Ok(count)
    }

    pub fn upsert_events_batch(
        &mut self,
        events: &[(ParsedEvent, PricedCost)],
        cursor: Option<&IngestCursor>,
    ) -> Result<usize> {
        let cursors: &[IngestCursor] = match cursor {
            Some(c) => std::slice::from_ref(c),
            None => &[],
        };
        self.upsert_events_and_cursors_batch(events, cursors)
    }

    /// Upserts a batch of priced events and multiple file cursors in a single SQLite transaction.
    /// Preserves existing historical cost snapshots when an already-priced event is re-upserted
    /// with identical billable token breakdown and pricing model identity.
    pub fn upsert_events_and_cursors_batch(
        &mut self,
        events: &[(ParsedEvent, PricedCost)],
        cursors: &[IngestCursor],
    ) -> Result<usize> {
        self.upsert_events_and_cursors_with_reconciliations(events, cursors, &[])
    }

    /// Atomically upserts newly parsed events (preserving historical costs for surviving keys),
    /// prunes stale keys that vanished from rewritten/re-indexed source files, refreshes
    /// `daily_rollups` across BOTH old and new dates, and updates `ingest_cursors` in one transaction.
    pub fn upsert_events_and_cursors_with_reconciliations(
        &mut self,
        events: &[(ParsedEvent, PricedCost)],
        cursors: &[IngestCursor],
        reconciled_files: &[SourceReconcile],
    ) -> Result<usize> {
        let tx = self.conn.transaction()?;
        let mut count = 0usize;
        let mut affected_dates: HashSet<String> = HashSet::new();

        // 1. Upsert events FIRST so surviving events inside a truncated/rewritten/re-indexed file
        //    hit `ON CONFLICT(agent, dedup_key) DO UPDATE` and preserve historical cost snapshots,
        //    while collecting BOTH old and new `local_date` for cross-day rollup refreshes.
        //    Events from a confirmed full-file rewrite/reconciliation bypass the monotonic
        //    `total_tokens >=` guard so an overwritten event landing at the same byte offset
        //    with fewer tokens replaces the stale row cleanly.
        if !events.is_empty() {
            let reconciled_sources: HashSet<(AgentKind, &str)> = reconciled_files
                .iter()
                .map(|r| (r.agent, r.source_file.as_str()))
                .collect();
            let mut prev_date_stmt = tx.prepare_cached(
                "SELECT local_date FROM usage_events WHERE agent = ?1 AND dedup_key = ?2",
            )?;
            let upsert_base = format!(
                "INSERT INTO usage_events (
                    agent, dedup_key, session_id, project_name, timestamp_ms, local_date, local_hour,
                    model_raw, model_normalized,
                    uncached_input_tokens, cache_read_tokens, cache_write_5m_tokens, cache_write_1h_tokens,
                    output_tokens, reasoning_tokens, total_tokens,
                    input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_write_cost_usd, total_cost_usd,
                    pricing_status, matched_pricing_key, is_subagent, source_file,
                    ttft_ms, duration_ms, speed_estimated
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                    ?8, ?9,
                    ?10, ?11, ?12, ?13,
                    ?14, ?15, ?16,
                    ?17, ?18, ?19, ?20, ?21,
                    ?22, ?23, ?24, ?25,
                    ?26, ?27, ?28
                 )
                 ON CONFLICT(agent, dedup_key) DO UPDATE SET
                    session_id = excluded.session_id,
                    project_name = COALESCE(excluded.project_name, usage_events.project_name),
                    timestamp_ms = excluded.timestamp_ms,
                    local_date = excluded.local_date,
                    local_hour = excluded.local_hour,
                    model_raw = excluded.model_raw,
                    model_normalized = excluded.model_normalized,
                    uncached_input_tokens = excluded.uncached_input_tokens,
                    cache_read_tokens = excluded.cache_read_tokens,
                    cache_write_5m_tokens = excluded.cache_write_5m_tokens,
                    cache_write_1h_tokens = excluded.cache_write_1h_tokens,
                    output_tokens = excluded.output_tokens,
                    reasoning_tokens = MAX(excluded.reasoning_tokens, usage_events.reasoning_tokens),
                    total_tokens = excluded.total_tokens,
                    input_cost_usd = CASE WHEN {cond} THEN usage_events.input_cost_usd ELSE excluded.input_cost_usd END,
                    output_cost_usd = CASE WHEN {cond} THEN usage_events.output_cost_usd ELSE excluded.output_cost_usd END,
                    cache_read_cost_usd = CASE WHEN {cond} THEN usage_events.cache_read_cost_usd ELSE excluded.cache_read_cost_usd END,
                    cache_write_cost_usd = CASE WHEN {cond} THEN usage_events.cache_write_cost_usd ELSE excluded.cache_write_cost_usd END,
                    total_cost_usd = CASE WHEN {cond} THEN usage_events.total_cost_usd ELSE excluded.total_cost_usd END,
                    pricing_status = CASE WHEN {cond} THEN usage_events.pricing_status ELSE excluded.pricing_status END,
                    matched_pricing_key = CASE WHEN {cond} THEN usage_events.matched_pricing_key ELSE excluded.matched_pricing_key END,
                    is_subagent = excluded.is_subagent,
                    source_file = excluded.source_file,
                    ttft_ms = COALESCE(excluded.ttft_ms, usage_events.ttft_ms),
                    duration_ms = COALESCE(excluded.duration_ms, usage_events.duration_ms),
                    speed_estimated = CASE
                        WHEN excluded.duration_ms IS NOT NULL THEN excluded.speed_estimated
                        ELSE usage_events.speed_estimated
                    END",
                cond = PRESERVE_COST_COND
            );
            let upsert_monotonic_sql =
                format!("{upsert_base} WHERE excluded.total_tokens >= usage_events.total_tokens");
            let mut stmt_monotonic = tx.prepare_cached(&upsert_monotonic_sql)?;
            let mut stmt_reconcile = tx.prepare_cached(&upsert_base)?;

            for (ev, cost) in events {
                if let Some(old_date) = prev_date_stmt
                    .query_row(params![ev.agent.as_str(), ev.dedup_key], |r| {
                        r.get::<_, String>(0)
                    })
                    .optional()?
                {
                    affected_dates.insert(old_date);
                }
                affected_dates.insert(ev.local_date.clone());

                let (in_c, out_c, cr_c, cw_c, tot_c) = match cost.pricing_status {
                    PricingStatus::Unpriced => (None, None, None, None, None),
                    _ => (
                        Some(cost.input_cost_usd),
                        Some(cost.output_cost_usd),
                        Some(cost.cache_read_cost_usd),
                        Some(cost.cache_write_cost_usd),
                        Some(cost.total_cost_usd),
                    ),
                };

                let stmt = if reconciled_sources.contains(&(ev.agent, ev.source_file.as_str())) {
                    &mut stmt_reconcile
                } else {
                    &mut stmt_monotonic
                };

                count += stmt.execute(params![
                    ev.agent.as_str(),
                    ev.dedup_key,
                    ev.session_id,
                    ev.project_name,
                    ev.timestamp_ms,
                    ev.local_date,
                    ev.local_hour as i64,
                    ev.model_raw,
                    ev.model_normalized,
                    ev.uncached_input_tokens as i64,
                    ev.cache_read_tokens as i64,
                    ev.cache_write_5m_tokens as i64,
                    ev.cache_write_1h_tokens as i64,
                    ev.output_tokens as i64,
                    ev.reasoning_tokens as i64,
                    ev.total_tokens() as i64,
                    in_c,
                    out_c,
                    cr_c,
                    cw_c,
                    tot_c,
                    cost.pricing_status.as_str(),
                    cost.matched_pricing_key,
                    if ev.is_subagent { 1i64 } else { 0i64 },
                    ev.source_file,
                    ev.ttft_ms,
                    ev.duration_ms,
                    if ev.speed_estimated { 1i64 } else { 0i64 },
                ])?;
            }
        }

        // 2. Prune stale rows whose `dedup_key` disappeared from a rewritten/re-indexed file
        //    (after upserting surviving keys above so surviving rows keep historical costs).
        if !reconciled_files.is_empty() {
            let mut sel_stmt = tx.prepare_cached(
                "SELECT id, dedup_key, local_date FROM usage_events WHERE agent = ?1 AND source_file = ?2",
            )?;
            let mut del_stmt = tx.prepare_cached("DELETE FROM usage_events WHERE id = ?1")?;
            for rec in reconciled_files {
                let mut stale_ids = Vec::new();
                {
                    let rows =
                        sel_stmt.query_map(params![rec.agent.as_str(), rec.source_file], |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                            ))
                        })?;
                    for row in rows {
                        let (id, dk, ld) = row?;
                        if !rec.surviving_dedup_keys.contains(&dk) {
                            stale_ids.push((id, ld));
                        }
                    }
                }
                for (id, ld) in stale_ids {
                    del_stmt.execute(params![id])?;
                    affected_dates.insert(ld);
                }
            }
        }

        if !affected_dates.is_empty() {
            Self::refresh_daily_rollups_for_dates_tx(&tx, &affected_dates)?;
        }

        if !cursors.is_empty() {
            let mut cstmt = tx.prepare_cached(
                "INSERT INTO ingest_cursors (file_path, agent, file_size, mtime_ns, byte_offset, parser_state_json, content_sig, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(file_path) DO UPDATE SET
                    agent = excluded.agent,
                    file_size = excluded.file_size,
                    mtime_ns = excluded.mtime_ns,
                    byte_offset = excluded.byte_offset,
                    parser_state_json = excluded.parser_state_json,
                    content_sig = excluded.content_sig,
                    updated_at_ms = excluded.updated_at_ms",
            )?;
            for c in cursors {
                cstmt.execute(params![
                    c.file_path,
                    c.agent.as_str(),
                    c.file_size as i64,
                    c.mtime_ns,
                    c.byte_offset as i64,
                    c.parser_state_json,
                    c.content_sig,
                    c.updated_at_ms,
                ])?;
            }
        }

        tx.commit()?;
        Ok(count)
    }

    pub fn replace_pricing_cache(&mut self, entries: &[ModelPricingCacheEntry]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM model_pricing_cache", [])?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO model_pricing_cache (
                    model_key, provider_id, model_id, display_name,
                    input_per_m, output_per_m, cache_read_per_m, cache_write_per_m,
                    release_date, synced_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for e in entries {
                stmt.execute(params![
                    e.model_key,
                    e.provider_id,
                    e.model_id,
                    e.display_name,
                    e.input_per_m,
                    e.output_per_m,
                    e.cache_read_per_m,
                    e.cache_write_per_m,
                    e.release_date,
                    e.synced_at_ms,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_pricing_cache(&self) -> Result<Vec<ModelPricingCacheEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT model_key, provider_id, model_id, display_name,
                    input_per_m, output_per_m, cache_read_per_m, cache_write_per_m,
                    release_date, synced_at_ms
             FROM model_pricing_cache
             ORDER BY model_key ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ModelPricingCacheEntry {
                model_key: r.get(0)?,
                provider_id: r.get(1)?,
                model_id: r.get(2)?,
                display_name: r.get(3)?,
                input_per_m: r.get(4)?,
                output_per_m: r.get(5)?,
                cache_read_per_m: r.get(6)?,
                cache_write_per_m: r.get(7)?,
                release_date: r.get(8)?,
                synced_at_ms: r.get(9)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn pricing_cache_count(&self) -> Result<usize> {
        let c: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM model_pricing_cache", [], |r| r.get(0))?;
        Ok(c.max(0) as usize)
    }

    /// Indexed point lookup for a small set of candidate model keys / model IDs without
    /// loading the entire 9,600+ row `model_pricing_cache` table into memory.
    pub fn lookup_pricing_cache_candidates(
        &self,
        candidates: &[String],
    ) -> Result<Vec<ModelPricingCacheEntry>> {
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let mut by_key_stmt = self.conn.prepare_cached(
            "SELECT model_key, provider_id, model_id, display_name,
                    input_per_m, output_per_m, cache_read_per_m, cache_write_per_m,
                    release_date, synced_at_ms
             FROM model_pricing_cache
             WHERE model_key = ?1",
        )?;
        let mut by_id_stmt = self.conn.prepare_cached(
            "SELECT model_key, provider_id, model_id, display_name,
                    input_per_m, output_per_m, cache_read_per_m, cache_write_per_m,
                    release_date, synced_at_ms
             FROM model_pricing_cache
             WHERE model_id = ?1",
        )?;
        let mut by_bare_suffix_stmt = self.conn.prepare_cached(
            "SELECT model_key, provider_id, model_id, display_name,
                    input_per_m, output_per_m, cache_read_per_m, cache_write_per_m,
                    release_date, synced_at_ms
             FROM model_pricing_cache
             WHERE model_id LIKE ?1",
        )?;

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<ModelPricingCacheEntry> {
            Ok(ModelPricingCacheEntry {
                model_key: r.get(0)?,
                provider_id: r.get(1)?,
                model_id: r.get(2)?,
                display_name: r.get(3)?,
                input_per_m: r.get(4)?,
                output_per_m: r.get(5)?,
                cache_read_per_m: r.get(6)?,
                cache_write_per_m: r.get(7)?,
                release_date: r.get(8)?,
                synced_at_ms: r.get(9)?,
            })
        };

        for raw in candidates {
            let cand = raw.trim().to_ascii_lowercase();
            if cand.is_empty() {
                continue;
            }
            if cand.contains('/') {
                if let Some(entry) = by_key_stmt.query_row(params![&cand], map_row).optional()?
                    && seen.insert(entry.model_key.clone())
                {
                    out.push(entry);
                }
                let rows = by_id_stmt.query_map(params![&cand], map_row)?;
                for r in rows {
                    let entry = r?;
                    if seen.insert(entry.model_key.clone()) {
                        out.push(entry);
                    }
                }
            } else {
                let mut matched_exact = false;
                let rows = by_id_stmt.query_map(params![&cand], map_row)?;
                for r in rows {
                    let entry = r?;
                    matched_exact = true;
                    if seen.insert(entry.model_key.clone()) {
                        out.push(entry);
                    }
                }
                // Fallback for aggregator-only entries where `model_id` itself is `vendor/model`.
                if !matched_exact {
                    let pat = format!("%/{cand}");
                    let rows = by_bare_suffix_stmt.query_map(params![pat], map_row)?;
                    for r in rows {
                        let entry = r?;
                        if seen.insert(entry.model_key.clone()) {
                            out.push(entry);
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    /// Searches `model_pricing_cache` directly in SQLite (first-party providers prioritized),
    /// returning at most `limit` rows with zero permanent RAM footprint.
    pub fn search_pricing_catalog(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ModelPricingCacheEntry>> {
        let trimmed = query.trim().to_ascii_lowercase();
        let order_sql = "ORDER BY
            CASE provider_id
                WHEN 'anthropic' THEN 0
                WHEN 'openai' THEN 1
                WHEN 'google' THEN 2
                WHEN 'minimax' THEN 3
                WHEN 'deepseek' THEN 4
                WHEN 'xai' THEN 5
                WHEN 'moonshotai' THEN 6
                WHEN 'zhipuai' THEN 7
                WHEN 'zhipu' THEN 8
                WHEN 'alibaba' THEN 9
                WHEN 'qwen' THEN 10
                WHEN 'mistral' THEN 11
                WHEN 'cohere' THEN 12
                WHEN 'meta' THEN 13
                ELSE 50
            END,
            model_key ASC
            LIMIT ?2";

        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<ModelPricingCacheEntry> {
            Ok(ModelPricingCacheEntry {
                model_key: r.get(0)?,
                provider_id: r.get(1)?,
                model_id: r.get(2)?,
                display_name: r.get(3)?,
                input_per_m: r.get(4)?,
                output_per_m: r.get(5)?,
                cache_read_per_m: r.get(6)?,
                cache_write_per_m: r.get(7)?,
                release_date: r.get(8)?,
                synced_at_ms: r.get(9)?,
            })
        };

        let mut out = Vec::new();
        if trimmed.is_empty() {
            let sql = format!(
                "SELECT model_key, provider_id, model_id, display_name,
                        input_per_m, output_per_m, cache_read_per_m, cache_write_per_m,
                        release_date, synced_at_ms
                 FROM model_pricing_cache
                 {order_sql}"
            );
            let mut stmt = self.conn.prepare(&sql.replace("?2", "?1"))?;
            let rows = stmt.query_map(params![limit as i64], map_row)?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let pat = format!("%{trimmed}%");
            let sql = format!(
                "SELECT model_key, provider_id, model_id, display_name,
                        input_per_m, output_per_m, cache_read_per_m, cache_write_per_m,
                        release_date, synced_at_ms
                 FROM model_pricing_cache
                 WHERE model_key LIKE ?1 OR LOWER(display_name) LIKE ?1
                 {order_sql}"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(params![pat, limit as i64], map_row)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn upsert_pricing_override(&self, ov: &ModelPricingOverride) -> Result<()> {
        self.conn.execute(
            "INSERT INTO model_pricing_overrides (
                model_pattern, alias_to_model_key, input_per_m, output_per_m,
                cache_read_per_m, cache_write_5m_per_m, cache_write_1h_per_m,
                locked_from_sync, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(model_pattern) DO UPDATE SET
                alias_to_model_key = excluded.alias_to_model_key,
                input_per_m = excluded.input_per_m,
                output_per_m = excluded.output_per_m,
                cache_read_per_m = excluded.cache_read_per_m,
                cache_write_5m_per_m = excluded.cache_write_5m_per_m,
                cache_write_1h_per_m = excluded.cache_write_1h_per_m,
                locked_from_sync = excluded.locked_from_sync,
                updated_at_ms = excluded.updated_at_ms",
            params![
                ov.model_pattern.trim().to_ascii_lowercase(),
                ov.alias_to_model_key,
                ov.input_per_m,
                ov.output_per_m,
                ov.cache_read_per_m,
                ov.cache_write_5m_per_m,
                ov.cache_write_1h_per_m,
                if ov.locked_from_sync { 1i64 } else { 0i64 },
                ov.updated_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn delete_pricing_override(&self, model_pattern: &str) -> Result<usize> {
        let n = self.conn.execute(
            "DELETE FROM model_pricing_overrides WHERE model_pattern = ?1",
            params![model_pattern.trim().to_ascii_lowercase()],
        )?;
        Ok(n)
    }

    pub fn load_pricing_overrides(&self) -> Result<Vec<ModelPricingOverride>> {
        let mut stmt = self.conn.prepare(
            "SELECT model_pattern, alias_to_model_key, input_per_m, output_per_m,
                    cache_read_per_m, cache_write_5m_per_m, cache_write_1h_per_m,
                    locked_from_sync, updated_at_ms
             FROM model_pricing_overrides
             ORDER BY model_pattern ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ModelPricingOverride {
                model_pattern: r.get(0)?,
                alias_to_model_key: r.get(1)?,
                input_per_m: r.get(2)?,
                output_per_m: r.get(3)?,
                cache_read_per_m: r.get(4)?,
                cache_write_5m_per_m: r.get(5)?,
                cache_write_1h_per_m: r.get(6)?,
                locked_from_sync: r.get::<_, i64>(7)? != 0,
                updated_at_ms: r.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn load_settings(&self) -> Result<AppSettings> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = 'app_settings'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        match json {
            Some(s) => Ok(serde_json::from_str(&s).unwrap_or_default()),
            None => Ok(AppSettings::default()),
        }
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        let json = serde_json::to_string(settings)?;
        let now = chrono::Utc::now().timestamp_millis();
        self.conn.execute(
            "INSERT INTO app_settings (key, value_json, updated_at_ms)
             VALUES ('app_settings', ?1, ?2)
             ON CONFLICT(key) DO UPDATE SET
                value_json = excluded.value_json,
                updated_at_ms = excluded.updated_at_ms",
            params![json, now],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{PricingStatus, UsageFilter};

    fn sample_event(
        dedup: &str,
        local_date: &str,
        output_tokens: u64,
        source_file: &str,
    ) -> ParsedEvent {
        ParsedEvent {
            agent: AgentKind::Codex,
            dedup_key: dedup.to_owned(),
            session_id: "sess-1".to_owned(),
            project_name: Some("TokTally".to_owned()),
            timestamp_ms: 1_797_000_000_000,
            local_date: local_date.to_owned(),
            local_hour: 12,
            model_raw: "gpt-6.3-astra".to_owned(),
            model_normalized: "gpt-6.3-astra".to_owned(),
            uncached_input_tokens: 1_000,
            cache_read_tokens: 500,
            cache_write_5m_tokens: 0,
            cache_write_1h_tokens: 0,
            output_tokens,
            reasoning_tokens: 0,
            is_subagent: false,
            source_file: source_file.to_owned(),
            ttft_ms: Some(400),
            duration_ms: Some(1_000),
            speed_estimated: false,
        }
    }

    fn priced(cost: f64) -> PricedCost {
        PricedCost {
            input_cost_usd: cost * 0.4,
            output_cost_usd: cost * 0.6,
            cache_read_cost_usd: 0.0,
            cache_write_cost_usd: 0.0,
            total_cost_usd: cost,
            pricing_status: PricingStatus::ModelsDev,
            matched_pricing_key: Some("openai/gpt-6.3-astra".to_owned()),
        }
    }

    #[test]
    fn user_version_migration_from_zero_heals_stale_rollups() {
        let dir = std::env::temp_dir().join(format!("toktally_schema_mig_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("test.db");

        {
            let mut st = Storage::open(&db_path).unwrap();
            assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
            st.upsert_events_batch(
                &[(
                    sample_event("k1", "2026-12-10", 200, "a.jsonl"),
                    priced(1.25),
                )],
                None,
            )
            .unwrap();
            // Simulate a legacy v0 database with stale/empty daily_rollups.
            st.conn.execute("DELETE FROM daily_rollups", []).unwrap();
            st.conn.execute_batch("PRAGMA user_version = 0;").unwrap();
        }

        {
            let st = Storage::open(&db_path).unwrap();
            assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
            let kpi = st.query_kpi(&UsageFilter::default()).unwrap();
            assert_eq!(kpi.requests, 1);
            assert!((kpi.total_cost_usd - 1.25).abs() < 1e-6);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cross_day_conflict_clears_old_rollup_and_reprices_on_token_change() {
        let mut st = Storage::open_in_memory().unwrap();
        st.upsert_events_batch(
            &[(
                sample_event("same-key", "2026-12-10", 200, "a.jsonl"),
                priced(1.00),
            )],
            None,
        )
        .unwrap();

        // 1. Re-ingesting identical tokens/model from archive preserves historical cost ($1.00).
        st.upsert_events_batch(
            &[(
                sample_event("same-key", "2026-12-10", 200, "a.jsonl.zst"),
                priced(9.99),
            )],
            None,
        )
        .unwrap();
        let kpi_same = st.query_kpi(&UsageFilter::default()).unwrap();
        assert!((kpi_same.total_cost_usd - 1.00).abs() < 1e-6);

        // 2. Updating the same dedup_key with new output_tokens AND a different local_date must:
        //    - update cost to $2.50 (not freeze stale $1.00), AND
        //    - remove the orphaned 2026-12-10 daily_rollup row.
        st.upsert_events_batch(
            &[(
                sample_event("same-key", "2026-12-11", 800, "a.jsonl"),
                priced(2.50),
            )],
            None,
        )
        .unwrap();
        let days = st.query_daily_usage(&UsageFilter::default()).unwrap();
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].local_date, "2026-12-11");
        assert!((days[0].total_cost_usd - 2.50).abs() < 1e-6);
        assert_eq!(days[0].output_tokens, 800);
    }

    #[test]
    fn atomic_truncation_replaces_events_and_reset_all_cursors_preserves_history() {
        let mut st = Storage::open_in_memory().unwrap();
        let c1 = IngestCursor {
            file_path: "a.jsonl".to_owned(),
            agent: AgentKind::Codex,
            file_size: 500,
            mtime_ns: 100,
            byte_offset: 500,
            parser_state_json: None,
            content_sig: None,
            updated_at_ms: 1,
        };
        st.upsert_events_and_cursors_batch(
            &[(
                sample_event("old-k", "2026-12-10", 200, "a.jsonl"),
                priced(1.0),
            )],
            &[c1],
        )
        .unwrap();
        assert_eq!(st.query_total_event_count().unwrap(), 1);

        // Atomically replace truncated file `a.jsonl` with a new event on 2026-12-12.
        let c2 = IngestCursor {
            file_path: "a.jsonl".to_owned(),
            agent: AgentKind::Codex,
            file_size: 120,
            mtime_ns: 200,
            byte_offset: 120,
            parser_state_json: None,
            content_sig: None,
            updated_at_ms: 2,
        };
        let mut surviving = HashSet::new();
        surviving.insert("new-k".to_owned());
        st.upsert_events_and_cursors_with_reconciliations(
            &[(
                sample_event("new-k", "2026-12-12", 400, "a.jsonl"),
                priced(2.0),
            )],
            &[c2],
            &[SourceReconcile {
                agent: AgentKind::Codex,
                source_file: "a.jsonl".to_owned(),
                surviving_dedup_keys: surviving,
            }],
        )
        .unwrap();

        assert_eq!(st.query_total_event_count().unwrap(), 1);
        let days = st.query_daily_usage(&UsageFilter::default()).unwrap();
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].local_date, "2026-12-12");
        assert!((days[0].total_cost_usd - 2.0).abs() < 1e-6);

        // Resetting cursors removes cursor rows without touching usage_events history.
        let cleared = st.reset_all_cursors().unwrap();
        assert_eq!(cleared, 1);
        assert!(st.get_cursor("a.jsonl").unwrap().is_none());
        assert_eq!(st.query_total_event_count().unwrap(), 1);
    }

    #[test]
    fn user_version_migration_heals_empty_events_db_with_stale_rollups() {
        let dir =
            std::env::temp_dir().join(format!("toktally_empty_v0_mig_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("test.db");

        {
            let st = Storage::open(&db_path).unwrap();
            // Simulate legacy v0 DB with 0 usage_events but a stale daily_rollups row.
            st.conn
                .execute(
                    "INSERT INTO daily_rollups (
                        local_date, agent, model_normalized, requests,
                        uncached_input_tokens, cache_read_tokens,
                        cache_write_5m_tokens, cache_write_1h_tokens,
                        output_tokens, reasoning_tokens, total_tokens,
                        total_cost_usd, priced_requests, unpriced_requests,
                        matched_pricing_key
                     ) VALUES (
                        '2026-12-10', 'codex', 'gpt-6.3-astra', 1,
                        100, 0, 0, 0, 240, 0, 340, 0.5, 1, 0, 'openai/gpt-6.3-astra'
                     )",
                    [],
                )
                .unwrap();
            st.conn.execute_batch("PRAGMA user_version = 0;").unwrap();
        }

        {
            let st = Storage::open(&db_path).unwrap();
            assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
            let kpi = st.query_kpi(&UsageFilter::default()).unwrap();
            assert_eq!(kpi.requests, 0);
            assert_eq!(kpi.total_tokens, 0);
            assert!(
                st.query_daily_usage(&UsageFilter::default())
                    .unwrap()
                    .is_empty()
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reasoning_only_update_preserves_cost_while_raw_model_key_switch_reprices() {
        let mut st = Storage::open_in_memory().unwrap();

        // 1. Reasoning-only enrichment (same 5 billable tokens & model) preserves historical cost
        //    even if incoming catalog price doubled.
        let mut ev1 = sample_event("reason-k", "2026-12-10", 200, "a.jsonl");
        ev1.uncached_input_tokens = 40;
        ev1.cache_read_tokens = 0;
        ev1.reasoning_tokens = 0;
        st.upsert_events_batch(&[(ev1.clone(), priced(0.0022))], None)
            .unwrap();

        let mut ev1_enriched = ev1.clone();
        ev1_enriched.reasoning_tokens = 60;
        st.upsert_events_batch(&[(ev1_enriched, priced(0.0044))], None)
            .unwrap();
        let kpi1 = st.query_kpi(&UsageFilter::default()).unwrap();
        assert!((kpi1.total_cost_usd - 0.0022).abs() < 1e-9);
        assert_eq!(kpi1.reasoning_tokens, 60);

        // 2. Same normalized model name, different raw model version resolving to a different
        //    catalog pricing key must update cost (matching single-shot import).
        let mut ev2_old = sample_event("ver-k", "2026-12-10", 200, "b.jsonl");
        ev2_old.model_raw = "test-20260101".to_owned();
        ev2_old.model_normalized = "test".to_owned();
        let cost_v1 = PricedCost {
            matched_pricing_key: Some("vendor/test-20260101".to_owned()),
            ..priced(0.0022)
        };
        st.upsert_events_batch(&[(ev2_old.clone(), cost_v1)], None)
            .unwrap();

        let mut ev2_new = ev2_old;
        ev2_new.model_raw = "test-20260202".to_owned();
        let cost_v2 = PricedCost {
            matched_pricing_key: Some("vendor/test-20260202".to_owned()),
            ..priced(0.0044)
        };
        st.upsert_events_batch(&[(ev2_new, cost_v2)], None).unwrap();

        let f_test = UsageFilter {
            model: Some("test".to_owned()),
            ..Default::default()
        };
        let kpi2 = st.query_kpi(&f_test).unwrap();
        assert!((kpi2.total_cost_usd - 0.0044).abs() < 1e-9);
    }
}
