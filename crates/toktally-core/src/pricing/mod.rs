pub mod models_dev;

use std::collections::{HashMap, HashSet};

use rusqlite::params;

use crate::error::Result;
use crate::model::{
    ModelPricingCacheEntry, ModelPricingOverride, ObservedModelPricingRow, ParsedEvent, PricedCost,
    PricingStatus, RepriceReport,
};
use crate::normalize::pricing_lookup_candidates;
use crate::storage::Storage;

/// Internal platform helper models with no public per-token API pricing (e.g. Codex's
/// built-in guardian/auto-approval reviewer). Treated as $0/1M unless overridden by user
/// or explicitly listed in models.dev.
pub const BUILTIN_ZERO_COST_KEY: &str = "builtin:zero-cost";
const BUILTIN_ZERO_COST_MODELS: &[&str] = &["codex-auto-review"];

fn is_builtin_zero_cost(model_lower: &str) -> bool {
    BUILTIN_ZERO_COST_MODELS.contains(&model_lower)
}

/// First-party providers get matching priority over aggregators/resellers when
/// looking up a bare model ID without provider prefix.
const PREFERRED_PROVIDERS: &[&str] = &[
    "anthropic",
    "openai",
    "google",
    "minimax",
    "deepseek",
    "xai",
    "moonshotai",
    "zhipuai",
    "zhipu",
    "alibaba",
    "qwen",
    "mistral",
    "cohere",
    "meta",
];

fn provider_rank(provider_id: &str) -> usize {
    PREFERRED_PROVIDERS
        .iter()
        .position(|p| *p == provider_id)
        .unwrap_or(
            PREFERRED_PROVIDERS.len()
                + if provider_id.contains("vertex") || provider_id.contains("bedrock") {
                    1
                } else {
                    2
                },
        )
}

#[derive(Debug, Clone)]
pub struct EffectiveRates {
    pub input_per_m: f64,
    pub output_per_m: f64,
    pub cache_read_per_m: f64,
    pub cache_write_5m_per_m: f64,
    pub cache_write_1h_per_m: f64,
    pub status: PricingStatus,
    pub matched_key: String,
}

#[derive(Debug, Default, Clone)]
pub struct PricingEngine {
    by_full_key: HashMap<String, ModelPricingCacheEntry>,
    by_model_id: HashMap<String, ModelPricingCacheEntry>,
    overrides: HashMap<String, ModelPricingOverride>,
}

impl PricingEngine {
    pub fn from_storage(storage: &Storage) -> Result<Self> {
        let cache = storage.load_pricing_cache()?;
        let overrides = storage.load_pricing_overrides()?;
        Ok(Self::new(cache, overrides))
    }

    /// Loads ONLY the pricing cache entries relevant to `models` (and any user override aliases)
    /// via SQLite index lookups, avoiding loading all 9,600+ catalog rows into RAM.
    pub fn for_models(storage: &Storage, models: &[String]) -> Result<Self> {
        let overrides = storage.load_pricing_overrides()?;
        let mut candidate_set = HashSet::new();
        for m in models {
            let lower = m.trim().to_ascii_lowercase();
            if !lower.is_empty() {
                candidate_set.insert(lower.clone());
                for c in pricing_lookup_candidates(&lower) {
                    candidate_set.insert(c);
                }
            }
        }
        for ov in &overrides {
            if let Some(ref alias) = ov.alias_to_model_key {
                let lower = alias.trim().to_ascii_lowercase();
                if !lower.is_empty() {
                    candidate_set.insert(lower.clone());
                    for c in pricing_lookup_candidates(&lower) {
                        candidate_set.insert(c);
                    }
                }
            }
        }
        let candidates: Vec<String> = candidate_set.into_iter().collect();
        let cache = storage.lookup_pricing_cache_candidates(&candidates)?;
        Ok(Self::new(cache, overrides))
    }

    /// Incrementally loads additional pricing entries for newly-seen models into an existing
    /// lightweight `PricingEngine` (used during batched log ingestion).
    pub fn extend_for_models(&mut self, storage: &Storage, models: &[String]) -> Result<()> {
        if models.is_empty() {
            return Ok(());
        }
        let mut candidate_set = HashSet::new();
        for m in models {
            let lower = m.trim().to_ascii_lowercase();
            if !lower.is_empty() {
                candidate_set.insert(lower.clone());
                for c in pricing_lookup_candidates(&lower) {
                    candidate_set.insert(c);
                }
            }
        }
        let candidates: Vec<String> = candidate_set.into_iter().collect();
        let entries = storage.lookup_pricing_cache_candidates(&candidates)?;
        for entry in entries {
            self.insert_cache_entry(entry);
        }
        Ok(())
    }

