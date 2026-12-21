use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Instant, UNIX_EPOCH};

use crate::adapters::{AgentAdapter, IncrementalParseResult, default_adapters};
use crate::error::{Result, TokTallyError};
use crate::logging;
use crate::model::{
    AgentKind, AgentScanDiagnostic, AgentSyncStats, IngestCursor, ModelPricingOverride,
    PricingSyncReport, RepriceReport, SyncReport,
};
use crate::pricing::models_dev::{ModelsDevFetch, fetch_models_dev};
use crate::pricing::{PricingEngine, RepriceScope, reprice_events_indexed};
use crate::storage::{SourceReconcile, Storage};

#[derive(Debug, Clone, Copy)]
pub struct SyncProgress {
    pub agent: AgentKind,
    pub files_done: usize,
    pub files_total: usize,
    pub events_upserted: usize,
}

fn file_mtime_ns(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Computes a lightweight 320-byte head+tail fingerprint up to `byte_offset` so same-length or
/// longer in-place rewrites of a log file are detected reliably without hashing the whole file.
fn compute_file_sig(path: &Path, byte_offset: u64) -> Option<String> {
    if byte_offset == 0 {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let head_len = byte_offset.min(256) as usize;
    let mut head_buf = vec![0u8; head_len];
    file.read_exact(&mut head_buf).ok()?;
    let h_head = fnv1a_64(&head_buf);

    let tail_start = byte_offset.saturating_sub(64);
    let tail_len = (byte_offset - tail_start) as usize;
    file.seek(SeekFrom::Start(tail_start)).ok()?;
    let mut tail_buf = vec![0u8; tail_len];
    file.read_exact(&mut tail_buf).ok()?;
    let h_tail = fnv1a_64(&tail_buf);

    Some(format!("{h_head:016x}:{h_tail:016x}:{byte_offset}"))
}

struct PendingFile {
    path: PathBuf,
    path_key: String,
    file_size: u64,
    mtime_ns: i64,
    start_offset: u64,
    prev_state: Option<String>,
    is_archive: bool,
    rewritten_existing: bool,
}

fn prepare_pending_file(
    adapter: &dyn AgentAdapter,
    storage: &Storage,
    path: PathBuf,
    verify_sig_on_same_meta: bool,
) -> Result<Option<PendingFile>> {
    let Ok(meta) = fs::metadata(&path) else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Ok(None);
    }
    let file_size = meta.len();
    let mtime_ns = file_mtime_ns(&meta);
    let path_key = path.to_string_lossy().into_owned();
    let existing_cursor = storage.get_cursor(&path_key)?;
    let is_archive = adapter.is_whole_file_archive(&path);

    if let Some(ref cur) = existing_cursor
        && cur.file_size == file_size
        && cur.mtime_ns == mtime_ns
        && cur.byte_offset == file_size
    {
        let same_content = if !verify_sig_on_same_meta || is_archive || cur.byte_offset == 0 {
            true
        } else {
            match (
                cur.content_sig.as_deref(),
                compute_file_sig(&path, cur.byte_offset),
            ) {
                (Some(prev), Some(now)) => prev == now,
                _ => true,
            }
        };
        if same_content {
            return Ok(None);
        }
    }

    let had_cursor = existing_cursor.is_some();
    let (start_offset, prev_state, rewritten_existing) = if is_archive {
        // Compressed archives (e.g. `.jsonl.zst`) cannot be seeked by disk bytes;
        // stream from uncompressed offset 0 and rely on `dedup_key` for deduplication.
        (0u64, None, had_cursor)
    } else {
        match existing_cursor {
            None => (0u64, None, false),
            Some(ref cur) if file_size < cur.byte_offset => (0u64, None, true),
            Some(cur) if cur.byte_offset > 0 => {
                let sig_mismatch = match (
                    cur.content_sig.as_deref(),
                    compute_file_sig(&path, cur.byte_offset),
                ) {
                    (Some(prev), Some(now)) => prev != now,
                    _ => false,
                };
                if sig_mismatch {
                    (0u64, None, true)
                } else {
                    (cur.byte_offset, cur.parser_state_json, false)
                }
            }
            Some(cur) => (0u64, cur.parser_state_json, false),
        }
    };

    Ok(Some(PendingFile {
        path,
        path_key,
        file_size,
        mtime_ns,
        start_offset,
        prev_state,
        is_archive,
        rewritten_existing,
    }))
}

#[allow(clippy::too_many_arguments)]
fn sync_pending_chunks<F, P>(
    storage: &mut Storage,
    adapter: &dyn AgentAdapter,
    pending: &[PendingFile],
    now_ms: i64,
    cached_engine: &mut Option<PricingEngine>,
    loaded_models: &mut HashSet<String>,
    load_engine: &mut F,
    stats: &mut AgentSyncStats,
    on_progress: &mut P,
) -> Result<()>
where
    F: FnMut(&Storage, &[String]) -> Result<PricingEngine>,
    P: FnMut(SyncProgress),
{
    const BATCH_SIZE: usize = 16;
    let agent = adapter.agent();
    let total_pending = pending.len();
    let mut done = 0usize;

    for chunk in pending.chunks(BATCH_SIZE) {
        let parsed_results = parse_chunk_parallel(adapter, chunk);

        // Ensure pricing entries are loaded ONLY for models present in this batch.
        let mut missing_models = Vec::new();
        for (_, res) in &parsed_results {
            if let Ok(parsed) = res {
                for ev in &parsed.events {
                    if loaded_models.insert(ev.model_normalized.clone()) {
                        missing_models.push(ev.model_normalized.clone());
                    }
                    if loaded_models.insert(ev.model_raw.clone()) {
                        missing_models.push(ev.model_raw.clone());
                    }
                }
            }
        }
        if !missing_models.is_empty() {
            if let Some(ref mut eng) = *cached_engine {
                eng.extend_for_models(storage, &missing_models)?;
            } else {
                *cached_engine = Some(load_engine(storage, &missing_models)?);
            }
        }

        let mut priced_batch = Vec::new();
        let mut metas_batch = Vec::new();
        let mut cursors_batch = Vec::with_capacity(chunk.len());
        let mut reconciled_files = Vec::new();

        for (idx, res) in parsed_results {
            let job = &chunk[idx];
            match res {
                Ok(parsed) => {
                    let complete_eof = job.is_archive || parsed.new_offset == job.file_size;

                    // If a previously ingested file was truncated or rewritten in place, require a
                    // confirmed valid replacement (non-empty complete parse with no malformed lines)
                    // before reconciling old DB records or advancing the cursor. This prevents
                    // transient empty/half-written/corrupt states from wiping historical usage.
                    if job.rewritten_existing
                        && (parsed.events.is_empty() || !complete_eof || parsed.malformed_lines > 0)
                    {
                        logging::warn(format!(
                            "Deferred incomplete/empty rewrite of {} (events={}, offset={}/{}, malformed={}); preserving prior history",
                            job.path.display(),
                            parsed.events.len(),
                            parsed.new_offset,
                            job.file_size,
                            parsed.malformed_lines
                        ));
                        stats.malformed_lines += parsed.malformed_lines;
                        continue;
                    }

                    stats.files_parsed += 1;
                    stats.malformed_lines += parsed.malformed_lines;
                    metas_batch.extend(parsed.session_metas);

                    // Reconcile stale keys for any file parsed completely from offset 0
                    // (both confirmed in-place rewrites AND manual cursor resets / re-indexing),
                    // while leaving deleted files untouched.
                    let should_reconcile = job.start_offset == 0
                        && !parsed.events.is_empty()
                        && complete_eof
                        && parsed.malformed_lines == 0;
                    if should_reconcile {
                        let surviving: HashSet<String> =
                            parsed.events.iter().map(|e| e.dedup_key.clone()).collect();
                        reconciled_files.push(SourceReconcile {
                            agent,
                            source_file: job.path_key.clone(),
                            surviving_dedup_keys: surviving,
                        });
                    }

                    if !parsed.events.is_empty() {
                        let engine = cached_engine
                            .as_ref()
                            .expect("engine initialized for non-empty events");
                        for ev in parsed.events {
                            let cost = engine.price_event(&ev);
                            priced_batch.push((ev, cost));
                        }
                    }

                    let content_sig = if job.is_archive {
                        None
                    } else {
                        compute_file_sig(&job.path, parsed.new_offset)
                    };
                    cursors_batch.push(IngestCursor {
                        file_path: job.path_key.clone(),
                        agent,
                        file_size: job.file_size,
                        mtime_ns: job.mtime_ns,
                        byte_offset: parsed.new_offset,
                        parser_state_json: parsed.next_state_json,
                        content_sig,
                        updated_at_ms: now_ms,
                    });
                }
                Err(err) => {
                    // Tolerate a single unreadable/locked file without losing old data or
                    // aborting remaining files; omit cursor update so next sync retries.
                    logging::warn(format!(
                        "Skipped unreadable log {}: {err}",
                        job.path.display()
                    ));
                    stats.malformed_lines += 1;
                }
            }
        }

        let upserted = storage.upsert_events_and_cursors_with_reconciliations(
            &priced_batch,
            &cursors_batch,
            &reconciled_files,
        )?;
        if !metas_batch.is_empty() {
            storage.upsert_session_metas(&metas_batch)?;
        }
        stats.events_upserted += upserted;
        done += chunk.len();

        if total_pending >= 4 {
            on_progress(SyncProgress {
                agent,
                files_done: done,
                files_total: total_pending,
                events_upserted: stats.events_upserted,
            });
        }
    }

    Ok(())
}

fn parse_chunk_parallel(
    adapter: &dyn AgentAdapter,
    chunk: &[PendingFile],
) -> Vec<(usize, Result<IncrementalParseResult>)> {
    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 6))
        .unwrap_or(4)
        .min(chunk.len());

    if worker_count <= 1 {
        return chunk
            .iter()
            .enumerate()
            .map(|(idx, job)| {
                (
                    idx,
                    adapter.parse_incremental(
                        &job.path,
                        job.start_offset,
                        job.prev_state.as_deref(),
                    ),
                )
            })
            .collect();
    }

    let next_idx = AtomicUsize::new(0);
    let mut results: Vec<(usize, Result<IncrementalParseResult>)> = Vec::with_capacity(chunk.len());
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let next_ref = &next_idx;
            handles.push(scope.spawn(move || {
                let mut local = Vec::new();
                loop {
                    let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                    if idx >= chunk.len() {
                        break;
                    }
                    let job = &chunk[idx];
                    let res = adapter.parse_incremental(
                        &job.path,
                        job.start_offset,
                        job.prev_state.as_deref(),
                    );
                    local.push((idx, res));
                }
                local
            }));
        }
        for h in handles {
            if let Ok(local) = h.join() {
                results.extend(local);
            }
        }
    });
    results.sort_by_key(|(idx, _)| *idx);
    results
}

