use std::collections::HashMap;

use rusqlite::types::Value;

use crate::error::Result;
use crate::model::{
    AgentBreakdown, AgentKind, AgentScanDiagnostic, DailyUsagePoint, HourlyUsagePoint, KpiSummary,
    MAX_TTFT_MS, MAX_VALID_TPS, MIN_ESTIMATED_OUTPUT_TOKENS, MIN_STREAM_OUTPUT_TOKENS, MIN_TTFT_MS,
    ModelBreakdown, ModelFilterEntry, PricingStatus, ProjectRow, ProjectSort, ProjectSortCol,
    RequestRow, RequestSort, RequestSortCol, SessionRow, SessionSort, SessionSortCol, UsageFilter,
    compute_output_tps, compute_total_duration_ms, sanitize_ttft_ms,
};
use crate::normalize::{
    infer_model_vendor, pricing_lookup_candidates, vendor_display_from_provider_id,
};
use crate::storage::Storage;

struct ModelPerfStats {
    median_tps: Option<f64>,
    median_ttft_ms: Option<i64>,
    speed_samples: u64,
    speed_estimated: bool,
}

fn median_f64(vals: &mut [f64]) -> f64 {
    let n = vals.len();
    let mid = n / 2;
    let (_, hi, _) = vals.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
    let hi_val = *hi;
    if n % 2 == 1 {
        hi_val
    } else {
        let lo_val = vals[..mid]
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        (lo_val + hi_val) * 0.5
    }
}

fn median_i64(vals: &mut [i64]) -> i64 {
    let n = vals.len();
    let mid = n / 2;
    let (_, hi, _) = vals.select_nth_unstable(mid);
    let hi_val = *hi;
    if n % 2 == 1 {
        hi_val
    } else {
        let lo_val = vals[..mid].iter().copied().max().unwrap_or(hi_val);
        (lo_val + hi_val) / 2
    }
}

fn resolve_model_catalog_meta(
    meta_stmt: &mut rusqlite::Statement<'_>,
    model_normalized: &str,
) -> Result<(String, Option<String>)> {
    let inferred_vendor = infer_model_vendor(model_normalized);
    let mut fallback_vendor: Option<&'static str> = None;
    let mut first_party_release: Option<String> = None;
    let mut any_release: Option<String> = None;

    for cand in pricing_lookup_candidates(model_normalized) {
        let mut rows = meta_stmt.query(rusqlite::params![&cand])?;
        while let Some(pr) = rows.next()? {
            let pid: String = pr.get(0)?;
            let rd: Option<String> = pr
                .get::<_, Option<String>>(1)?
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let mapped_vendor = vendor_display_from_provider_id(&pid);
            if fallback_vendor.is_none() {
                fallback_vendor = mapped_vendor;
            }
            if let Some(date) = rd {
                let matches_first_party = match (inferred_vendor, mapped_vendor) {
                    (Some(iv), Some(mv)) => iv == mv,
                    (None, Some(_)) => true,
                    _ => false,
                };
                if matches_first_party && first_party_release.is_none() {
                    first_party_release = Some(date.clone());
                }
                if any_release.is_none() {
                    any_release = Some(date);
                }
            }
        }
        if first_party_release.is_some() && (inferred_vendor.is_some() || fallback_vendor.is_some())
        {
            break;
        }
    }

    let vendor = inferred_vendor
        .or(fallback_vendor)
        .unwrap_or("其他")
        .to_owned();
    let release_date = first_party_release.or(any_release);
    Ok((vendor, release_date))
}

fn can_use_rollup(filter: &UsageFilter) -> bool {
    filter.start_ts_ms.is_none()
        && filter.end_ts_ms.is_none()
        && filter
            .search
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
}

fn build_rollup_where(filter: &UsageFilter) -> (String, Vec<Value>) {
    let mut clauses = Vec::new();
    let mut params: Vec<Value> = Vec::new();

    if let Some(ref start) = filter.start_date
        && !start.is_empty()
    {
        params.push(Value::Text(start.clone()));
        clauses.push(format!("local_date >= ?{}", params.len()));
    }
    if let Some(ref end) = filter.end_date
        && !end.is_empty()
    {
        params.push(Value::Text(end.clone()));
        clauses.push(format!("local_date <= ?{}", params.len()));
    }
    if let Some(agent) = filter.agent {
        params.push(Value::Text(agent.as_str().to_owned()));
        clauses.push(format!("agent = ?{}", params.len()));
    }
    if let Some(ref model) = filter.model
        && !model.is_empty()
    {
        params.push(Value::Text(model.clone()));
        clauses.push(format!("model_normalized = ?{}", params.len()));
    }

    if clauses.is_empty() {
        (String::new(), params)
    } else {
        (format!("WHERE {}", clauses.join(" AND ")), params)
    }
}

fn build_where(filter: &UsageFilter) -> (String, Vec<Value>) {
    let mut clauses = Vec::new();
    let mut params: Vec<Value> = Vec::new();

    if let Some(ref start) = filter.start_date
        && !start.is_empty()
    {
        params.push(Value::Text(start.clone()));
        clauses.push(format!("local_date >= ?{}", params.len()));
    }
    if let Some(ref end) = filter.end_date
        && !end.is_empty()
    {
        params.push(Value::Text(end.clone()));
        clauses.push(format!("local_date <= ?{}", params.len()));
    }
    if let Some(start_ts) = filter.start_ts_ms {
        params.push(Value::Integer(start_ts));
        clauses.push(format!("timestamp_ms >= ?{}", params.len()));
    }
    if let Some(end_ts) = filter.end_ts_ms {
        params.push(Value::Integer(end_ts));
        clauses.push(format!("timestamp_ms <= ?{}", params.len()));
    }
    if let Some(agent) = filter.agent {
        params.push(Value::Text(agent.as_str().to_owned()));
        clauses.push(format!("agent = ?{}", params.len()));
    }
    if let Some(ref model) = filter.model
        && !model.is_empty()
    {
        params.push(Value::Text(model.clone()));
        clauses.push(format!("model_normalized = ?{}", params.len()));
    }
    if let Some(ref search) = filter.search {
        let trimmed = search.trim();
        if !trimmed.is_empty() {
            let pat = format!("%{}%", trimmed.to_ascii_lowercase());
            params.push(Value::Text(pat));
            let idx = params.len();
            clauses.push(format!(
                "(LOWER(model_normalized) LIKE ?{idx} OR LOWER(session_id) LIKE ?{idx} OR LOWER(COALESCE(project_name, '')) LIKE ?{idx})"
            ));
        }
    }

    if clauses.is_empty() {
        (String::new(), params)
    } else {
        (format!("WHERE {}", clauses.join(" AND ")), params)
    }
}

fn cache_hit_rate(uncached_in: u64, cache_read: u64, cache_write: u64) -> f64 {
    let denom = uncached_in + cache_read + cache_write;
    if denom == 0 {
        0.0
    } else {
        cache_read as f64 / denom as f64
    }
}