    fn insert_cache_entry(&mut self, entry: ModelPricingCacheEntry) {
        let full = entry.model_key.to_ascii_lowercase();
        let mid = entry.model_id.to_ascii_lowercase();
        let bare_mid = mid.rsplit('/').next().unwrap_or(&mid).to_owned();

        let should_replace = match self.by_model_id.get(&mid) {
            None => true,
            Some(existing) => {
                let new_rank = provider_rank(&entry.provider_id);
                let old_rank = provider_rank(&existing.provider_id);
                (new_rank, &entry.model_key) < (old_rank, &existing.model_key)
            }
        };
        if should_replace {
            self.by_model_id.insert(mid.clone(), entry.clone());
        }

        if bare_mid != mid {
            let should_replace_bare = match self.by_model_id.get(&bare_mid) {
                None => true,
                Some(existing) => {
                    let new_rank = provider_rank(&entry.provider_id);
                    let old_rank = provider_rank(&existing.provider_id);
                    (new_rank, &entry.model_key) < (old_rank, &existing.model_key)
                }
            };
            if should_replace_bare {
                self.by_model_id.insert(bare_mid, entry.clone());
            }
        }

        self.by_full_key.insert(full, entry);
    }

    pub fn new(cache: Vec<ModelPricingCacheEntry>, overrides: Vec<ModelPricingOverride>) -> Self {
        let mut override_map = HashMap::with_capacity(overrides.len());
        for ov in overrides {
            override_map.insert(ov.model_pattern.trim().to_ascii_lowercase(), ov);
        }

        let mut engine = Self {
            by_full_key: HashMap::with_capacity(cache.len()),
            by_model_id: HashMap::new(),
            overrides: override_map,
        };
        for entry in cache {
            engine.insert_cache_entry(entry);
        }
        engine
    }

    pub fn cache_len(&self) -> usize {
        self.by_full_key.len()
    }

    fn lookup_cache_entry(&self, candidate: &str) -> Option<&ModelPricingCacheEntry> {
        let key = candidate.trim().to_ascii_lowercase();
        if let Some(e) = self.by_full_key.get(&key) {
            return Some(e);
        }
        if let Some(e) = self.by_model_id.get(&key) {
            return Some(e);
        }
        None
    }

    pub(crate) fn lookup_cache_with_fallbacks(
        &self,
        model_key_or_id: &str,
    ) -> Option<&ModelPricingCacheEntry> {
        if let Some(exact) = self.lookup_cache_entry(model_key_or_id) {
            return Some(exact);
        }
        for cand in pricing_lookup_candidates(model_key_or_id) {
            if let Some(hit) = self.lookup_cache_entry(&cand) {
                return Some(hit);
            }
        }
        None
    }

    fn rates_from_cache(entry: &ModelPricingCacheEntry, status: PricingStatus) -> EffectiveRates {
        let cw5 = entry.cache_write_per_m.unwrap_or(0.0);
        // When a model bills cache writes (e.g. Anthropic), 1h ephemeral write defaults to 2x input
        // unless overridden by user.
        let cw1 = if entry.cache_write_per_m.is_some() {
            entry.input_per_m * 2.0
        } else {
            0.0
        };
        EffectiveRates {
            input_per_m: entry.input_per_m,
            output_per_m: entry.output_per_m,
            cache_read_per_m: entry.cache_read_per_m.unwrap_or(0.0),
            cache_write_5m_per_m: cw5,
            cache_write_1h_per_m: cw1,
            status,
            matched_key: entry.model_key.clone(),
        }
    }