/// Performs incremental log synchronization across all provided adapters, supporting
/// multi-threaded batch parsing and optional live progress callbacks.
/// `load_engine` is invoked lazily with the distinct models seen in the first non-empty batch.
pub fn sync_logs_with_adapters_progress<F, P>(
    storage: &mut Storage,
    adapters: &[Box<dyn AgentAdapter>],
    mut load_engine: F,
    mut on_progress: P,
) -> Result<SyncReport>
where
    F: FnMut(&Storage, &[String]) -> Result<PricingEngine>,
    P: FnMut(SyncProgress),
{
    let started = Instant::now();
    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut report = SyncReport {
        synced_at_ms: now_ms,
        ..Default::default()
    };
    let mut cached_engine: Option<PricingEngine> = None;
    let mut loaded_models: HashSet<String> = HashSet::new();

    for adapter in adapters {
        let agent = adapter.agent();
        let files = adapter.discover_files();
        let mut stats = AgentSyncStats {
            files_discovered: files.len(),
            ..Default::default()
        };

        // Prune orphaned cursors (e.g. `.jsonl` deleted after Codex compressed it to `.jsonl.zst`)
        // only when at least one root dir exists, preserving all historical `usage_events`.
        if adapter.root_dirs().iter().any(|r| r.exists()) {
            let live_set: HashSet<String> = files
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            let _ = storage.prune_missing_cursors_for_agent(agent, &live_set);
        }

        // Fast pass: collect only new or modified files (including rewritten files detected via signature).
        let mut pending: Vec<PendingFile> = Vec::new();
        for path in files {
            if let Some(pf) = prepare_pending_file(adapter.as_ref(), storage, path, false)? {
                pending.push(pf);
            }
        }

        if !pending.is_empty() {
            sync_pending_chunks(
                storage,
                adapter.as_ref(),
                &pending,
                now_ms,
                &mut cached_engine,
                &mut loaded_models,
                &mut load_engine,
                &mut stats,
                &mut on_progress,
            )?;
        }

        // Fast sidecar metadata sweep (e.g. Codex `state_*.sqlite` + `session_index.jsonl`).
        let sidecar_metas = adapter.collect_session_metadata();
        if !sidecar_metas.is_empty() {
            let _ = storage.upsert_session_metas(&sidecar_metas);
        }

        match agent {
            AgentKind::Claude => report.claude = stats,
            AgentKind::Codex => report.codex = stats,
            AgentKind::Agy => report.agy = stats,
        }
    }

    report.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

/// Fast targeted incremental sync for a small batch of file paths reported by a filesystem
/// watcher (skips directory traversal across hundreds of unchanged historical files).
pub fn sync_changed_paths(
    storage: &mut Storage,
    changed_paths: &[PathBuf],
    refresh_codex_meta: bool,
) -> Result<SyncReport> {
    let adapters = default_adapters();
    sync_changed_paths_with_adapters(
        storage,
        &adapters,
        changed_paths,
        refresh_codex_meta,
        PricingEngine::for_models,
    )
}

pub fn sync_changed_paths_with_adapters<F>(
    storage: &mut Storage,
    adapters: &[Box<dyn AgentAdapter>],
    changed_paths: &[PathBuf],
    refresh_codex_meta: bool,
    mut load_engine: F,
) -> Result<SyncReport>
where
    F: FnMut(&Storage, &[String]) -> Result<PricingEngine>,
{
    let started = Instant::now();
    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut report = SyncReport {
        synced_at_ms: now_ms,
        ..Default::default()
    };
    let mut cached_engine: Option<PricingEngine> = None;
    let mut loaded_models: HashSet<String> = HashSet::new();

    for adapter in adapters {
        let agent = adapter.agent();
        let mut seen = HashSet::new();
        let mut pending: Vec<PendingFile> = Vec::new();

        for path in changed_paths {
            if !adapter.matches_file(path) {
                continue;
            }
            let path_key = path.to_string_lossy().into_owned();
            if !seen.insert(path_key) {
                continue;
            }
            if let Some(pf) = prepare_pending_file(adapter.as_ref(), storage, path.clone(), true)? {
                pending.push(pf);
            }
        }

        let mut stats = AgentSyncStats {
            files_discovered: pending.len(),
            ..Default::default()
        };

        if !pending.is_empty() {
            let mut noop_progress = |_| {};
            sync_pending_chunks(
                storage,
                adapter.as_ref(),
                &pending,
                now_ms,
                &mut cached_engine,
                &mut loaded_models,
                &mut load_engine,
                &mut stats,
                &mut noop_progress,
            )?;
        }

        if agent == AgentKind::Codex && (refresh_codex_meta || stats.events_upserted > 0) {
            let sidecar_metas = adapter.collect_session_metadata();
            if !sidecar_metas.is_empty() {
                let _ = storage.upsert_session_metas(&sidecar_metas);
            }
        }

        match agent {
            AgentKind::Claude => report.claude = stats,
            AgentKind::Codex => report.codex = stats,
            AgentKind::Agy => report.agy = stats,
        }
    }

    report.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

/// Performs incremental log synchronization across all provided adapters.
/// `engine` is loaded lazily via `load_engine` only when at least one file has new bytes.
pub fn sync_logs_with_adapters_lazy<F>(
    storage: &mut Storage,
    adapters: &[Box<dyn AgentAdapter>],
    mut load_engine: F,
) -> Result<SyncReport>
where
    F: FnMut(&Storage) -> Result<PricingEngine>,
{
    sync_logs_with_adapters_progress(storage, adapters, |s, _| load_engine(s), |_| {})
}

pub fn sync_all_default_logs(storage: &mut Storage) -> Result<SyncReport> {
    sync_all_default_logs_with_progress(storage, |_| {})
}

pub fn sync_all_default_logs_with_progress<P>(
    storage: &mut Storage,
    on_progress: P,
) -> Result<SyncReport>
where
    P: FnMut(SyncProgress),
{
    let adapters = default_adapters();
    sync_logs_with_adapters_progress(storage, &adapters, PricingEngine::for_models, on_progress)
}

/// Commits a previously fetched `models.dev/api.json` response into SQLite cache, refusing to
/// replace existing prices on an empty upstream payload, and backfills historical `unpriced` events.
pub fn apply_models_dev_fetch(
    storage: &mut Storage,
    fetch_res: Result<ModelsDevFetch>,
) -> Result<PricingSyncReport> {
    let mut settings = storage.load_settings()?;
    let now_ms = chrono::Utc::now().timestamp_millis();

    match fetch_res {
        Ok(ModelsDevFetch::NotModified) => {
            settings.last_pricing_sync_ms = Some(now_ms);
            settings.last_pricing_error = None;
            storage.save_settings(&settings)?;

            let bf = reprice_events_indexed(storage, RepriceScope::UnpricedAll)?;
            Ok(PricingSyncReport {
                models_cached: storage.pricing_cache_count()?,
                not_modified: true,
                unpriced_backfilled: bf.events_updated,
                synced_at_ms: now_ms,
            })
        }
        Ok(ModelsDevFetch::Updated { entries, etag }) => {
            if entries.is_empty() {
                let err = TokTallyError::Http(
                    "models.dev returned an empty catalog; keeping existing cached prices"
                        .to_owned(),
                );
                settings.last_pricing_error = Some(err.to_string());
                let _ = storage.save_settings(&settings);
                return Err(err);
            }
            let count = entries.len();
            storage.replace_pricing_cache(&entries)?;
            settings.last_pricing_sync_ms = Some(now_ms);
            settings.last_pricing_etag = etag;
            settings.last_pricing_error = None;
            storage.save_settings(&settings)?;

            let bf = reprice_events_indexed(storage, RepriceScope::UnpricedAll)?;
            Ok(PricingSyncReport {
                models_cached: count,
                not_modified: false,
                unpriced_backfilled: bf.events_updated,
                synced_at_ms: now_ms,
            })
        }
        Err(err) => {
            settings.last_pricing_error = Some(err.to_string());
            let _ = storage.save_settings(&settings);
            Err(err)
        }
    }
}

/// Syncs `models.dev/api.json` into SQLite cache, preserving user overrides, and
/// automatically backfills any historical `unpriced` events.
pub fn sync_models_dev_pricing(
    storage: &mut Storage,
    force_ignore_etag: bool,
) -> Result<PricingSyncReport> {
    let settings = storage.load_settings()?;
    let etag = if force_ignore_etag {
        None
    } else {
        settings.last_pricing_etag.as_deref()
    };
    let fetch_res = fetch_models_dev(etag);
    apply_models_dev_fetch(storage, fetch_res)
}

/// Validates a user pricing override against the local catalog before saving:
/// - rejects unknown `alias_to_model_key` targets so typos never silently fall back to $0 or no-op,
/// - rejects one-sided input/output overrides when neither the alias nor the model's catalog entry
///   can supply the missing side.
pub fn validate_pricing_override(
    storage: &Storage,
    override_entry: &ModelPricingOverride,
) -> Result<()> {
    let mut lookup_models = vec![override_entry.model_pattern.clone()];
    let alias = override_entry
        .alias_to_model_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(a) = alias {
        lookup_models.push(a.to_owned());
    }
    let engine = PricingEngine::for_models(storage, &lookup_models)?;

    let alias_hit = if let Some(a) = alias {
        let hit = engine.lookup_cache_with_fallbacks(a).is_some();
        if !hit {
            return Err(TokTallyError::InvalidData(format!(
                "价格目录中未找到别名模型 \"{a}\"，请核对目录模型键或先同步价格目录"
            )));
        }
        true
    } else {
        false
    };

    let catalog_hit = engine
        .lookup_cache_with_fallbacks(&override_entry.model_pattern)
        .is_some();
    let has_base = alias_hit || catalog_hit;

    let has_any_rate = override_entry.input_per_m.is_some()
        || override_entry.output_per_m.is_some()
        || override_entry.cache_read_per_m.is_some()
        || override_entry.cache_write_5m_per_m.is_some()
        || override_entry.cache_write_1h_per_m.is_some();

    if alias.is_none() && !has_any_rate {
        return Err(TokTallyError::InvalidData(
            "请填写自定义单价，或填写有效的目录模型别名".to_owned(),
        ));
    }

    if !has_base && (override_entry.input_per_m.is_none() || override_entry.output_per_m.is_none())
    {
        return Err(TokTallyError::InvalidData(
            "该模型无可用基础价，请同时填写输入和输出单价（免费模型可填 0）".to_owned(),
        ));
    }

    Ok(())
}

/// Saves a validated user override/alias and automatically backfills any `unpriced` history
/// for that model (leaving previously-priced history untouched unless explicitly repriced).
pub fn save_override_and_backfill(
    storage: &mut Storage,
    override_entry: &ModelPricingOverride,
) -> Result<RepriceReport> {
    validate_pricing_override(storage, override_entry)?;
    storage.upsert_pricing_override(override_entry)?;
    reprice_events_indexed(
        storage,
        RepriceScope::UnpricedModel(&override_entry.model_pattern),
    )
}

/// Returns true iff automatic pricing sync is enabled (`pricing_sync_interval_hours > 0`)
/// and the cache is either empty or older than `pricing_sync_interval_hours`.
pub fn should_auto_sync_pricing(storage: &Storage) -> Result<bool> {
    let settings = storage.load_settings()?;
    if settings.pricing_sync_interval_hours == 0 {
        return Ok(false);
    }
    if storage.pricing_cache_count()? == 0 {
        return Ok(true);
    }
    let Some(last_ms) = settings.last_pricing_sync_ms else {
        return Ok(true);
    };
    let interval_ms = (settings.pricing_sync_interval_hours as i64) * 3600 * 1000;
    let now_ms = chrono::Utc::now().timestamp_millis();
    Ok(now_ms.saturating_sub(last_ms) >= interval_ms)
}

pub fn default_agent_diagnostics(storage: &Storage) -> Result<Vec<AgentScanDiagnostic>> {
    let adapters = default_adapters();
    let root_map: Vec<(AgentKind, Vec<String>)> = adapters
        .iter()
        .map(|a| {
            (
                a.agent(),
                a.root_dirs()
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect(),
            )
        })
        .collect();
    storage.query_agent_diagnostics(&root_map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::codex::CodexAdapter;
    use std::io::Write;

    #[test]
    fn sync_changed_paths_incrementally_ingests_and_reports_new_request_ids() {
        let base = std::env::temp_dir().join(format!("toktally_watch_sync_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let sessions_dir = base.join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        let file = sessions_dir.join("rollout.jsonl");

        let mut f = fs::File::create(&file).unwrap();
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-16T10:00:00.000Z","type":"session_meta","payload":{{"id":"sess-live","cwd":"D:\\code\\demo"}}}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-16T10:00:01.000Z","type":"turn_context","payload":{{"model":"gpt-5.6-sol"}}}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-16T10:00:05.000Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":500,"cached_input_tokens":200,"output_tokens":150,"reasoning_output_tokens":0,"total_tokens":650}}}}}}}}"#
        )
        .unwrap();
        drop(f);

        let mut storage = Storage::open_in_memory().unwrap();
        let adapters: Vec<Box<dyn AgentAdapter>> =
            vec![Box::new(CodexAdapter::with_roots(vec![sessions_dir]))];

        let before1 = storage.query_latest_request_id().unwrap();
        assert_eq!(before1, 0);

        let rep1 = sync_changed_paths_with_adapters(
            &mut storage,
            &adapters,
            std::slice::from_ref(&file),
            false,
            PricingEngine::for_models,
        )
        .unwrap();
        assert_eq!(rep1.total_events_upserted(), 1);
        let new1 = storage.query_request_ids_after(before1, 50).unwrap();
        assert_eq!(new1.len(), 1);

        // Append a second turn and sync ONLY this file again.
        let mut f = fs::OpenOptions::new().append(true).open(&file).unwrap();
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-16T10:01:05.000Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":1200,"cached_input_tokens":600,"output_tokens":350,"reasoning_output_tokens":0,"total_tokens":1550}}}}}}}}"#
        )
        .unwrap();
        drop(f);

        let before2 = storage.query_latest_request_id().unwrap();
        let rep2 = sync_changed_paths_with_adapters(
            &mut storage,
            &adapters,
            std::slice::from_ref(&file),
            false,
            PricingEngine::for_models,
        )
        .unwrap();
        assert_eq!(rep2.total_events_upserted(), 1);
        let new2 = storage.query_request_ids_after(before2, 50).unwrap();
        assert_eq!(new2.len(), 1);
        assert!(new2[0] > new1[0]);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn should_auto_sync_pricing_respects_disabled_interval_even_when_cache_empty() {
        let storage = Storage::open_in_memory().unwrap();
        assert_eq!(storage.pricing_cache_count().unwrap(), 0);
        // Default interval (6h) on empty cache should auto-sync.
        assert!(should_auto_sync_pricing(&storage).unwrap());

        // Setting interval to 0 (disabled) must suppress auto-sync even when cache is empty.
        let mut settings = storage.load_settings().unwrap();
        settings.pricing_sync_interval_hours = 0;
        storage.save_settings(&settings).unwrap();
        assert!(!should_auto_sync_pricing(&storage).unwrap());
    }

    #[test]
    fn apply_models_dev_fetch_rejects_empty_catalog_and_preserves_cache_and_etag() {
        use crate::model::ModelPricingCacheEntry;

        let mut storage = Storage::open_in_memory().unwrap();
        storage
            .replace_pricing_cache(&[ModelPricingCacheEntry {
                model_key: "openai/gpt-6.3-astra".to_owned(),
                provider_id: "openai".to_owned(),
                model_id: "gpt-6.3-astra".to_owned(),
                display_name: "GPT-6.3 Astra".to_owned(),
                input_per_m: 2.0,
                output_per_m: 10.0,
                cache_read_per_m: Some(0.2),
                cache_write_per_m: None,
                release_date: Some("2026-12-11".to_owned()),
                synced_at_ms: 1,
            }])
            .unwrap();
        let mut settings = storage.load_settings().unwrap();
        settings.last_pricing_etag = Some("\"etag-v1\"".to_owned());
        storage.save_settings(&settings).unwrap();

        let err = apply_models_dev_fetch(
            &mut storage,
            Ok(ModelsDevFetch::Updated {
                entries: Vec::new(),
                etag: Some("\"etag-empty\"".to_owned()),
            }),
        )
        .unwrap_err();
        assert!(err.to_string().contains("empty catalog"));
        assert_eq!(storage.pricing_cache_count().unwrap(), 1);

        let after = storage.load_settings().unwrap();
        assert_eq!(after.last_pricing_etag.as_deref(), Some("\"etag-v1\""));
        assert!(after.last_pricing_error.is_some());
    }

    #[test]
    fn sync_replaces_truncated_file_atomically() {
        let base = std::env::temp_dir().join(format!("toktally_trunc_sync_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let sessions_dir = base.join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        let file = sessions_dir.join("rollout-2026-12-16-trunc.jsonl");

        // Write 2 turns (~700 bytes).
        fs::write(
            &file,
            concat!(
                "{\"timestamp\":\"2026-12-16T10:00:00.000Z\",\"type\":\"session_meta\",\"payload\":{\"id\":\"sess-trunc\",\"cwd\":\"D:\\\\work\\\\TokTally\"}}\n",
                "{\"timestamp\":\"2026-12-16T10:00:01.000Z\",\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5.6-sol\"}}\n",
                "{\"timestamp\":\"2026-12-16T10:00:05.000Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":500,\"cached_input_tokens\":200,\"output_tokens\":150,\"reasoning_output_tokens\":0,\"total_tokens\":650}}}}\n",
                "{\"timestamp\":\"2026-12-16T10:01:05.000Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":1200,\"cached_input_tokens\":600,\"output_tokens\":350,\"reasoning_output_tokens\":0,\"total_tokens\":1550}}}}\n",
            ),
        )
        .unwrap();

        let mut storage = Storage::open_in_memory().unwrap();
        let adapters: Vec<Box<dyn AgentAdapter>> =
            vec![Box::new(CodexAdapter::with_roots(vec![sessions_dir]))];

        sync_logs_with_adapters_lazy(&mut storage, &adapters, |s| {
            PricingEngine::for_models(s, &[])
        })
        .unwrap();
        assert_eq!(storage.query_total_event_count().unwrap(), 2);

        // Truncate & rewrite with 1 smaller event.
        fs::write(
            &file,
            concat!(
                "{\"timestamp\":\"2026-12-16T11:00:00.000Z\",\"type\":\"session_meta\",\"payload\":{\"id\":\"sess-trunc\",\"cwd\":\"D:\\\\work\\\\TokTally\"}}\n",
                "{\"timestamp\":\"2026-12-16T11:00:01.000Z\",\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5.6-sol\"}}\n",
                "{\"timestamp\":\"2026-12-16T11:00:05.000Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":300,\"cached_input_tokens\":100,\"output_tokens\":80,\"reasoning_output_tokens\":0,\"total_tokens\":380}}}}\n",
            ),
        )
        .unwrap();

        sync_logs_with_adapters_lazy(&mut storage, &adapters, |s| {
            PricingEngine::for_models(s, &[])
        })
        .unwrap();
        assert_eq!(storage.query_total_event_count().unwrap(), 1);
        let kpi = storage
            .query_kpi(&crate::model::UsageFilter::default())
            .unwrap();
        assert_eq!(kpi.total_tokens, 380);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rewrite_matrix_covers_same_len_longer_incomplete_surviving_cost_and_rescan() {
        use crate::adapters::claude::ClaudeAdapter;
        use crate::model::{ModelPricingCacheEntry, UsageFilter};

        let line_a = "{\"type\":\"assistant\",\"timestamp\":\"2026-12-16T10:00:01.000Z\",\"requestId\":\"req-A\",\"sessionId\":\"sess-rw\",\"message\":{\"id\":\"msg-A\",\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":40,\"output_tokens\":200}}}\n";
        let line_b = "{\"type\":\"assistant\",\"timestamp\":\"2026-12-16T10:00:02.000Z\",\"requestId\":\"req-B\",\"sessionId\":\"sess-rw\",\"message\":{\"id\":\"msg-B\",\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":140,\"output_tokens\":200}}}\n";
        let line_c = "{\"type\":\"assistant\",\"timestamp\":\"2026-12-16T10:00:03.000Z\",\"requestId\":\"req-C\",\"sessionId\":\"sess-rw\",\"message\":{\"id\":\"msg-C\",\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":240,\"output_tokens\":200}}}\n";
        // Pad line_a with 1 valid JSON space so its byte length equals line_b exactly.
        let line_a_eq = "{\"type\":\"assistant\",\"timestamp\":\"2026-12-16T10:00:01.000Z\",\"requestId\":\"req-A\",\"sessionId\":\"sess-rw\",\"message\":{\"id\":\"msg-A\",\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\": 40,\"output_tokens\":200}}}\n";
        assert_eq!(line_a_eq.len(), line_b.len());

        let base = std::env::temp_dir().join(format!("toktally_rw_matrix_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let proj = base.join("proj");
        fs::create_dir_all(&proj).unwrap();
        let file = proj.join("sess-rw.jsonl");

        let bump_write = |path: &Path, content: &str| {
            // Ensure NTFS mtime ticks forward cleanly for deterministic full-scan detection.
            std::thread::sleep(std::time::Duration::from_millis(25));
            fs::write(path, content).unwrap();
        };

        let make_price = |inp: f64, out: f64| {
            vec![ModelPricingCacheEntry {
                model_key: "anthropic/claude-opus-5-5".to_owned(),
                provider_id: "anthropic".to_owned(),
                model_id: "claude-opus-5-5".to_owned(),
                display_name: "Claude Opus 5.5".to_owned(),
                input_per_m: inp,
                output_per_m: out,
                cache_read_per_m: None,
                cache_write_per_m: None,
                release_date: None,
                synced_at_ms: 1,
            }]
        };

        let adapters: Vec<Box<dyn AgentAdapter>> =
            vec![Box::new(ClaudeAdapter::with_roots(vec![proj.clone()]))];

        // Case 1: Same-length overwrite A -> B (verified on full sync).
        {
            let mut st = Storage::open_in_memory().unwrap();
            fs::write(&file, line_a_eq).unwrap();
            sync_logs_with_adapters_lazy(&mut st, &adapters, |s| PricingEngine::for_models(s, &[]))
                .unwrap();
            assert_eq!(
                st.query_kpi(&UsageFilter::default()).unwrap().total_tokens,
                240
            );

            bump_write(&file, line_b);
            sync_logs_with_adapters_lazy(&mut st, &adapters, |s| PricingEngine::for_models(s, &[]))
                .unwrap();
            let kpi = st.query_kpi(&UsageFilter::default()).unwrap();
            assert_eq!(kpi.requests, 1);
            assert_eq!(kpi.total_tokens, 340);
        }

        // Case 2: Longer overwrite A -> B + C (verified on targeted sync_changed_paths).
        {
            let mut st = Storage::open_in_memory().unwrap();
            fs::write(&file, line_a).unwrap();
            sync_changed_paths_with_adapters(
                &mut st,
                &adapters,
                std::slice::from_ref(&file),
                false,
                PricingEngine::for_models,
            )
            .unwrap();
            assert_eq!(
                st.query_kpi(&UsageFilter::default()).unwrap().total_tokens,
                240
            );

            bump_write(&file, &format!("{line_b}{line_c}"));
            sync_changed_paths_with_adapters(
                &mut st,
                &adapters,
                std::slice::from_ref(&file),
                false,
                PricingEngine::for_models,
            )
            .unwrap();
            let kpi = st.query_kpi(&UsageFilter::default()).unwrap();
            assert_eq!(kpi.requests, 2);
            assert_eq!(kpi.total_tokens, 780);
        }

        // Case 3: Empty file, 40-byte incomplete line, and single corrupt JSON line preserve A.
        for bad_content in ["", &line_b[..40], "{not-valid-json\n"] {
            let mut st = Storage::open_in_memory().unwrap();
            fs::write(&file, line_a).unwrap();
            sync_logs_with_adapters_lazy(&mut st, &adapters, |s| PricingEngine::for_models(s, &[]))
                .unwrap();
            let cur_before = st
                .get_cursor(&file.to_string_lossy())
                .unwrap()
                .expect("cursor should exist");

            bump_write(&file, bad_content);
            sync_logs_with_adapters_lazy(&mut st, &adapters, |s| PricingEngine::for_models(s, &[]))
                .unwrap();
            let kpi = st.query_kpi(&UsageFilter::default()).unwrap();
            assert_eq!(kpi.requests, 1);
            assert_eq!(kpi.total_tokens, 240);
            let cur_after = st
                .get_cursor(&file.to_string_lossy())
                .unwrap()
                .expect("cursor should be preserved");
            assert_eq!(cur_after.byte_offset, cur_before.byte_offset);
        }

        // Case 4: File had `A + {}`, price doubles, trailing `{}` trimmed -> A preserves $0.0022.
        {
            let mut st = Storage::open_in_memory().unwrap();
            st.replace_pricing_cache(&make_price(5.0, 10.0)).unwrap();
            fs::write(&file, format!("{line_a}{{}}\n")).unwrap();
            sync_logs_with_adapters_lazy(&mut st, &adapters, |s| {
                PricingEngine::for_models(s, &["claude-opus-5-5".into()])
            })
            .unwrap();
            let cost_before = st
                .query_kpi(&UsageFilter::default())
                .unwrap()
                .total_cost_usd;
            assert!((cost_before - 0.0022).abs() < 1e-9);

            // Double catalog price, then remove trailing `{}` (file shrinks -> truncated).
            st.replace_pricing_cache(&make_price(10.0, 20.0)).unwrap();
            bump_write(&file, line_a);
            sync_logs_with_adapters_lazy(&mut st, &adapters, |s| {
                PricingEngine::for_models(s, &["claude-opus-5-5".into()])
            })
            .unwrap();
            let kpi = st.query_kpi(&UsageFilter::default()).unwrap();
            assert_eq!(kpi.requests, 1);
            assert!((kpi.total_cost_usd - 0.0022).abs() < 1e-9);
        }

        // Case 5: Reset cursors + rescan cleans stale A from rewritten file while preserving
        //         history from a separately deleted file D.
        {
            let mut st = Storage::open_in_memory().unwrap();
            let deleted_file = proj.join("sess-deleted.jsonl");
            fs::write(&file, line_a_eq).unwrap();
            fs::write(&deleted_file, line_c).unwrap();
            sync_logs_with_adapters_lazy(&mut st, &adapters, |s| PricingEngine::for_models(s, &[]))
                .unwrap();
            assert_eq!(st.query_total_event_count().unwrap(), 2);

            // Delete `sess-deleted.jsonl` and overwrite `sess-rw.jsonl` with B, then reset cursors.
            fs::remove_file(&deleted_file).unwrap();
            fs::write(&file, line_b).unwrap();
            st.reset_all_cursors().unwrap();
            sync_logs_with_adapters_lazy(&mut st, &adapters, |s| PricingEngine::for_models(s, &[]))
                .unwrap();
            let kpi = st.query_kpi(&UsageFilter::default()).unwrap();
            // Surviving B (340) + deleted-file history C (440) = 780; stale A (240) is pruned!
            assert_eq!(kpi.requests, 2);
            assert_eq!(kpi.total_tokens, 780);
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn save_override_rejects_unknown_alias_and_allows_explicit_free_or_valid_alias() {
        use crate::model::{
            ModelPricingCacheEntry, ParsedEvent, PricedCost, PricingStatus, UsageFilter,
        };

        let mut st = Storage::open_in_memory().unwrap();
        let ev = ParsedEvent {
            agent: AgentKind::Claude,
            dedup_key: "ov-1".to_owned(),
            session_id: "s1".to_owned(),
            project_name: None,
            timestamp_ms: 1_797_000_000_000,
            local_date: "2026-12-16".to_owned(),
            local_hour: 10,
            model_raw: "mystery-model".to_owned(),
            model_normalized: "mystery-model".to_owned(),
            uncached_input_tokens: 40,
            cache_read_tokens: 0,
            cache_write_5m_tokens: 0,
            cache_write_1h_tokens: 0,
            output_tokens: 200,
            reasoning_tokens: 0,
            is_subagent: false,
            source_file: "m.jsonl".to_owned(),
            ttft_ms: None,
            duration_ms: None,
            speed_estimated: false,
        };
        st.upsert_events_batch(&[(ev, PricedCost::unpriced())], None)
            .unwrap();

        // 1. Unknown alias + partial input on unpriced model MUST be rejected without poisoning DB.
        let bad_ov = ModelPricingOverride {
            model_pattern: "mystery-model".to_owned(),
            alias_to_model_key: Some("google/missing".to_owned()),
            input_per_m: Some(5.0),
            output_per_m: None,
            cache_read_per_m: None,
            cache_write_5m_per_m: None,
            cache_write_1h_per_m: None,
            locked_from_sync: true,
            updated_at_ms: 1,
        };
        assert!(save_override_and_backfill(&mut st, &bad_ov).is_err());
        assert!(st.load_pricing_overrides().unwrap().is_empty());
        assert_eq!(
            st.query_kpi(&UsageFilter::default())
                .unwrap()
                .unpriced_requests,
            1
        );

        // 2. Once catalog includes `google/missing` ($5/$10), saving the alias succeeds & backfills $0.0022.
        st.replace_pricing_cache(&[ModelPricingCacheEntry {
            model_key: "google/missing".to_owned(),
            provider_id: "google".to_owned(),
            model_id: "missing".to_owned(),
            display_name: "Missing".to_owned(),
            input_per_m: 5.0,
            output_per_m: 10.0,
            cache_read_per_m: None,
            cache_write_per_m: None,
            release_date: None,
            synced_at_ms: 1,
        }])
        .unwrap();
        let rep = save_override_and_backfill(&mut st, &bad_ov).unwrap();
        assert_eq!(rep.events_updated, 1);
        let kpi = st.query_kpi(&UsageFilter::default()).unwrap();
        assert_eq!(kpi.unpriced_requests, 0);
        assert!((kpi.total_cost_usd - 0.0022).abs() < 1e-9);

        // 3. Explicit free model (0.0 / 0.0) without alias or catalog succeeds cleanly.
        let free_ov = ModelPricingOverride {
            model_pattern: "local-free-model".to_owned(),
            alias_to_model_key: None,
            input_per_m: Some(0.0),
            output_per_m: Some(0.0),
            cache_read_per_m: None,
            cache_write_5m_per_m: None,
            cache_write_1h_per_m: None,
            locked_from_sync: true,
            updated_at_ms: 2,
        };
        save_override_and_backfill(&mut st, &free_ov).unwrap();
        let eng = PricingEngine::for_models(&st, &["local-free-model".into()]).unwrap();
        let rates = eng.resolve_rates("local-free-model", None).unwrap();
        assert_eq!(rates.status, PricingStatus::Custom);
        assert!((rates.input_per_m - 0.0).abs() < 1e-9);
        assert!((rates.output_per_m - 0.0).abs() < 1e-9);
    }
}