impl Storage {
    pub fn query_kpi(&self, filter: &UsageFilter) -> Result<KpiSummary> {
        if can_use_rollup(filter) {
            let (r_where, r_params) = build_rollup_where(filter);
            let r_sql = format!(
                "SELECT
                    COALESCE(SUM(requests), 0),
                    COALESCE(SUM(uncached_input_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0),
                    COALESCE(SUM(cache_write_5m_tokens), 0),
                    COALESCE(SUM(cache_write_1h_tokens), 0),
                    COALESCE(SUM(output_tokens), 0),
                    COALESCE(SUM(reasoning_tokens), 0),
                    COALESCE(SUM(total_tokens), 0),
                    COALESCE(SUM(total_cost_usd), 0.0),
                    COALESCE(SUM(priced_requests), 0),
                    COALESCE(SUM(unpriced_requests), 0)
                 FROM daily_rollups
                 {r_where}"
            );
            let (e_where, e_params) = build_where(filter);
            // Uses covering index `idx_events_session` when unfiltered by date/model, or
            // `idx_events_date_agent` when date-bounded.
            let s_sql = format!(
                "SELECT COUNT(*) FROM (SELECT 1 FROM usage_events {e_where} GROUP BY agent, session_id)"
            );
            let sessions: i64 =
                self.conn
                    .query_row(&s_sql, rusqlite::params_from_iter(e_params), |r| r.get(0))?;
            let mut stmt = self.conn.prepare(&r_sql)?;
            let summary = stmt.query_row(rusqlite::params_from_iter(r_params), |r| {
                let uncached_in = r.get::<_, i64>(1)?.max(0) as u64;
                let cache_read = r.get::<_, i64>(2)?.max(0) as u64;
                let cw5 = r.get::<_, i64>(3)?.max(0) as u64;
                let cw1 = r.get::<_, i64>(4)?.max(0) as u64;
                Ok(KpiSummary {
                    requests: r.get::<_, i64>(0)?.max(0) as u64,
                    sessions: sessions.max(0) as u64,
                    uncached_input_tokens: uncached_in,
                    cache_read_tokens: cache_read,
                    cache_write_5m_tokens: cw5,
                    cache_write_1h_tokens: cw1,
                    output_tokens: r.get::<_, i64>(5)?.max(0) as u64,
                    reasoning_tokens: r.get::<_, i64>(6)?.max(0) as u64,
                    total_tokens: r.get::<_, i64>(7)?.max(0) as u64,
                    cache_hit_rate: cache_hit_rate(uncached_in, cache_read, cw5 + cw1),
                    total_cost_usd: r.get(8)?,
                    priced_requests: r.get::<_, i64>(9)?.max(0) as u64,
                    unpriced_requests: r.get::<_, i64>(10)?.max(0) as u64,
                })
            })?;
            return Ok(summary);
        }

        let (where_sql, params) = build_where(filter);
        let sql = format!(
            "SELECT
                COUNT(*) AS requests,
                COUNT(DISTINCT agent || ':' || session_id) AS sessions,
                COALESCE(SUM(uncached_input_tokens), 0),
                COALESCE(SUM(cache_read_tokens), 0),
                COALESCE(SUM(cache_write_5m_tokens), 0),
                COALESCE(SUM(cache_write_1h_tokens), 0),
                COALESCE(SUM(output_tokens), 0),
                COALESCE(SUM(reasoning_tokens), 0),
                COALESCE(SUM(total_tokens), 0),
                COALESCE(SUM(total_cost_usd), 0.0),
                COALESCE(SUM(CASE WHEN pricing_status = 'unpriced' THEN 0 ELSE 1 END), 0),
                COALESCE(SUM(CASE WHEN pricing_status = 'unpriced' THEN 1 ELSE 0 END), 0)
             FROM usage_events
             {where_sql}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let summary = stmt.query_row(rusqlite::params_from_iter(params), |r| {
            let uncached_in = r.get::<_, i64>(2)?.max(0) as u64;
            let cache_read = r.get::<_, i64>(3)?.max(0) as u64;
            let cw5 = r.get::<_, i64>(4)?.max(0) as u64;
            let cw1 = r.get::<_, i64>(5)?.max(0) as u64;
            Ok(KpiSummary {
                requests: r.get::<_, i64>(0)?.max(0) as u64,
                sessions: r.get::<_, i64>(1)?.max(0) as u64,
                uncached_input_tokens: uncached_in,
                cache_read_tokens: cache_read,
                cache_write_5m_tokens: cw5,
                cache_write_1h_tokens: cw1,
                output_tokens: r.get::<_, i64>(6)?.max(0) as u64,
                reasoning_tokens: r.get::<_, i64>(7)?.max(0) as u64,
                total_tokens: r.get::<_, i64>(8)?.max(0) as u64,
                cache_hit_rate: cache_hit_rate(uncached_in, cache_read, cw5 + cw1),
                total_cost_usd: r.get(9)?,
                priced_requests: r.get::<_, i64>(10)?.max(0) as u64,
                unpriced_requests: r.get::<_, i64>(11)?.max(0) as u64,
            })
        })?;
        Ok(summary)
    }

    pub fn query_daily_usage(&self, filter: &UsageFilter) -> Result<Vec<DailyUsagePoint>> {
        let (sql, params) = if can_use_rollup(filter) {
            let (where_sql, params) = build_rollup_where(filter);
            let sql = format!(
                "SELECT
                    local_date,
                    COALESCE(SUM(requests), 0),
                    COALESCE(SUM(total_tokens), 0),
                    COALESCE(SUM(uncached_input_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0),
                    COALESCE(SUM(cache_write_5m_tokens + cache_write_1h_tokens), 0),
                    COALESCE(SUM(output_tokens), 0),
                    COALESCE(SUM(total_cost_usd), 0.0),
                    COALESCE(SUM(unpriced_requests), 0),
                    COALESCE(SUM(CASE WHEN agent = 'claude' THEN total_tokens ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN agent = 'codex' THEN total_tokens ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN agent = 'agy' THEN total_tokens ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN agent = 'claude' THEN total_cost_usd ELSE 0.0 END), 0.0),
                    COALESCE(SUM(CASE WHEN agent = 'codex' THEN total_cost_usd ELSE 0.0 END), 0.0),
                    COALESCE(SUM(CASE WHEN agent = 'agy' THEN total_cost_usd ELSE 0.0 END), 0.0),
                    COALESCE(SUM(CASE WHEN agent = 'claude' THEN requests ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN agent = 'codex' THEN requests ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN agent = 'agy' THEN requests ELSE 0 END), 0)
                 FROM daily_rollups
                 {where_sql}
                 GROUP BY local_date
                 ORDER BY local_date ASC"
            );
            (sql, params)
        } else {
            let (where_sql, params) = build_where(filter);
            let sql = format!(
                "SELECT
                    local_date,
                    COUNT(*),
                    COALESCE(SUM(total_tokens), 0),
                    COALESCE(SUM(uncached_input_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0),
                    COALESCE(SUM(cache_write_5m_tokens + cache_write_1h_tokens), 0),
                    COALESCE(SUM(output_tokens), 0),
                    COALESCE(SUM(total_cost_usd), 0.0),
                    COALESCE(SUM(CASE WHEN pricing_status = 'unpriced' THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN agent = 'claude' THEN total_tokens ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN agent = 'codex' THEN total_tokens ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN agent = 'agy' THEN total_tokens ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN agent = 'claude' THEN COALESCE(total_cost_usd, 0.0) ELSE 0.0 END), 0.0),
                    COALESCE(SUM(CASE WHEN agent = 'codex' THEN COALESCE(total_cost_usd, 0.0) ELSE 0.0 END), 0.0),
                    COALESCE(SUM(CASE WHEN agent = 'agy' THEN COALESCE(total_cost_usd, 0.0) ELSE 0.0 END), 0.0),
                    COALESCE(SUM(CASE WHEN agent = 'claude' THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN agent = 'codex' THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN agent = 'agy' THEN 1 ELSE 0 END), 0)
                 FROM usage_events
                 {where_sql}
                 GROUP BY local_date
                 ORDER BY local_date ASC"
            );
            (sql, params)
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params), |r| {
            Ok(DailyUsagePoint {
                local_date: r.get(0)?,
                requests: r.get::<_, i64>(1)?.max(0) as u64,
                total_tokens: r.get::<_, i64>(2)?.max(0) as u64,
                uncached_input_tokens: r.get::<_, i64>(3)?.max(0) as u64,
                cache_read_tokens: r.get::<_, i64>(4)?.max(0) as u64,
                cache_write_tokens: r.get::<_, i64>(5)?.max(0) as u64,
                output_tokens: r.get::<_, i64>(6)?.max(0) as u64,
                total_cost_usd: r.get(7)?,
                unpriced_requests: r.get::<_, i64>(8)?.max(0) as u64,
                claude_tokens: r.get::<_, i64>(9)?.max(0) as u64,
                codex_tokens: r.get::<_, i64>(10)?.max(0) as u64,
                agy_tokens: r.get::<_, i64>(11)?.max(0) as u64,
                claude_cost_usd: r.get(12)?,
                codex_cost_usd: r.get(13)?,
                agy_cost_usd: r.get(14)?,
                claude_requests: r.get::<_, i64>(15)?.max(0) as u64,
                codex_requests: r.get::<_, i64>(16)?.max(0) as u64,
                agy_requests: r.get::<_, i64>(17)?.max(0) as u64,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Returns 24 hourly buckets (0..24) for a specific local date `YYYY-MM-DD`,
    /// preserving any agent/model filter from `base_filter`.
    pub fn query_hourly_usage(
        &self,
        local_date: &str,
        base_filter: &UsageFilter,
    ) -> Result<Vec<HourlyUsagePoint>> {
        let mut f = base_filter.clone();
        f.start_date = Some(local_date.to_owned());
        f.end_date = Some(local_date.to_owned());
        let (where_sql, params) = build_where(&f);

        let sql = format!(
            "SELECT
                local_hour,
                COUNT(*),
                COALESCE(SUM(total_tokens), 0),
                COALESCE(SUM(uncached_input_tokens), 0),
                COALESCE(SUM(cache_read_tokens), 0),
                COALESCE(SUM(cache_write_5m_tokens + cache_write_1h_tokens), 0),
                COALESCE(SUM(output_tokens), 0),
                COALESCE(SUM(total_cost_usd), 0.0),
                COALESCE(SUM(CASE WHEN pricing_status = 'unpriced' THEN 1 ELSE 0 END), 0)
             FROM usage_events
             {where_sql}
             GROUP BY local_hour
             ORDER BY local_hour ASC"
        );

        let mut buckets: Vec<HourlyUsagePoint> = (0u8..24)
            .map(|h| HourlyUsagePoint {
                local_hour: h,
                ..Default::default()
            })
            .collect();

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params), |r| {
            let h = r.get::<_, i64>(0)?.clamp(0, 23) as u8;
            Ok(HourlyUsagePoint {
                local_hour: h,
                requests: r.get::<_, i64>(1)?.max(0) as u64,
                total_tokens: r.get::<_, i64>(2)?.max(0) as u64,
                uncached_input_tokens: r.get::<_, i64>(3)?.max(0) as u64,
                cache_read_tokens: r.get::<_, i64>(4)?.max(0) as u64,
                cache_write_tokens: r.get::<_, i64>(5)?.max(0) as u64,
                output_tokens: r.get::<_, i64>(6)?.max(0) as u64,
                total_cost_usd: r.get(7)?,
                unpriced_requests: r.get::<_, i64>(8)?.max(0) as u64,
            })
        })?;
        for r in rows {
            let pt = r?;
            let idx = pt.local_hour as usize;
            buckets[idx] = pt;
        }
        Ok(buckets)
    }

    pub fn query_agent_breakdown(&self, filter: &UsageFilter) -> Result<Vec<AgentBreakdown>> {
        if can_use_rollup(filter) {
            let (e_where, e_params) = build_where(filter);
            let s_sql = format!(
                "SELECT agent, COUNT(*)
                 FROM (SELECT agent, session_id FROM usage_events {e_where} GROUP BY agent, session_id)
                 GROUP BY agent"
            );
            let mut session_counts: HashMap<String, u64> = HashMap::new();
            {
                let mut sstmt = self.conn.prepare(&s_sql)?;
                let srows = sstmt.query_map(rusqlite::params_from_iter(e_params), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u64))
                })?;
                for sr in srows {
                    let (a, c) = sr?;
                    session_counts.insert(a, c);
                }
            }

            let (r_where, r_params) = build_rollup_where(filter);
            let r_sql = format!(
                "SELECT
                    agent,
                    COALESCE(SUM(requests), 0),
                    COALESCE(SUM(total_tokens), 0),
                    COALESCE(SUM(uncached_input_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0),
                    COALESCE(SUM(cache_write_5m_tokens + cache_write_1h_tokens), 0),
                    COALESCE(SUM(total_cost_usd), 0.0),
                    COALESCE(SUM(unpriced_requests), 0)
                 FROM daily_rollups
                 {r_where}
                 GROUP BY agent
                 ORDER BY SUM(total_tokens) DESC"
            );
            let mut stmt = self.conn.prepare(&r_sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(r_params), |r| {
                let agent_str: String = r.get(0)?;
                let uncached_in = r.get::<_, i64>(3)?.max(0) as u64;
                let cache_read = r.get::<_, i64>(4)?.max(0) as u64;
                let cache_write = r.get::<_, i64>(5)?.max(0) as u64;
                let sess = session_counts.get(&agent_str).copied().unwrap_or(0);
                Ok(AgentBreakdown {
                    agent: AgentKind::from_str_opt(&agent_str).unwrap_or(AgentKind::Claude),
                    requests: r.get::<_, i64>(1)?.max(0) as u64,
                    sessions: sess,
                    total_tokens: r.get::<_, i64>(2)?.max(0) as u64,
                    cache_read_tokens: cache_read,
                    cache_hit_rate: cache_hit_rate(uncached_in, cache_read, cache_write),
                    total_cost_usd: r.get(6)?,
                    unpriced_requests: r.get::<_, i64>(7)?.max(0) as u64,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            return Ok(out);
        }

        let (where_sql, params) = build_where(filter);
        let sql = format!(
            "SELECT
                agent,
                COUNT(*),
                COUNT(DISTINCT session_id),
                COALESCE(SUM(total_tokens), 0),
                COALESCE(SUM(uncached_input_tokens), 0),
                COALESCE(SUM(cache_read_tokens), 0),
                COALESCE(SUM(cache_write_5m_tokens + cache_write_1h_tokens), 0),
                COALESCE(SUM(total_cost_usd), 0.0),
                COALESCE(SUM(CASE WHEN pricing_status = 'unpriced' THEN 1 ELSE 0 END), 0)
             FROM usage_events
             {where_sql}
             GROUP BY agent
             ORDER BY SUM(total_tokens) DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params), |r| {
            let agent_str: String = r.get(0)?;
            let uncached_in = r.get::<_, i64>(4)?.max(0) as u64;
            let cache_read = r.get::<_, i64>(5)?.max(0) as u64;
            let cache_write = r.get::<_, i64>(6)?.max(0) as u64;
            Ok(AgentBreakdown {
                agent: AgentKind::from_str_opt(&agent_str).unwrap_or(AgentKind::Claude),
                requests: r.get::<_, i64>(1)?.max(0) as u64,
                sessions: r.get::<_, i64>(2)?.max(0) as u64,
                total_tokens: r.get::<_, i64>(3)?.max(0) as u64,
                cache_read_tokens: cache_read,
                cache_hit_rate: cache_hit_rate(uncached_in, cache_read, cache_write),
                total_cost_usd: r.get(7)?,
                unpriced_requests: r.get::<_, i64>(8)?.max(0) as u64,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn query_model_breakdown(&self, filter: &UsageFilter) -> Result<Vec<ModelBreakdown>> {
        let (sql, params) = if can_use_rollup(filter) {
            let (where_sql, params) = build_rollup_where(filter);
            let sql = format!(
                "SELECT
                    model_normalized,
                    GROUP_CONCAT(DISTINCT agent),
                    COALESCE(SUM(requests), 0),
                    COALESCE(SUM(uncached_input_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0),
                    COALESCE(SUM(cache_write_5m_tokens + cache_write_1h_tokens), 0),
                    COALESCE(SUM(output_tokens), 0),
                    COALESCE(SUM(total_tokens), 0),
                    COALESCE(SUM(total_cost_usd), 0.0),
                    COALESCE(SUM(priced_requests), 0),
                    COALESCE(SUM(unpriced_requests), 0),
                    MAX(matched_pricing_key)
                 FROM daily_rollups
                 {where_sql}
                 GROUP BY model_normalized
                 ORDER BY SUM(total_tokens) DESC"
            );
            (sql, params)
        } else {
            let (where_sql, params) = build_where(filter);
            let sql = format!(
                "SELECT
                    model_normalized,
                    GROUP_CONCAT(DISTINCT agent),
                    COUNT(*),
                    COALESCE(SUM(uncached_input_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0),
                    COALESCE(SUM(cache_write_5m_tokens + cache_write_1h_tokens), 0),
                    COALESCE(SUM(output_tokens), 0),
                    COALESCE(SUM(total_tokens), 0),
                    COALESCE(SUM(total_cost_usd), 0.0),
                    COALESCE(SUM(CASE WHEN pricing_status = 'unpriced' THEN 0 ELSE 1 END), 0),
                    COALESCE(SUM(CASE WHEN pricing_status = 'unpriced' THEN 1 ELSE 0 END), 0),
                    MAX(matched_pricing_key)
                 FROM usage_events
                 {where_sql}
                 GROUP BY model_normalized
                 ORDER BY SUM(total_tokens) DESC"
            );
            (sql, params)
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params), |r| {
            let agents_csv: String = r.get(1)?;
            let mut agents: Vec<AgentKind> = agents_csv
                .split(',')
                .filter_map(AgentKind::from_str_opt)
                .collect();
            agents.sort();
            agents.dedup();
            let uncached_in = r.get::<_, i64>(3)?.max(0) as u64;
            let cache_read = r.get::<_, i64>(4)?.max(0) as u64;
            let cache_write = r.get::<_, i64>(5)?.max(0) as u64;
            Ok(ModelBreakdown {
                model_normalized: r.get(0)?,
                agents,
                requests: r.get::<_, i64>(2)?.max(0) as u64,
                uncached_input_tokens: uncached_in,
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                output_tokens: r.get::<_, i64>(6)?.max(0) as u64,
                total_tokens: r.get::<_, i64>(7)?.max(0) as u64,
                cache_hit_rate: cache_hit_rate(uncached_in, cache_read, cache_write),
                total_cost_usd: r.get(8)?,
                priced_requests: r.get::<_, i64>(9)?.max(0) as u64,
                unpriced_requests: r.get::<_, i64>(10)?.max(0) as u64,
                matched_pricing_key: r.get(11)?,
                release_date: None,
                median_tps: None,
                median_ttft_ms: None,
                speed_samples: 0,
                speed_estimated: false,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        if !out.is_empty() {
            let perf_map = self.query_model_perf_stats(filter)?;
            let mut meta_stmt = self.conn.prepare(
                "SELECT provider_id, release_date
                 FROM model_pricing_cache
                 WHERE model_id = ?1
                 LIMIT 20",
            )?;
            for m in &mut out {
                if let Some(p) = perf_map.get(&m.model_normalized) {
                    m.median_tps = p.median_tps;
                    m.median_ttft_ms = p.median_ttft_ms;
                    m.speed_samples = p.speed_samples;
                    m.speed_estimated = p.speed_estimated;
                }
                let (_, rd) = resolve_model_catalog_meta(&mut meta_stmt, &m.model_normalized)?;
                m.release_date = rd;
            }
        }
        Ok(out)
    }

    fn query_model_perf_stats(
        &self,
        filter: &UsageFilter,
    ) -> Result<HashMap<String, ModelPerfStats>> {
        let (where_sql, params) = build_where(filter);
        let perf_cond = if where_sql.is_empty() {
            "WHERE (duration_ms IS NOT NULL OR ttft_ms IS NOT NULL)".to_owned()
        } else {
            format!("{where_sql} AND (duration_ms IS NOT NULL OR ttft_ms IS NOT NULL)")
        };
        let sql = format!(
            "SELECT model_normalized, output_tokens, duration_ms, ttft_ms, speed_estimated
             FROM usage_events
             {perf_cond}"
        );

        #[derive(Default)]
        struct Accum {
            exact_tps: Vec<f64>,
            est_tps: Vec<f64>,
            ttfts: Vec<i64>,
        }

        let mut buckets: HashMap<String, Accum> = HashMap::new();
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?.max(0) as u64,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, i64>(4)? != 0,
            ))
        })?;

        for row in rows {
            let (model, out_tok, dur_ms, ttft_ms, estimated) = row?;
            let acc = buckets.entry(model).or_default();
            if let Some(tps) = compute_output_tps(out_tok, dur_ms, estimated) {
                if estimated {
                    acc.est_tps.push(tps);
                } else {
                    acc.exact_tps.push(tps);
                }
            }
            if let Some(t) = sanitize_ttft_ms(ttft_ms) {
                acc.ttfts.push(t);
            }
        }

        let mut out = HashMap::with_capacity(buckets.len());
        for (model, mut acc) in buckets {
            let (median_tps, speed_samples, speed_estimated) = if !acc.exact_tps.is_empty() {
                let n = acc.exact_tps.len() as u64;
                (Some(median_f64(&mut acc.exact_tps)), n, false)
            } else if !acc.est_tps.is_empty() {
                let n = acc.est_tps.len() as u64;
                (Some(median_f64(&mut acc.est_tps)), n, true)
            } else {
                (None, 0, false)
            };
            let median_ttft_ms = if !acc.ttfts.is_empty() {
                Some(median_i64(&mut acc.ttfts))
            } else {
                None
            };
            out.insert(
                model,
                ModelPerfStats {
                    median_tps,
                    median_ttft_ms,
                    speed_samples,
                    speed_estimated,
                },
            );
        }
        Ok(out)
    }

    pub fn query_sessions(
        &self,
        filter: &UsageFilter,
        sort: SessionSort,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<SessionRow>, usize)> {
        let mut clauses = Vec::new();
        let mut sub_clauses = Vec::new();
        let mut params: Vec<Value> = Vec::new();

        if let Some(ref start) = filter.start_date
            && !start.is_empty()
        {
            params.push(Value::Text(start.clone()));
            let idx = params.len();
            clauses.push(format!("u.local_date >= ?{idx}"));
            sub_clauses.push(format!("u2.local_date >= ?{idx}"));
        }
        if let Some(ref end) = filter.end_date
            && !end.is_empty()
        {
            params.push(Value::Text(end.clone()));
            let idx = params.len();
            clauses.push(format!("u.local_date <= ?{idx}"));
            sub_clauses.push(format!("u2.local_date <= ?{idx}"));
        }
        if let Some(start_ts) = filter.start_ts_ms {
            params.push(Value::Integer(start_ts));
            let idx = params.len();
            clauses.push(format!("u.timestamp_ms >= ?{idx}"));
            sub_clauses.push(format!("u2.timestamp_ms >= ?{idx}"));
        }
        if let Some(end_ts) = filter.end_ts_ms {
            params.push(Value::Integer(end_ts));
            let idx = params.len();
            clauses.push(format!("u.timestamp_ms <= ?{idx}"));
            sub_clauses.push(format!("u2.timestamp_ms <= ?{idx}"));
        }
        if let Some(agent) = filter.agent {
            params.push(Value::Text(agent.as_str().to_owned()));
            clauses.push(format!("u.agent = ?{}", params.len()));
        }
        if let Some(ref model) = filter.model
            && !model.is_empty()
        {
            params.push(Value::Text(model.clone()));
            let idx = params.len();
            clauses.push(format!("u.model_normalized = ?{idx}"));
            sub_clauses.push(format!("u2.model_normalized = ?{idx}"));
        }
        if let Some(ref search) = filter.search {
            let trimmed = search.trim();
            if !trimmed.is_empty() {
                let pat = format!("%{}%", trimmed.to_ascii_lowercase());
                params.push(Value::Text(pat));
                let idx = params.len();
                clauses.push(format!(
                    "(LOWER(u.model_normalized) LIKE ?{idx}
                      OR LOWER(u.model_raw) LIKE ?{idx}
                      OR LOWER(COALESCE(u.project_name, '')) LIKE ?{idx}
                      OR LOWER(COALESCE(sm.project_name, '')) LIKE ?{idx}
                      OR LOWER(COALESCE(sm.title, '')) LIKE ?{idx}
                      OR LOWER(u.session_id) LIKE ?{idx})"
                ));
            }
        }
        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };

        let count_sql = format!(
            "SELECT COUNT(*) FROM (
                SELECT 1
                FROM usage_events u
                LEFT JOIN session_meta sm ON sm.agent = u.agent AND sm.session_id = u.session_id
                {where_sql}
                GROUP BY u.agent, u.session_id
            )"
        );
        let total_count: i64 = self.conn.query_row(
            &count_sql,
            rusqlite::params_from_iter(params.clone()),
            |r| r.get(0),
        )?;

        let dir = sort.dir.sql();
        let order_by = match sort.col {
            SessionSortCol::LastActive => format!("MAX(u.timestamp_ms) {dir}, u.session_id DESC"),
            SessionSortCol::Requests => format!("COUNT(*) {dir}, MAX(u.timestamp_ms) DESC"),
            SessionSortCol::TotalTokens => {
                format!("SUM(u.total_tokens) {dir}, MAX(u.timestamp_ms) DESC")
            }
            SessionSortCol::CacheHitRate => format!(
                "CASE WHEN SUM(u.uncached_input_tokens + u.cache_read_tokens + u.cache_write_5m_tokens + u.cache_write_1h_tokens) > 0 \
                 THEN CAST(SUM(u.cache_read_tokens) AS REAL) / SUM(u.uncached_input_tokens + u.cache_read_tokens + u.cache_write_5m_tokens + u.cache_write_1h_tokens) \
                 ELSE 0.0 END {dir}, SUM(u.total_tokens) DESC"
            ),
            SessionSortCol::Cost => format!(
                "CASE WHEN SUM(CASE WHEN u.pricing_status = 'unpriced' THEN 1 ELSE 0 END) = COUNT(*) THEN 1 ELSE 0 END ASC, \
                 COALESCE(SUM(u.total_cost_usd), 0.0) {dir}, SUM(u.total_tokens) DESC"
            ),
        };

        let mut page_params = params;
        page_params.push(Value::Integer(limit as i64));
        let lim_idx = page_params.len();
        page_params.push(Value::Integer(offset as i64));
        let off_idx = page_params.len();

        let sub_and_sql = if sub_clauses.is_empty() {
            String::new()
        } else {
            format!(" AND {}", sub_clauses.join(" AND "))
        };

        let sql = format!(
            "WITH paged AS (
                SELECT
                    u.agent,
                    u.session_id,
                    COALESCE(MAX(sm.project_name), MAX(u.project_name)) AS project_name,
                    MAX(sm.title) AS title,
                    MIN(u.timestamp_ms) AS first_ts_ms,
                    MAX(u.timestamp_ms) AS last_ts_ms,
                    COUNT(*) AS requests,
                    MAX(u.model_normalized) AS fallback_model,
                    COALESCE(SUM(u.total_tokens), 0) AS total_tokens,
                    COALESCE(SUM(u.uncached_input_tokens), 0) AS uncached_input_tokens,
                    COALESCE(SUM(u.cache_read_tokens), 0) AS cache_read_tokens,
                    COALESCE(SUM(u.cache_write_5m_tokens + u.cache_write_1h_tokens), 0) AS cache_write_tokens,
                    COALESCE(SUM(u.total_cost_usd), 0.0) AS total_cost_usd,
                    COALESCE(SUM(CASE WHEN u.pricing_status = 'unpriced' THEN 1 ELSE 0 END), 0) AS unpriced_requests
                FROM usage_events u
                LEFT JOIN session_meta sm ON sm.agent = u.agent AND sm.session_id = u.session_id
                {where_sql}
                GROUP BY u.agent, u.session_id
                ORDER BY {order_by}
                LIMIT ?{lim_idx} OFFSET ?{off_idx}
            )
            SELECT
                p.agent,
                p.session_id,
                p.project_name,
                p.title,
                p.first_ts_ms,
                p.last_ts_ms,
                p.requests,
                COALESCE((
                    SELECT u2.model_normalized
                    FROM usage_events u2
                    WHERE u2.agent = p.agent AND u2.session_id = p.session_id {sub_and_sql}
                    GROUP BY u2.model_normalized
                    ORDER BY SUM(u2.total_tokens) DESC, COUNT(*) DESC, u2.model_normalized ASC
                    LIMIT 1
                ), p.fallback_model),
                p.total_tokens,
                p.uncached_input_tokens,
                p.cache_read_tokens,
                p.cache_write_tokens,
                p.total_cost_usd,
                p.unpriced_requests
            FROM paged p"
        );

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(page_params), |r| {
            let agent_str: String = r.get(0)?;
            let uncached_in = r.get::<_, i64>(9)?.max(0) as u64;
            let cache_read = r.get::<_, i64>(10)?.max(0) as u64;
            let cache_write = r.get::<_, i64>(11)?.max(0) as u64;
            Ok(SessionRow {
                agent: AgentKind::from_str_opt(&agent_str).unwrap_or(AgentKind::Claude),
                session_id: r.get(1)?,
                project_name: r.get(2)?,
                session_title: r.get(3)?,
                first_ts_ms: r.get(4)?,
                last_ts_ms: r.get(5)?,
                requests: r.get::<_, i64>(6)?.max(0) as u64,
                primary_model: r.get(7)?,
                total_tokens: r.get::<_, i64>(8)?.max(0) as u64,
                cache_read_tokens: cache_read,
                cache_hit_rate: cache_hit_rate(uncached_in, cache_read, cache_write),
                total_cost_usd: r.get(12)?,
                unpriced_requests: r.get::<_, i64>(13)?.max(0) as u64,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok((out, total_count.max(0) as usize))
    }

    pub fn query_projects(
        &self,
        filter: &UsageFilter,
        sort: ProjectSort,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<ProjectRow>, usize)> {
        let mut clauses = Vec::new();
        let mut sub_clauses = Vec::new();
        let mut params: Vec<Value> = Vec::new();

        if let Some(ref start) = filter.start_date
            && !start.is_empty()
        {
            params.push(Value::Text(start.clone()));
            let idx = params.len();
            clauses.push(format!("u.local_date >= ?{idx}"));
            sub_clauses.push(format!("u2.local_date >= ?{idx}"));
        }
        if let Some(ref end) = filter.end_date
            && !end.is_empty()
        {
            params.push(Value::Text(end.clone()));
            let idx = params.len();
            clauses.push(format!("u.local_date <= ?{idx}"));
            sub_clauses.push(format!("u2.local_date <= ?{idx}"));
        }
        if let Some(start_ts) = filter.start_ts_ms {
            params.push(Value::Integer(start_ts));
            let idx = params.len();
            clauses.push(format!("u.timestamp_ms >= ?{idx}"));
            sub_clauses.push(format!("u2.timestamp_ms >= ?{idx}"));
        }
        if let Some(end_ts) = filter.end_ts_ms {
            params.push(Value::Integer(end_ts));
            let idx = params.len();
            clauses.push(format!("u.timestamp_ms <= ?{idx}"));
            sub_clauses.push(format!("u2.timestamp_ms <= ?{idx}"));
        }
        if let Some(agent) = filter.agent {
            params.push(Value::Text(agent.as_str().to_owned()));
            clauses.push(format!("u.agent = ?{}", params.len()));
        }
        if let Some(ref model) = filter.model
            && !model.is_empty()
        {
            params.push(Value::Text(model.clone()));
            let idx = params.len();
            clauses.push(format!("u.model_normalized = ?{idx}"));
            sub_clauses.push(format!("u2.model_normalized = ?{idx}"));
        }
        if let Some(ref search) = filter.search {
            let trimmed = search.trim();
            if !trimmed.is_empty() {
                let pat = format!("%{}%", trimmed.to_ascii_lowercase());
                params.push(Value::Text(pat));
                let idx = params.len();
                clauses.push(format!(
                    "(LOWER(COALESCE(u.project_name, '')) LIKE ?{idx}
                      OR LOWER(COALESCE(sm.project_name, '')) LIKE ?{idx}
                      OR LOWER(u.model_normalized) LIKE ?{idx}
                      OR LOWER(COALESCE(sm.title, '')) LIKE ?{idx})"
                ));
            }
        }
        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };

        let proj_expr =
            "COALESCE(NULLIF(TRIM(u.project_name), ''), NULLIF(TRIM(sm.project_name), ''))";
        let group_expr = format!("LOWER(COALESCE({proj_expr}, ''))");

        let count_sql = format!(
            "SELECT COUNT(*) FROM (
                SELECT 1
                FROM usage_events u
                LEFT JOIN session_meta sm ON sm.agent = u.agent AND sm.session_id = u.session_id
                {where_sql}
                GROUP BY {group_expr}
            )"
        );
        let total_count: i64 = self.conn.query_row(
            &count_sql,
            rusqlite::params_from_iter(params.clone()),
            |r| r.get(0),
        )?;

        let dir = sort.dir.sql();
        let order_by = match sort.col {
            ProjectSortCol::LastActive => {
                format!("MAX(u.timestamp_ms) {dir}, SUM(u.total_tokens) DESC")
            }
            ProjectSortCol::Sessions => format!(
                "COUNT(DISTINCT u.agent || ':' || u.session_id) {dir}, MAX(u.timestamp_ms) DESC"
            ),
            ProjectSortCol::Requests => format!("COUNT(*) {dir}, MAX(u.timestamp_ms) DESC"),
            ProjectSortCol::TotalTokens => {
                format!("SUM(u.total_tokens) {dir}, MAX(u.timestamp_ms) DESC")
            }
            ProjectSortCol::CacheHitRate => format!(
                "CASE WHEN SUM(u.uncached_input_tokens + u.cache_read_tokens + u.cache_write_5m_tokens + u.cache_write_1h_tokens) > 0 \
                 THEN CAST(SUM(u.cache_read_tokens) AS REAL) / SUM(u.uncached_input_tokens + u.cache_read_tokens + u.cache_write_5m_tokens + u.cache_write_1h_tokens) \
                 ELSE 0.0 END {dir}, SUM(u.total_tokens) DESC"
            ),
            ProjectSortCol::Cost => format!(
                "CASE WHEN SUM(CASE WHEN u.pricing_status = 'unpriced' THEN 1 ELSE 0 END) = COUNT(*) THEN 1 ELSE 0 END ASC, \
                 COALESCE(SUM(u.total_cost_usd), 0.0) {dir}, SUM(u.total_tokens) DESC"
            ),
        };

        let mut page_params = params;
        page_params.push(Value::Integer(limit as i64));
        let lim_idx = page_params.len();
        page_params.push(Value::Integer(offset as i64));
        let off_idx = page_params.len();

        let sql = format!(
            "SELECT
                MAX({proj_expr}) AS display_project,
                GROUP_CONCAT(DISTINCT u.agent) AS agents_csv,
                MAX(u.timestamp_ms) AS last_ts,
                COUNT(DISTINCT u.agent || ':' || u.session_id) AS session_cnt,
                COUNT(*) AS req_cnt,
                COALESCE(SUM(u.uncached_input_tokens), 0),
                COALESCE(SUM(u.cache_read_tokens), 0),
                COALESCE(SUM(u.cache_write_5m_tokens + u.cache_write_1h_tokens), 0),
                COALESCE(SUM(u.output_tokens), 0),
                COALESCE(SUM(u.total_tokens), 0),
                COALESCE(SUM(u.total_cost_usd), 0.0),
                COALESCE(SUM(CASE WHEN u.pricing_status = 'unpriced' THEN 1 ELSE 0 END), 0)
             FROM usage_events u
             LEFT JOIN session_meta sm ON sm.agent = u.agent AND sm.session_id = u.session_id
             {where_sql}
             GROUP BY {group_expr}
             ORDER BY {order_by}
             LIMIT ?{lim_idx} OFFSET ?{off_idx}"
        );

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(page_params), |r| {
            let project_name: Option<String> = r
                .get::<_, Option<String>>(0)?
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let agents_csv: Option<String> = r.get(1)?;
            let mut agents: Vec<AgentKind> = agents_csv
                .unwrap_or_default()
                .split(',')
                .filter_map(AgentKind::from_str_opt)
                .collect();
            agents.sort_by_key(|a| match a {
                AgentKind::Claude => 0,
                AgentKind::Codex => 1,
                AgentKind::Agy => 2,
            });
            agents.dedup();
            let uncached_in = r.get::<_, i64>(5)?.max(0) as u64;
            let cache_read = r.get::<_, i64>(6)?.max(0) as u64;
            let cache_write = r.get::<_, i64>(7)?.max(0) as u64;
            Ok(ProjectRow {
                project_name,
                agents,
                last_ts_ms: r.get(2)?,
                sessions: r.get::<_, i64>(3)?.max(0) as u64,
                requests: r.get::<_, i64>(4)?.max(0) as u64,
                uncached_input_tokens: uncached_in,
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                output_tokens: r.get::<_, i64>(8)?.max(0) as u64,
                total_tokens: r.get::<_, i64>(9)?.max(0) as u64,
                cache_hit_rate: cache_hit_rate(uncached_in, cache_read, cache_write),
                total_cost_usd: r.get(10)?,
                unpriced_requests: r.get::<_, i64>(11)?.max(0) as u64,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok((out, total_count.max(0) as usize))
    }

    pub fn query_requests(
        &self,
        filter: &UsageFilter,
        sort: RequestSort,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<RequestRow>, usize)> {
        let (where_sql, params) = build_where(filter);

        let count_sql = format!("SELECT COUNT(*) FROM usage_events {where_sql}");
        let total_count: i64 = self.conn.query_row(
            &count_sql,
            rusqlite::params_from_iter(params.clone()),
            |r| r.get(0),
        )?;

        let dir = sort.dir.sql();
        let order_by = match sort.col {
            RequestSortCol::Timestamp => format!("timestamp_ms {dir}, id {dir}"),
            RequestSortCol::UncachedInput => {
                format!("uncached_input_tokens {dir}, timestamp_ms DESC")
            }
            RequestSortCol::CacheRead => format!("cache_read_tokens {dir}, timestamp_ms DESC"),
            RequestSortCol::CacheWrite => {
                format!("(cache_write_5m_tokens + cache_write_1h_tokens) {dir}, timestamp_ms DESC")
            }
            RequestSortCol::Output => format!("output_tokens {dir}, timestamp_ms DESC"),
            RequestSortCol::Ttft => format!(
                "CASE WHEN ttft_ms IS NOT NULL AND ttft_ms >= {MIN_TTFT_MS} AND ttft_ms <= {MAX_TTFT_MS} THEN 0 ELSE 1 END ASC, \
                 ttft_ms {dir}, timestamp_ms DESC"
            ),
            RequestSortCol::TotalDuration => {
                let expr = "(CASE \
                    WHEN agent = 'agy' THEN COALESCE(duration_ms, ttft_ms) \
                    WHEN speed_estimated != 0 THEN duration_ms \
                    WHEN ttft_ms IS NOT NULL AND duration_ms IS NOT NULL THEN (ttft_ms + duration_ms) \
                    ELSE COALESCE(duration_ms, ttft_ms) \
                END)";
                format!(
                    "CASE WHEN {expr} IS NOT NULL AND {expr} > 0 AND {expr} <= 600000 THEN 0 ELSE 1 END ASC, \
                     CASE WHEN {expr} IS NOT NULL AND {expr} > 0 AND {expr} <= 600000 THEN {expr} ELSE NULL END {dir}, \
                     timestamp_ms DESC"
                )
            }
            RequestSortCol::Speed => {
                let valid = format!(
                    "duration_ms IS NOT NULL \
                     AND ((speed_estimated = 0 AND output_tokens >= {MIN_STREAM_OUTPUT_TOKENS} AND duration_ms >= 100) \
                       OR (speed_estimated != 0 AND output_tokens >= {MIN_ESTIMATED_OUTPUT_TOKENS} AND duration_ms >= 200)) \
                     AND (CAST(output_tokens AS REAL) * 1000.0 / duration_ms) >= 1.0 \
                     AND (CAST(output_tokens AS REAL) * 1000.0 / duration_ms) <= {MAX_VALID_TPS}"
                );
                format!(
                    "CASE WHEN ({valid}) THEN 0 ELSE 1 END ASC, \
                     CASE WHEN ({valid}) THEN (CAST(output_tokens AS REAL) * 1000.0 / duration_ms) ELSE NULL END {dir}, \
                     timestamp_ms DESC"
                )
            }
            RequestSortCol::Cost => format!(
                "CASE WHEN pricing_status != 'unpriced' AND total_cost_usd IS NOT NULL THEN 0 ELSE 1 END ASC, \
                 total_cost_usd {dir}, total_tokens DESC"
            ),
        };

        let mut page_params = params;
        page_params.push(Value::Integer(limit as i64));
        let lim_idx = page_params.len();
        page_params.push(Value::Integer(offset as i64));
        let off_idx = page_params.len();

        let sql = format!(
            "SELECT
                id, agent, session_id, project_name, timestamp_ms, local_date, local_hour,
                model_raw, model_normalized,
                uncached_input_tokens, cache_read_tokens,
                (cache_write_5m_tokens + cache_write_1h_tokens),
                output_tokens, reasoning_tokens, total_tokens,
                total_cost_usd, pricing_status,
                ttft_ms, duration_ms, speed_estimated
             FROM usage_events
             {where_sql}
             ORDER BY {order_by}
             LIMIT ?{lim_idx} OFFSET ?{off_idx}"
        );

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(page_params), |r| {
            let agent_str: String = r.get(1)?;
            let status_str: String = r.get(16)?;
            let agent = AgentKind::from_str_opt(&agent_str).unwrap_or(AgentKind::Claude);
            let output_tokens = r.get::<_, i64>(12)?.max(0) as u64;
            let ttft_ms = sanitize_ttft_ms(r.get::<_, Option<i64>>(17)?);
            let duration_ms = r.get::<_, Option<i64>>(18)?;
            let speed_estimated = r.get::<_, i64>(19)? != 0;
            let total_duration_ms =
                compute_total_duration_ms(agent, ttft_ms, duration_ms, speed_estimated);
            let output_tps = compute_output_tps(output_tokens, duration_ms, speed_estimated);
            Ok(RequestRow {
                id: r.get(0)?,
                agent,
                session_id: r.get(2)?,
                project_name: r.get(3)?,
                timestamp_ms: r.get(4)?,
                local_date: r.get(5)?,
                local_hour: r.get::<_, i64>(6)?.clamp(0, 23) as u8,
                model_raw: r.get(7)?,
                model_normalized: r.get(8)?,
                uncached_input_tokens: r.get::<_, i64>(9)?.max(0) as u64,
                cache_read_tokens: r.get::<_, i64>(10)?.max(0) as u64,
                cache_write_tokens: r.get::<_, i64>(11)?.max(0) as u64,
                output_tokens,
                reasoning_tokens: r.get::<_, i64>(13)?.max(0) as u64,
                total_tokens: r.get::<_, i64>(14)?.max(0) as u64,
                total_cost_usd: r.get(15)?,
                pricing_status: PricingStatus::from_str_lossy(&status_str),
                ttft_ms,
                duration_ms,
                total_duration_ms,
                output_tps,
                speed_estimated,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok((out, total_count.max(0) as usize))
    }

    /// Returns the current maximum `usage_events.id` in O(1) via the primary key index.
    pub fn query_latest_request_id(&self) -> Result<i64> {
        let id: i64 =
            self.conn
                .query_row("SELECT COALESCE(MAX(id), 0) FROM usage_events", [], |r| {
                    r.get(0)
                })?;
        Ok(id)
    }

    /// Returns up to `limit` newly inserted `usage_events.id` values strictly greater than `after_id`.
    pub fn query_request_ids_after(&self, after_id: i64, limit: usize) -> Result<Vec<i64>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM usage_events WHERE id > ?1 ORDER BY id DESC LIMIT ?2")?;
        let rows = stmt.query_map(rusqlite::params![after_id, limit as i64], |r| {
            r.get::<_, i64>(0)
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Returns the exact count of newly inserted `usage_events` rows with `id > after_id`.
    pub fn query_request_count_after(&self, after_id: i64) -> Result<usize> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM usage_events WHERE id > ?1",
            rusqlite::params![after_id],
            |r| r.get(0),
        )?;
        Ok(n.max(0) as usize)
    }

    pub fn query_distinct_models(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT model_normalized
             FROM daily_rollups
             GROUP BY model_normalized
             ORDER BY SUM(total_tokens) DESC",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Returns all observed models with inferred vendor names and per-app token totals
    /// so the model dropdown can group by vendor and narrow dynamically by selected app.
    pub fn query_model_filter_entries(&self) -> Result<Vec<ModelFilterEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT model_normalized, agent, COALESCE(SUM(total_tokens), 0)
             FROM daily_rollups
             GROUP BY model_normalized, agent",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?.max(0) as u64,
            ))
        })?;

        let mut by_model: HashMap<String, (Vec<(AgentKind, u64)>, u64)> = HashMap::new();
        for r in rows {
            let (model, agent_str, toks) = r?;
            let entry = by_model.entry(model).or_insert_with(|| (Vec::new(), 0));
            entry.1 = entry.1.saturating_add(toks);
            if let Some(kind) = AgentKind::from_str_opt(&agent_str) {
                entry.0.push((kind, toks));
            }
        }

        let mut meta_stmt = self.conn.prepare(
            "SELECT provider_id, release_date
             FROM model_pricing_cache
             WHERE model_id = ?1
             LIMIT 20",
        )?;

        let mut out = Vec::with_capacity(by_model.len());
        for (model_normalized, (mut agent_tokens, total_tokens)) in by_model {
            agent_tokens.sort_by_key(|a| std::cmp::Reverse(a.1));
            let (vendor, release_date) =
                resolve_model_catalog_meta(&mut meta_stmt, &model_normalized)?;

            out.push(ModelFilterEntry {
                model_normalized,
                vendor,
                release_date,
                agent_tokens,
                total_tokens,
            });
        }

        out.sort_by(|a, b| {
            b.total_tokens
                .cmp(&a.total_tokens)
                .then_with(|| a.model_normalized.cmp(&b.model_normalized))
        });
        Ok(out)
    }

    pub fn query_agent_diagnostics(
        &self,
        root_map: &[(AgentKind, Vec<String>)],
    ) -> Result<Vec<AgentScanDiagnostic>> {
        let mut out = Vec::new();
        for (agent, roots) in root_map {
            let files_indexed: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM ingest_cursors WHERE agent = ?1",
                rusqlite::params![agent.as_str()],
                |r| r.get(0),
            )?;
            let total_events: i64 = self.conn.query_row(
                "SELECT COALESCE(SUM(requests), 0) FROM daily_rollups WHERE agent = ?1",
                rusqlite::params![agent.as_str()],
                |r| r.get(0),
            )?;
            // Uses covering index `idx_events_agent_ts(agent, timestamp_ms DESC)` for O(log N) max lookup.
            let last_event_ms: Option<i64> = self.conn.query_row(
                "SELECT MAX(timestamp_ms) FROM usage_events WHERE agent = ?1",
                rusqlite::params![agent.as_str()],
                |r| r.get(0),
            )?;
            out.push(AgentScanDiagnostic {
                agent: *agent,
                root_paths: roots.clone(),
                files_indexed: files_indexed.max(0) as u64,
                total_events: total_events.max(0) as u64,
                last_event_ms,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ParsedEvent, PricedCost, SortDir};

    #[test]
    fn filters_events_by_minute_precision_timestamp_range() {
        let mut storage = Storage::open_in_memory().unwrap();
        let mk = |id: &str, ts_ms: i64| {
            (
                ParsedEvent {
                    agent: AgentKind::Claude,
                    dedup_key: id.to_owned(),
                    session_id: "sess-1".to_owned(),
                    project_name: None,
                    timestamp_ms: ts_ms,
                    local_date: "2026-12-15".to_owned(),
                    local_hour: 10,
                    model_raw: "claude-opus-5-5".to_owned(),
                    model_normalized: "claude-opus-5-5".to_owned(),
                    uncached_input_tokens: 100,
                    cache_read_tokens: 0,
                    cache_write_5m_tokens: 0,
                    cache_write_1h_tokens: 0,
                    output_tokens: 50,
                    reasoning_tokens: 0,
                    is_subagent: false,
                    source_file: "f.jsonl".to_owned(),
                    ttft_ms: Some(1_200),
                    duration_ms: Some(500),
                    speed_estimated: false,
                },
                PricedCost::unpriced(),
            )
        };
        storage
            .upsert_events_batch(
                &[
                    mk("e1", 1_700_000_000_000),
                    mk("e2", 1_700_000_060_000),
                    mk("e3", 1_700_000_180_000),
                ],
                None,
            )
            .unwrap();

        let filter = UsageFilter {
            start_ts_ms: Some(1_700_000_060_000),
            end_ts_ms: Some(1_700_000_119_999),
            ..Default::default()
        };
        let kpi = storage.query_kpi(&filter).unwrap();
        assert_eq!(kpi.requests, 1);
        assert_eq!(kpi.total_tokens, 150);

        // Verify rollup-backed unfiltered KPI, daily, model, and delete consistency.
        let kpi_all = storage.query_kpi(&UsageFilter::default()).unwrap();
        assert_eq!(kpi_all.requests, 3);
        assert_eq!(kpi_all.total_tokens, 450);
        assert_eq!(
            storage
                .query_daily_usage(&UsageFilter::default())
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            storage.query_distinct_models().unwrap(),
            vec!["claude-opus-5-5"]
        );

        storage.delete_events_for_source_file("f.jsonl").unwrap();
        let kpi_after_del = storage.query_kpi(&UsageFilter::default()).unwrap();
        assert_eq!(kpi_after_del.requests, 0);
        assert!(
            storage
                .query_daily_usage(&UsageFilter::default())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn sorts_requests_and_sessions_bidirectionally_with_nulls_last() {
        let mut storage = Storage::open_in_memory().unwrap();
        let ev = |id: &str,
                  sess: &str,
                  ts: i64,
                  out: u64,
                  cache_read: u64,
                  ttft: Option<i64>,
                  dur: Option<i64>,
                  cost: Option<f64>| {
            let priced = match cost {
                Some(c) => PricedCost {
                    input_cost_usd: 0.0,
                    output_cost_usd: c,
                    cache_read_cost_usd: 0.0,
                    cache_write_cost_usd: 0.0,
                    total_cost_usd: c,
                    pricing_status: PricingStatus::ModelsDev,
                    matched_pricing_key: Some("test/model".to_owned()),
                },
                None => PricedCost::unpriced(),
            };
            (
                ParsedEvent {
                    agent: AgentKind::Claude,
                    dedup_key: id.to_owned(),
                    session_id: sess.to_owned(),
                    project_name: Some("proj".to_owned()),
                    timestamp_ms: ts,
                    local_date: "2026-12-16".to_owned(),
                    local_hour: 10,
                    model_raw: "claude-opus-5-5".to_owned(),
                    model_normalized: "claude-opus-5-5".to_owned(),
                    uncached_input_tokens: 100,
                    cache_read_tokens: cache_read,
                    cache_write_5m_tokens: 0,
                    cache_write_1h_tokens: 0,
                    output_tokens: out,
                    reasoning_tokens: 0,
                    is_subagent: false,
                    source_file: "sort.jsonl".to_owned(),
                    ttft_ms: ttft,
                    duration_ms: dur,
                    speed_estimated: false,
                },
                priced,
            )
        };

        // r1: fast speed (400 tok/s), slow ttft (2500ms), cost $0.50
        // r2: slow speed (50 tok/s), fast ttft (400ms), cost $2.00
        // r3: no speed/ttft, unpriced
        storage
            .upsert_events_batch(
                &[
                    ev(
                        "r1",
                        "s-a",
                        1_000,
                        400,
                        900,
                        Some(2_500),
                        Some(1_000),
                        Some(0.50),
                    ),
                    ev(
                        "r2",
                        "s-b",
                        2_000,
                        200,
                        100,
                        Some(400),
                        Some(4_000),
                        Some(2.00),
                    ),
                    ev("r3", "s-c", 3_000, 10, 0, None, None, None),
                ],
                None,
            )
            .unwrap();

        let f = UsageFilter::default();

        // TTFT ASC puts 400ms first and NULL (r3) LAST.
        let (rows, _) = storage
            .query_requests(
                &f,
                RequestSort::new(RequestSortCol::Ttft, SortDir::Asc),
                10,
                0,
            )
            .unwrap();
        assert_eq!(rows[0].ttft_ms, Some(400));
        assert_eq!(rows[1].ttft_ms, Some(2_500));
        assert_eq!(rows[2].ttft_ms, None);

        // TTFT DESC puts 2500ms first and NULL (r3) still LAST.
        let (rows, _) = storage
            .query_requests(
                &f,
                RequestSort::new(RequestSortCol::Ttft, SortDir::Desc),
                10,
                0,
            )
            .unwrap();
        assert_eq!(rows[0].ttft_ms, Some(2_500));
        assert_eq!(rows[1].ttft_ms, Some(400));
        assert_eq!(rows[2].ttft_ms, None);

        // Speed DESC puts 400 tok/s first, NULL (r3) LAST; Speed ASC puts 50 tok/s first, NULL LAST.
        let (rows, _) = storage
            .query_requests(
                &f,
                RequestSort::new(RequestSortCol::Speed, SortDir::Desc),
                10,
                0,
            )
            .unwrap();
        assert_eq!(rows[0].session_id, "s-a");
        assert_eq!(rows[1].session_id, "s-b");
        assert_eq!(rows[2].session_id, "s-c");
        let (rows, _) = storage
            .query_requests(
                &f,
                RequestSort::new(RequestSortCol::Speed, SortDir::Asc),
                10,
                0,
            )
            .unwrap();
        assert_eq!(rows[0].session_id, "s-b");
        assert_eq!(rows[1].session_id, "s-a");
        assert_eq!(rows[2].session_id, "s-c");

        // TotalDuration: s-a = 2500 + 1000 = 3500ms, s-b = 400 + 4000 = 4400ms, s-c = None (NULLS LAST).
        let (rows, _) = storage
            .query_requests(
                &f,
                RequestSort::new(RequestSortCol::TotalDuration, SortDir::Desc),
                10,
                0,
            )
            .unwrap();
        assert_eq!(rows[0].session_id, "s-b");
        assert_eq!(rows[0].total_duration_ms, Some(4_400));
        assert_eq!(rows[1].session_id, "s-a");
        assert_eq!(rows[1].total_duration_ms, Some(3_500));
        assert_eq!(rows[2].session_id, "s-c");
        assert_eq!(rows[2].total_duration_ms, None);

        // AGY duration_ms already includes TTFT; estimated Claude/Codex duration_ms is already end-to-end.
        assert_eq!(
            compute_total_duration_ms(AgentKind::Agy, Some(9_000), Some(15_000), false),
            Some(15_000)
        );
        assert_eq!(
            compute_total_duration_ms(AgentKind::Claude, Some(1_500), Some(500), false),
            Some(2_000)
        );
        assert_eq!(
            compute_total_duration_ms(AgentKind::Codex, None, Some(3_200), true),
            Some(3_200)
        );

        // Cost ASC puts $0.50 first and unpriced (s-c) LAST.
        let (rows, _) = storage
            .query_requests(
                &f,
                RequestSort::new(RequestSortCol::Cost, SortDir::Asc),
                10,
                0,
            )
            .unwrap();
        assert_eq!(rows[0].session_id, "s-a");
        assert_eq!(rows[1].session_id, "s-b");
        assert_eq!(rows[2].session_id, "s-c");

        // Sessions CacheHitRate DESC puts s-a (90%) first, s-b (50%) second, s-c (0%) third.
        let (sess, _) = storage
            .query_sessions(
                &f,
                SessionSort::new(SessionSortCol::CacheHitRate, SortDir::Desc),
                10,
                0,
            )
            .unwrap();
        assert_eq!(sess[0].session_id, "s-a");
        assert_eq!(sess[1].session_id, "s-b");
        assert_eq!(sess[2].session_id, "s-c");

        // Sessions Cost ASC puts priced s-a ($0.50) first, s-b ($2.00) second, unpriced s-c LAST.
        let (sess, _) = storage
            .query_sessions(
                &f,
                SessionSort::new(SessionSortCol::Cost, SortDir::Asc),
                10,
                0,
            )
            .unwrap();
        assert_eq!(sess[0].session_id, "s-a");
        assert_eq!(sess[1].session_id, "s-b");
        assert_eq!(sess[2].session_id, "s-c");
    }

    #[test]
    fn aggregates_and_sorts_projects_across_agents() {
        let mut storage = Storage::open_in_memory().unwrap();
        let make =
            |agent: AgentKind, id: &str, sess: &str, proj: Option<&str>, ts: i64, cost: f64| {
                (
                    ParsedEvent {
                        agent,
                        dedup_key: id.to_owned(),
                        session_id: sess.to_owned(),
                        project_name: proj.map(str::to_owned),
                        timestamp_ms: ts,
                        local_date: "2026-12-16".to_owned(),
                        local_hour: 12,
                        model_raw: "claude-opus-5-5".to_owned(),
                        model_normalized: "claude-opus-5-5".to_owned(),
                        uncached_input_tokens: 100,
                        cache_read_tokens: 900,
                        cache_write_5m_tokens: 0,
                        cache_write_1h_tokens: 0,
                        output_tokens: 100,
                        reasoning_tokens: 0,
                        is_subagent: false,
                        source_file: "proj.jsonl".to_owned(),
                        ttft_ms: None,
                        duration_ms: None,
                        speed_estimated: false,
                    },
                    PricedCost {
                        input_cost_usd: 0.0,
                        output_cost_usd: cost,
                        cache_read_cost_usd: 0.0,
                        cache_write_cost_usd: 0.0,
                        total_cost_usd: cost,
                        pricing_status: PricingStatus::ModelsDev,
                        matched_pricing_key: Some("anthropic/claude-opus-5-5".to_owned()),
                    },
                )
            };

        storage
            .upsert_events_batch(
                &[
                    make(AgentKind::Claude, "p1", "s1", Some("alpha"), 1_000, 1.0),
                    make(AgentKind::Codex, "p2", "s2", Some("alpha"), 3_000, 2.5),
                    make(AgentKind::Agy, "p3", "s3", Some("beta"), 2_000, 9.0),
                    make(AgentKind::Agy, "p4", "s4", None, 500, 0.2),
                ],
                None,
            )
            .unwrap();

        let f = UsageFilter::default();
        // Default LastActive Desc: alpha (3000) -> beta (2000) -> None (500).
        let (rows, total) = storage
            .query_projects(&f, ProjectSort::default(), 20, 0)
            .unwrap();
        assert_eq!(total, 3);
        assert_eq!(rows[0].project_name.as_deref(), Some("alpha"));
        assert_eq!(rows[0].agents, vec![AgentKind::Claude, AgentKind::Codex]);
        assert_eq!(rows[0].sessions, 2);
        assert_eq!(rows[0].requests, 2);
        assert!((rows[0].total_cost_usd - 3.5).abs() < 1e-6);
        assert_eq!(rows[1].project_name.as_deref(), Some("beta"));
        assert_eq!(rows[2].project_name, None);

        // Sort by Cost Desc: beta ($9) -> alpha ($3.5) -> None ($0.2).
        let (by_cost, _) = storage
            .query_projects(
                &f,
                ProjectSort::new(ProjectSortCol::Cost, SortDir::Desc),
                20,
                0,
            )
            .unwrap();
        assert_eq!(by_cost[0].project_name.as_deref(), Some("beta"));
        assert_eq!(by_cost[1].project_name.as_deref(), Some("alpha"));
    }

    #[test]
    fn session_primary_model_picks_highest_token_model_not_alphabetical_max() {
        let mut storage = Storage::open_in_memory().unwrap();
        let mk = |k: &str, model: &str, input: u64, out: u64| {
            (
                ParsedEvent {
                    agent: AgentKind::Claude,
                    dedup_key: k.to_owned(),
                    session_id: "mixed-sess".to_owned(),
                    project_name: Some("TokTally".to_owned()),
                    timestamp_ms: 1_797_000_000_000,
                    local_date: "2026-12-16".to_owned(),
                    local_hour: 10,
                    model_raw: model.to_owned(),
                    model_normalized: model.to_owned(),
                    uncached_input_tokens: input,
                    cache_read_tokens: 0,
                    cache_write_5m_tokens: 0,
                    cache_write_1h_tokens: 0,
                    output_tokens: out,
                    reasoning_tokens: 0,
                    is_subagent: false,
                    source_file: "mixed.jsonl".to_owned(),
                    ttft_ms: None,
                    duration_ms: None,
                    speed_estimated: false,
                },
                PricedCost::unpriced(),
            )
        };
        let mut batch = Vec::new();
        for i in 0..50 {
            batch.push(mk(&format!("opus-{i}"), "claude-opus-5-5", 800, 200));
        }
        // Alphabetically later than `claude-opus-5-5`, but tiny token share.
        batch.push(mk("sonnet-1", "claude-sonnet-4-6", 50, 50));
        storage.upsert_events_batch(&batch, None).unwrap();

        let (sessions, total) = storage
            .query_sessions(&UsageFilter::default(), SessionSort::default(), 20, 0)
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(sessions[0].primary_model, "claude-opus-5-5");
    }
}