    pub fn resolve_rates(
        &self,
        model_normalized: &str,
        model_raw: Option<&str>,
    ) -> Option<EffectiveRates> {
        let norm_lower = model_normalized.trim().to_ascii_lowercase();
        let raw_lower = model_raw.map(|r| r.trim().to_ascii_lowercase());

        // 1. User overrides / aliases take highest priority.
        let override_hit = self
            .overrides
            .get(&norm_lower)
            .or_else(|| raw_lower.as_deref().and_then(|r| self.overrides.get(r)));

        if let Some(ov) = override_hit {
            let alias_base = ov
                .alias_to_model_key
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .and_then(|alias| self.lookup_cache_with_fallbacks(alias));
            let catalog_base = self.lookup_cache_with_fallbacks(&norm_lower).or_else(|| {
                raw_lower
                    .as_deref()
                    .and_then(|r| self.lookup_cache_with_fallbacks(r))
            });
            let fallback_base = alias_base.or(catalog_base);

            let has_explicit_io = ov.input_per_m.is_some() || ov.output_per_m.is_some();
            let has_explicit_cache = ov.cache_read_per_m.is_some()
                || ov.cache_write_5m_per_m.is_some()
                || ov.cache_write_1h_per_m.is_some();

            if has_explicit_io {
                // Never fabricate $0 for a missing input/output rate when neither an explicit
                // number nor a resolved alias/catalog base rate exists (explicit 0.0 is still valid).
                let input = ov
                    .input_per_m
                    .or_else(|| fallback_base.map(|b| b.input_per_m))?;
                let output = ov
                    .output_per_m
                    .or_else(|| fallback_base.map(|b| b.output_per_m))?;
                let cache_read = ov
                    .cache_read_per_m
                    .or_else(|| fallback_base.and_then(|b| b.cache_read_per_m))
                    .unwrap_or(0.0);
                let cache_write_5m = ov
                    .cache_write_5m_per_m
                    .or_else(|| fallback_base.and_then(|b| b.cache_write_per_m))
                    .unwrap_or(0.0);
                let cache_write_1h = ov.cache_write_1h_per_m.unwrap_or({
                    if cache_write_5m > 0.0 {
                        input * 2.0
                    } else {
                        0.0
                    }
                });

                return Some(EffectiveRates {
                    input_per_m: input,
                    output_per_m: output,
                    cache_read_per_m: cache_read,
                    cache_write_5m_per_m: cache_write_5m,
                    cache_write_1h_per_m: cache_write_1h,
                    status: PricingStatus::Custom,
                    matched_key: format!("custom:{}", ov.model_pattern),
                });
            } else if let Some(base) = alias_base {
                let mut r = Self::rates_from_cache(base, PricingStatus::Custom);
                if let Some(cr) = ov.cache_read_per_m {
                    r.cache_read_per_m = cr;
                }
                if let Some(cw5) = ov.cache_write_5m_per_m {
                    r.cache_write_5m_per_m = cw5;
                }
                if let Some(cw1) = ov.cache_write_1h_per_m {
                    r.cache_write_1h_per_m = cw1;
                }
                return Some(r);
            } else if has_explicit_cache && let Some(base) = catalog_base {
                let mut r = Self::rates_from_cache(base, PricingStatus::Custom);
                if let Some(cr) = ov.cache_read_per_m {
                    r.cache_read_per_m = cr;
                }
                if let Some(cw5) = ov.cache_write_5m_per_m {
                    r.cache_write_5m_per_m = cw5;
                }
                if let Some(cw1) = ov.cache_write_1h_per_m {
                    r.cache_write_1h_per_m = cw1;
                }
                r.matched_key = format!("custom:{}", ov.model_pattern);
                return Some(r);
            }
        }

        // 2. models.dev catalog lookup with normalized fallback candidates.
        if let Some(entry) = self.lookup_cache_with_fallbacks(&norm_lower) {
            return Some(Self::rates_from_cache(entry, PricingStatus::ModelsDev));
        }
        if let Some(ref raw) = raw_lower
            && raw != &norm_lower
            && let Some(entry) = self.lookup_cache_with_fallbacks(raw)
        {
            return Some(Self::rates_from_cache(entry, PricingStatus::ModelsDev));
        }

        // 3. Built-in zero-cost internal helper models (e.g. `codex-auto-review`).
        if is_builtin_zero_cost(&norm_lower)
            || raw_lower.as_deref().is_some_and(is_builtin_zero_cost)
        {
            return Some(EffectiveRates {
                input_per_m: 0.0,
                output_per_m: 0.0,
                cache_read_per_m: 0.0,
                cache_write_5m_per_m: 0.0,
                cache_write_1h_per_m: 0.0,
                status: PricingStatus::ModelsDev,
                matched_key: BUILTIN_ZERO_COST_KEY.to_owned(),
            });
        }

        None
    }

    #[allow(clippy::too_many_arguments)]
    pub fn price_tokens(
        &self,
        model_normalized: &str,
        model_raw: Option<&str>,
        uncached_input: u64,
        cache_read: u64,
        cache_write_5m: u64,
        cache_write_1h: u64,
        output: u64,
    ) -> PricedCost {
        let Some(r) = self.resolve_rates(model_normalized, model_raw) else {
            return PricedCost::unpriced();
        };
        let input_cost_usd = (uncached_input as f64) * r.input_per_m / 1_000_000.0;
        let output_cost_usd = (output as f64) * r.output_per_m / 1_000_000.0;
        let cache_read_cost_usd = (cache_read as f64) * r.cache_read_per_m / 1_000_000.0;
        let cache_write_cost_usd = (cache_write_5m as f64) * r.cache_write_5m_per_m / 1_000_000.0
            + (cache_write_1h as f64) * r.cache_write_1h_per_m / 1_000_000.0;
        let total_cost_usd =
            input_cost_usd + output_cost_usd + cache_read_cost_usd + cache_write_cost_usd;

        PricedCost {
            input_cost_usd,
            output_cost_usd,
            cache_read_cost_usd,
            cache_write_cost_usd,
            total_cost_usd,
            pricing_status: r.status,
            matched_pricing_key: Some(r.matched_key),
        }
    }

    pub fn price_event(&self, ev: &ParsedEvent) -> PricedCost {
        self.price_tokens(
            &ev.model_normalized,
            Some(&ev.model_raw),
            ev.uncached_input_tokens,
            ev.cache_read_tokens,
            ev.cache_write_5m_tokens,
            ev.cache_write_1h_tokens,
            ev.output_tokens,
        )
    }

    pub fn get_override(&self, model_normalized: &str) -> Option<&ModelPricingOverride> {
        self.overrides
            .get(&model_normalized.trim().to_ascii_lowercase())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepriceScope<'a> {
    /// Only backfill rows currently marked `unpriced` (automatic on models.dev sync / new price).
    UnpricedAll,
    /// Only backfill `unpriced` rows for a single normalized model.
    UnpricedModel(&'a str),
    /// Explicitly reprice ALL rows (priced + unpriced) for a single normalized model.
    AllForModel(&'a str),
    /// Explicitly reprice ALL rows in the database.
    AllEvents,
}

pub fn reprice_events(
    storage: &mut Storage,
    engine: &PricingEngine,
    scope: RepriceScope<'_>,
) -> Result<RepriceReport> {
    struct RowTokens {
        id: i64,
        local_date: String,
        model_raw: String,
        model_normalized: String,
        uncached_input: u64,
        cache_read: u64,
        cache_write_5m: u64,
        cache_write_1h: u64,
        output: u64,
        was_unpriced: bool,
    }

    let rows: Vec<RowTokens> = {
        let (sql, bound_model): (&str, Option<String>) = match scope {
            RepriceScope::UnpricedAll => (
                "SELECT id, local_date, model_raw, model_normalized, uncached_input_tokens, cache_read_tokens,
                        cache_write_5m_tokens, cache_write_1h_tokens, output_tokens, pricing_status
                 FROM usage_events WHERE pricing_status = 'unpriced'",
                None,
            ),
            RepriceScope::UnpricedModel(m) => (
                "SELECT id, local_date, model_raw, model_normalized, uncached_input_tokens, cache_read_tokens,
                        cache_write_5m_tokens, cache_write_1h_tokens, output_tokens, pricing_status
                 FROM usage_events WHERE pricing_status = 'unpriced' AND model_normalized = ?1",
                Some(m.trim().to_ascii_lowercase()),
            ),
            RepriceScope::AllForModel(m) => (
                "SELECT id, local_date, model_raw, model_normalized, uncached_input_tokens, cache_read_tokens,
                        cache_write_5m_tokens, cache_write_1h_tokens, output_tokens, pricing_status
                 FROM usage_events WHERE model_normalized = ?1",
                Some(m.trim().to_ascii_lowercase()),
            ),
            RepriceScope::AllEvents => (
                "SELECT id, local_date, model_raw, model_normalized, uncached_input_tokens, cache_read_tokens,
                        cache_write_5m_tokens, cache_write_1h_tokens, output_tokens, pricing_status
                 FROM usage_events",
                None,
            ),
        };

        let mut stmt = storage.conn.prepare(sql)?;
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<RowTokens> {
            let st: String = r.get(9)?;
            Ok(RowTokens {
                id: r.get(0)?,
                local_date: r.get(1)?,
                model_raw: r.get(2)?,
                model_normalized: r.get(3)?,
                uncached_input: r.get::<_, i64>(4)?.max(0) as u64,
                cache_read: r.get::<_, i64>(5)?.max(0) as u64,
                cache_write_5m: r.get::<_, i64>(6)?.max(0) as u64,
                cache_write_1h: r.get::<_, i64>(7)?.max(0) as u64,
                output: r.get::<_, i64>(8)?.max(0) as u64,
                was_unpriced: st == "unpriced",
            })
        };

        let mut collected = Vec::new();
        if let Some(m) = bound_model {
            let iter = stmt.query_map(params![m], map_row)?;
            for row in iter {
                collected.push(row?);
            }
        } else {
            let iter = stmt.query_map([], map_row)?;
            for row in iter {
                collected.push(row?);
            }
        }
        collected
    };

    let only_unpriced = matches!(
        scope,
        RepriceScope::UnpricedAll | RepriceScope::UnpricedModel(_)
    );

    let tx = storage.conn.transaction()?;
    let mut updated = 0usize;
    let mut now_priced = 0usize;
    let mut still_unpriced = 0usize;
    let mut affected_dates = HashSet::new();

    {
        let mut update_stmt = tx.prepare_cached(
            "UPDATE usage_events
             SET input_cost_usd = ?1,
                 output_cost_usd = ?2,
                 cache_read_cost_usd = ?3,
                 cache_write_cost_usd = ?4,
                 total_cost_usd = ?5,
                 pricing_status = ?6,
                 matched_pricing_key = ?7
             WHERE id = ?8",
        )?;

        for row in rows {
            let priced = engine.price_tokens(
                &row.model_normalized,
                Some(&row.model_raw),
                row.uncached_input,
                row.cache_read,
                row.cache_write_5m,
                row.cache_write_1h,
                row.output,
            );

            if priced.pricing_status == PricingStatus::Unpriced {
                still_unpriced += 1;
                if only_unpriced && row.was_unpriced {
                    continue;
                }
                update_stmt.execute(params![
                    Option::<f64>::None,
                    Option::<f64>::None,
                    Option::<f64>::None,
                    Option::<f64>::None,
                    Option::<f64>::None,
                    PricingStatus::Unpriced.as_str(),
                    Option::<String>::None,
                    row.id,
                ])?;
                affected_dates.insert(row.local_date);
                updated += 1;
            } else {
                now_priced += 1;
                update_stmt.execute(params![
                    Some(priced.input_cost_usd),
                    Some(priced.output_cost_usd),
                    Some(priced.cache_read_cost_usd),
                    Some(priced.cache_write_cost_usd),
                    Some(priced.total_cost_usd),
                    priced.pricing_status.as_str(),
                    priced.matched_pricing_key,
                    row.id,
                ])?;
                affected_dates.insert(row.local_date);
                updated += 1;
            }
        }
    }

    if updated > 0 {
        if matches!(scope, RepriceScope::AllEvents) {
            Storage::rebuild_all_daily_rollups_tx(&tx)?;
        } else {
            Storage::refresh_daily_rollups_for_dates_tx(&tx, &affected_dates)?;
        }
    }

    tx.commit()?;

    Ok(RepriceReport {
        events_updated: updated,
        events_now_priced: now_priced,
        events_still_unpriced: still_unpriced,
    })
}

/// Reprices events matching `scope` using indexed SQLite pricing lookups for ONLY the
/// distinct models actually present in `scope` (loads 0 pricing rows when no rows match).
pub fn reprice_events_indexed(
    storage: &mut Storage,
    scope: RepriceScope<'_>,
) -> Result<RepriceReport> {
    let distinct_models: Vec<String> = {
        let (sql, bound_model): (&str, Option<String>) = match scope {
            RepriceScope::UnpricedAll => (
                "SELECT DISTINCT model_normalized, model_raw
                 FROM usage_events WHERE pricing_status = 'unpriced'",
                None,
            ),
            RepriceScope::UnpricedModel(m) => (
                "SELECT DISTINCT model_normalized, model_raw
                 FROM usage_events WHERE pricing_status = 'unpriced' AND model_normalized = ?1",
                Some(m.trim().to_ascii_lowercase()),
            ),
            RepriceScope::AllForModel(m) => (
                "SELECT DISTINCT model_normalized, model_raw
                 FROM usage_events WHERE model_normalized = ?1",
                Some(m.trim().to_ascii_lowercase()),
            ),
            RepriceScope::AllEvents => (
                "SELECT DISTINCT model_normalized, model_raw FROM usage_events",
                None,
            ),
        };
        let mut stmt = storage.conn.prepare(sql)?;
        let mut set = HashSet::new();
        let mut collect_pair = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(String, String)> {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        };
        if let Some(m) = bound_model {
            let iter = stmt.query_map(params![m], &mut collect_pair)?;
            for row in iter {
                let (norm, raw) = row?;
                set.insert(norm);
                set.insert(raw);
            }
        } else {
            let iter = stmt.query_map([], &mut collect_pair)?;
            for row in iter {
                let (norm, raw) = row?;
                set.insert(norm);
                set.insert(raw);
            }
        }
        set.into_iter().collect()
    };

    if distinct_models.is_empty() {
        return Ok(RepriceReport::default());
    }
    let engine = PricingEngine::for_models(storage, &distinct_models)?;
    reprice_events(storage, &engine, scope)
}

/// Builds the observed-models pricing management table from `daily_rollups` using indexed
/// SQLite pricing lookups for ONLY the observed models (zero 9,600-row RAM cache).
pub fn query_observed_models_pricing_view_indexed(
    storage: &Storage,
) -> Result<Vec<ObservedModelPricingRow>> {
    let agg = query_observed_models_agg(storage)?;
    let models: Vec<String> = agg.iter().map(|r| r.0.clone()).collect();
    let engine = PricingEngine::for_models(storage, &models)?;
    Ok(assemble_observed_pricing_rows(agg, &engine))
}

/// Builds the observed-models pricing management table, sorting unpriced models first,
/// then by total tokens descending.
pub fn query_observed_models_pricing_view(
    storage: &Storage,
    engine: &PricingEngine,
) -> Result<Vec<ObservedModelPricingRow>> {
    let agg = query_observed_models_agg(storage)?;
    Ok(assemble_observed_pricing_rows(agg, engine))
}

type ObservedModelAggRow = (String, u64, u64, f64, u64, Option<String>);

fn query_observed_models_agg(storage: &Storage) -> Result<Vec<ObservedModelAggRow>> {
    let mut stmt = storage.conn.prepare(
        "SELECT
            model_normalized,
            COALESCE(SUM(requests), 0),
            COALESCE(SUM(total_tokens), 0),
            COALESCE(SUM(total_cost_usd), 0.0),
            COALESCE(SUM(unpriced_requests), 0),
            MAX(matched_pricing_key)
         FROM daily_rollups
         GROUP BY model_normalized
         ORDER BY SUM(total_tokens) DESC",
    )?;
    let iter = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?.max(0) as u64,
            r.get::<_, i64>(2)?.max(0) as u64,
            r.get::<_, f64>(3)?,
            r.get::<_, i64>(4)?.max(0) as u64,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    for item in iter {
        out.push(item?);
    }
    Ok(out)
}

fn assemble_observed_pricing_rows(
    agg: Vec<ObservedModelAggRow>,
    engine: &PricingEngine,
) -> Vec<ObservedModelPricingRow> {
    let mut rows = Vec::with_capacity(agg.len());
    for (model_norm, requests, total_tokens, total_cost_usd, unpriced_requests, matched_db_key) in
        agg
    {
        let eff = engine.resolve_rates(&model_norm, None);
        let ov = engine.get_override(&model_norm);
        let has_catalog_match = engine.lookup_cache_with_fallbacks(&model_norm).is_some();

        let pricing_status = match (&eff, unpriced_requests == requests) {
            (Some(r), _) => r.status,
            (None, _) => PricingStatus::Unpriced,
        };

        rows.push(ObservedModelPricingRow {
            model_normalized: model_norm,
            requests,
            total_tokens,
            total_cost_usd,
            unpriced_requests,
            pricing_status,
            matched_pricing_key: eff
                .as_ref()
                .map(|e| e.matched_key.clone())
                .or(matched_db_key),
            effective_input_per_m: eff.as_ref().map(|e| e.input_per_m),
            effective_output_per_m: eff.as_ref().map(|e| e.output_per_m),
            effective_cache_read_per_m: eff.as_ref().map(|e| e.cache_read_per_m),
            effective_cache_write_5m_per_m: eff.as_ref().map(|e| e.cache_write_5m_per_m),
            effective_cache_write_1h_per_m: eff.as_ref().map(|e| e.cache_write_1h_per_m),
            has_override: ov.is_some(),
            has_catalog_match,
            alias_to_model_key: ov.and_then(|o| o.alias_to_model_key.clone()),
            locked_from_sync: ov.map(|o| o.locked_from_sync).unwrap_or(false),
            override_entry: ov.cloned(),
        });
    }

    // Sort: unpriced models first, then models with remaining unpriced requests, then total tokens desc.
    rows.sort_by(|a, b| {
        let a_unpriced = a.pricing_status == PricingStatus::Unpriced;
        let b_unpriced = b.pricing_status == PricingStatus::Unpriced;
        b_unpriced
            .cmp(&a_unpriced)
            .then_with(|| (b.unpriced_requests > 0).cmp(&(a.unpriced_requests > 0)))
            .then_with(|| b.total_tokens.cmp(&a.total_tokens))
    });

    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentKind, UsageFilter};

    #[test]
    fn prefers_first_party_provider_and_strips_effort_suffixes() {
        let cache = vec![
            ModelPricingCacheEntry {
                model_key: "aggregator/gemini-4-neon".into(),
                provider_id: "aggregator".into(),
                model_id: "gemini-4-neon".into(),
                display_name: "Gemini 4 Neon Agg".into(),
                input_per_m: 9.0,
                output_per_m: 90.0,
                cache_read_per_m: Some(1.0),
                cache_write_per_m: None,
                release_date: None,
                synced_at_ms: 1,
            },
            ModelPricingCacheEntry {
                model_key: "google/gemini-4-neon".into(),
                provider_id: "google".into(),
                model_id: "gemini-4-neon".into(),
                display_name: "Gemini 4 Neon".into(),
                input_per_m: 2.0,
                output_per_m: 12.0,
                cache_read_per_m: Some(0.2),
                cache_write_per_m: None,
                release_date: Some("2026-11-18".into()),
                synced_at_ms: 1,
            },
        ];
        let engine = PricingEngine::new(cache, vec![]);
        let rates = engine.resolve_rates("gemini-4-neon-xhigh", None).unwrap();
        assert_eq!(rates.matched_key, "google/gemini-4-neon");
        assert!((rates.input_per_m - 2.0).abs() < 1e-9);
    }

    #[test]
    fn auto_backfills_unpriced_without_mutating_already_priced_until_explicit_reprice() {
        let mut storage = Storage::open_in_memory().unwrap();
        let ev1 = ParsedEvent {
            agent: AgentKind::Agy,
            dedup_key: "c1:step:1".into(),
            session_id: "c1".into(),
            project_name: None,
            timestamp_ms: 1_700_000_000_000,
            local_date: "2026-12-15".into(),
            local_hour: 10,
            model_raw: "mystery-model-x".into(),
            model_normalized: "mystery-model-x".into(),
            uncached_input_tokens: 1_000_000,
            cache_read_tokens: 0,
            cache_write_5m_tokens: 0,
            cache_write_1h_tokens: 0,
            output_tokens: 500_000,
            reasoning_tokens: 0,
            is_subagent: false,
            source_file: "test.jsonl".into(),
            ttft_ms: None,
            duration_ms: None,
            speed_estimated: false,
        };
        let ev2 = ParsedEvent {
            dedup_key: "c1:step:2".into(),
            model_raw: "claude-opus-5-5".into(),
            model_normalized: "claude-opus-5-5".into(),
            ..ev1.clone()
        };

        // Initial pricing only knows claude-opus-5-5 ($4 in / $20 out -> $4 + $10 = $14)
        let cache_v1 = vec![ModelPricingCacheEntry {
            model_key: "anthropic/claude-opus-5-5".into(),
            provider_id: "anthropic".into(),
            model_id: "claude-opus-5-5".into(),
            display_name: "Claude Opus 5.5".into(),
            input_per_m: 4.0,
            output_per_m: 20.0,
            cache_read_per_m: Some(0.2),
            cache_write_per_m: Some(5.0),
            release_date: Some("2026-09-22".into()),
            synced_at_ms: 1,
        }];
        let engine_v1 = PricingEngine::new(cache_v1, vec![]);
        storage
            .upsert_events_batch(
                &[
                    (ev1.clone(), engine_v1.price_event(&ev1)),
                    (ev2.clone(), engine_v1.price_event(&ev2)),
                ],
                None,
            )
            .unwrap();

        let kpi1 = storage.query_kpi(&UsageFilter::default()).unwrap();
        assert_eq!(kpi1.unpriced_requests, 1);
        assert!((kpi1.total_cost_usd - 14.0).abs() < 1e-6);

        // Now models.dev updates claude-opus-5-5 to $10/$50 AND adds mystery-model-x at $2/$4 ($2 + $2 = $4)
        let cache_v2 = vec![
            ModelPricingCacheEntry {
                model_key: "anthropic/claude-opus-5-5".into(),
                provider_id: "anthropic".into(),
                model_id: "claude-opus-5-5".into(),
                display_name: "Claude Opus 5.5".into(),
                input_per_m: 10.0,
                output_per_m: 50.0,
                cache_read_per_m: Some(0.5),
                cache_write_per_m: Some(12.5),
                release_date: Some("2026-09-22".into()),
                synced_at_ms: 2,
            },
            ModelPricingCacheEntry {
                model_key: "custom/mystery-model-x".into(),
                provider_id: "custom".into(),
                model_id: "mystery-model-x".into(),
                display_name: "Mystery".into(),
                input_per_m: 2.0,
                output_per_m: 4.0,
                cache_read_per_m: None,
                cache_write_per_m: None,
                release_date: None,
                synced_at_ms: 2,
            },
        ];
        let engine_v2 = PricingEngine::new(cache_v2, vec![]);

        // Auto-backfill ONLY fills unpriced (ev1 = $4); ev2 stays $14 -> total $18
        let bf = reprice_events(&mut storage, &engine_v2, RepriceScope::UnpricedAll).unwrap();
        assert_eq!(bf.events_updated, 1);
        let kpi2 = storage.query_kpi(&UsageFilter::default()).unwrap();
        assert_eq!(kpi2.unpriced_requests, 0);
        assert!((kpi2.total_cost_usd - 18.0).abs() < 1e-6);

        // Explicit manual reprice of all events updates ev2 to $10 + $25 = $35 -> total $39
        let rep = reprice_events(&mut storage, &engine_v2, RepriceScope::AllEvents).unwrap();
        assert_eq!(rep.events_updated, 2);
        let kpi3 = storage.query_kpi(&UsageFilter::default()).unwrap();
        assert!((kpi3.total_cost_usd - 39.0).abs() < 1e-6);
    }

    #[test]
    fn prices_codex_auto_review_as_zero_unless_user_overrides() {
        let engine = PricingEngine::new(vec![], vec![]);
        let cost = engine.price_tokens(
            "codex-auto-review",
            Some("codex-auto-review"),
            1_000_000,
            2_000_000,
            0,
            0,
            10_000,
        );
        assert_eq!(cost.pricing_status, PricingStatus::ModelsDev);
        assert_eq!(
            cost.matched_pricing_key.as_deref(),
            Some(BUILTIN_ZERO_COST_KEY)
        );
        assert_eq!(cost.total_cost_usd, 0.0);

        // User custom override still takes precedence over built-in zero-cost rule.
        let engine_override = PricingEngine::new(
            vec![],
            vec![ModelPricingOverride {
                model_pattern: "codex-auto-review".into(),
                alias_to_model_key: None,
                input_per_m: Some(1.0),
                output_per_m: Some(2.0),
                cache_read_per_m: Some(0.0),
                cache_write_5m_per_m: None,
                cache_write_1h_per_m: None,
                locked_from_sync: true,
                updated_at_ms: 1,
            }],
        );
        let cost2 = engine_override.price_tokens(
            "codex-auto-review",
            Some("codex-auto-review"),
            1_000_000,
            0,
            0,
            0,
            500_000,
        );
        assert_eq!(cost2.pricing_status, PricingStatus::Custom);
        assert!((cost2.total_cost_usd - 2.0).abs() < 1e-6);
    }

    #[test]
    fn indexed_pricing_lookup_and_catalog_search_match_full_engine() {
        let mut storage = Storage::open_in_memory().unwrap();
        let cache = vec![
            ModelPricingCacheEntry {
                model_key: "openai/gpt-5.4".into(),
                provider_id: "openai".into(),
                model_id: "gpt-5.4".into(),
                display_name: "GPT-5.4".into(),
                input_per_m: 2.5,
                output_per_m: 15.0,
                cache_read_per_m: Some(0.25),
                cache_write_per_m: None,
                release_date: Some("2026-03-05".into()),
                synced_at_ms: 1,
            },
            ModelPricingCacheEntry {
                model_key: "openrouter/openai/gpt-5.4".into(),
                provider_id: "openrouter".into(),
                model_id: "openai/gpt-5.4".into(),
                display_name: "GPT-5.4 via OpenRouter".into(),
                input_per_m: 3.0,
                output_per_m: 18.0,
                cache_read_per_m: Some(0.3),
                cache_write_per_m: None,
                release_date: Some("2026-03-05".into()),
                synced_at_ms: 1,
            },
            ModelPricingCacheEntry {
                model_key: "openrouter/vendorx/exclusive-model".into(),
                provider_id: "openrouter".into(),
                model_id: "vendorx/exclusive-model".into(),
                display_name: "Exclusive Model".into(),
                input_per_m: 1.0,
                output_per_m: 4.0,
                cache_read_per_m: None,
                cache_write_per_m: None,
                release_date: None,
                synced_at_ms: 1,
            },
            ModelPricingCacheEntry {
                model_key: "anthropic/unrelated-huge-model".into(),
                provider_id: "anthropic".into(),
                model_id: "unrelated-huge-model".into(),
                display_name: "Unrelated".into(),
                input_per_m: 50.0,
                output_per_m: 100.0,
                cache_read_per_m: None,
                cache_write_per_m: None,
                release_date: None,
                synced_at_ms: 1,
            },
        ];
        storage.replace_pricing_cache(&cache).unwrap();

        let indexed =
            PricingEngine::for_models(&storage, &["gpt-5.4".into(), "exclusive-model".into()])
                .unwrap();
        // Did NOT load `unrelated-huge-model`!
        assert!(indexed.cache_len() <= 2);
        assert_eq!(
            indexed.resolve_rates("gpt-5.4", None).unwrap().matched_key,
            "openai/gpt-5.4"
        );
        assert_eq!(
            indexed
                .resolve_rates("exclusive-model", None)
                .unwrap()
                .matched_key,
            "openrouter/vendorx/exclusive-model"
        );

        let search_hits = storage.search_pricing_catalog("gpt-5.4", 10).unwrap();
        assert_eq!(search_hits.len(), 2);
        assert_eq!(search_hits[0].model_key, "openai/gpt-5.4");

        // Fast no-op when there are 0 unpriced rows.
        let noop = reprice_events_indexed(&mut storage, RepriceScope::UnpricedAll).unwrap();
        assert_eq!(noop.events_updated, 0);
    }

    #[test]
    fn alias_override_and_partial_overrides_fall_back_to_catalog() {
        let cache = vec![ModelPricingCacheEntry {
            model_key: "anthropic/claude-opus-5-5".into(),
            provider_id: "anthropic".into(),
            model_id: "claude-opus-5-5".into(),
            display_name: "Claude Opus 5.5".into(),
            input_per_m: 4.0,
            output_per_m: 20.0,
            cache_read_per_m: Some(0.4),
            cache_write_per_m: Some(5.0),
            release_date: Some("2026-09-22".into()),
            synced_at_ms: 1,
        }];
        let overrides = vec![
            // 1. Alias-only override (no explicit rates): inherits full alias pricing.
            ModelPricingOverride {
                model_pattern: "my-custom-opus".into(),
                alias_to_model_key: Some("anthropic/claude-opus-5-5".into()),
                input_per_m: None,
                output_per_m: None,
                cache_read_per_m: None,
                cache_write_5m_per_m: None,
                cache_write_1h_per_m: None,
                locked_from_sync: true,
                updated_at_ms: 1,
            },
            // 2. Partial override on catalog model (only input overridden): inherits output/cache from catalog.
            ModelPricingOverride {
                model_pattern: "claude-opus-5-5".into(),
                alias_to_model_key: None,
                input_per_m: Some(3.0),
                output_per_m: None,
                cache_read_per_m: None,
                cache_write_5m_per_m: None,
                cache_write_1h_per_m: None,
                locked_from_sync: true,
                updated_at_ms: 1,
            },
        ];
        let engine = PricingEngine::new(cache.clone(), overrides);

        let r_alias = engine.resolve_rates("my-custom-opus", None).unwrap();
        assert_eq!(r_alias.status, PricingStatus::Custom);
        assert_eq!(r_alias.matched_key, "anthropic/claude-opus-5-5");
        assert!((r_alias.input_per_m - 4.0).abs() < 1e-9);
        assert!((r_alias.output_per_m - 20.0).abs() < 1e-9);
        assert!((r_alias.cache_read_per_m - 0.4).abs() < 1e-9);

        let r_partial = engine.resolve_rates("claude-opus-5-5", None).unwrap();
        assert_eq!(r_partial.status, PricingStatus::Custom);
        assert!((r_partial.input_per_m - 3.0).abs() < 1e-9);
        assert!((r_partial.output_per_m - 20.0).abs() < 1e-9);
        assert!((r_partial.cache_read_per_m - 0.4).abs() < 1e-9);
        assert!((r_partial.cache_write_5m_per_m - 5.0).abs() < 1e-9);

        // 3. Cache-only override on catalog model (no input/output entered): preserves catalog I/O rates.
        let engine_cache_only = PricingEngine::new(
            cache,
            vec![ModelPricingOverride {
                model_pattern: "claude-opus-5-5".into(),
                alias_to_model_key: None,
                input_per_m: None,
                output_per_m: None,
                cache_read_per_m: Some(0.15),
                cache_write_5m_per_m: None,
                cache_write_1h_per_m: None,
                locked_from_sync: true,
                updated_at_ms: 1,
            }],
        );
        let r_cache = engine_cache_only
            .resolve_rates("claude-opus-5-5", None)
            .unwrap();
        assert_eq!(r_cache.status, PricingStatus::Custom);
        assert!((r_cache.input_per_m - 4.0).abs() < 1e-9);
        assert!((r_cache.output_per_m - 20.0).abs() < 1e-9);
        assert!((r_cache.cache_read_per_m - 0.15).abs() < 1e-9);
    }

    #[test]
    fn resolve_rates_returns_none_when_alias_missing_and_one_side_blank() {
        let engine = PricingEngine::new(
            vec![],
            vec![ModelPricingOverride {
                model_pattern: "mystery-model".into(),
                alias_to_model_key: Some("google/missing".into()),
                input_per_m: Some(5.0),
                output_per_m: None,
                cache_read_per_m: None,
                cache_write_5m_per_m: None,
                cache_write_1h_per_m: None,
                locked_from_sync: true,
                updated_at_ms: 1,
            }],
        );
        assert!(
            engine.resolve_rates("mystery-model", None).is_none(),
            "missing output rate with unresolved alias must stay unpriced instead of fabricating $0"
        );
    }
}
