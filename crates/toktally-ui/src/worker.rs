use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use rune::{AppHandle, Tray};
use toktally_core::error::TokTallyError;
use toktally_core::logging;
use toktally_core::model::{RequestRow, RequestSort, UsageFilter};
use toktally_core::pricing::models_dev::fetch_models_dev;
use toktally_core::pricing::{RepriceScope, reprice_events_indexed};
use toktally_core::storage::Storage;
use toktally_core::sync::{
    SyncProgress, apply_models_dev_fetch, save_override_and_backfill, should_auto_sync_pricing,
    sync_all_default_logs, sync_all_default_logs_with_progress, sync_changed_paths,
};
use toktally_core::update::{UpdateCheckResult, check_for_updates};

use crate::desktop;
use crate::state::{
    AppState, DaySelection, DetailMode, NavTab, PricingFetchTrigger, QueryParams, UpdateUiState,
    WorkerCmd, build_snapshot, query_detail_page_clamped,
};
use crate::watcher::LogWatcher;

const FS_DEBOUNCE: Duration = Duration::from_millis(350);
const FS_MAX_WAIT: Duration = Duration::from_millis(1_200);
const HIGHLIGHT_DURATION: Duration = Duration::from_millis(2_400);
const BANNER_DURATION: Duration = Duration::from_millis(3_500);
const IDLE_TICK: Duration = Duration::from_secs(15);
/// Maximum newly-arrived rows in one burst that play the top push-down spring.
/// Larger bursts land immediately with highlight so the whole page doesn't fly.
const MAX_ANIMATED_INSERT_ROWS: usize = 5;

fn should_animate_request_push(
    s: &AppState,
    new_ids: &[i64],
    next_requests: &[RequestRow],
) -> bool {
    if new_ids.is_empty() || new_ids.len() > MAX_ANIMATED_INSERT_ROWS {
        return false;
    }
    if s.nav != NavTab::Details
        || s.detail_mode != DetailMode::Requests
        || s.detail_page != 0
        || s.request_sort != RequestSort::default()
        || s.snapshot.requests.is_empty()
    {
        return false;
    }
    let has_visible_new = next_requests.iter().any(|r| new_ids.contains(&r.id));
    let has_staying_old = next_requests
        .iter()
        .any(|r| s.snapshot.requests.iter().any(|old| old.id == r.id));
    has_visible_new && has_staying_old
}

pub fn spawn_worker(
    handle: AppHandle<AppState>,
    tray: Option<Arc<Tray>>,
    initial_page_size: usize,
) -> (Sender<WorkerCmd>, thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel::<WorkerCmd>();
    let watch_tx = tx.clone();
    let join = thread::Builder::new()
        .name("toktally-worker".into())
        .spawn(move || worker_loop(rx, watch_tx, handle, tray, initial_page_size.max(1)))
        .expect("spawn toktally-worker thread");
    (tx, join)
}

fn refresh_tray_tooltip(tray: Option<&Tray>, storage: &Storage) {
    let Some(tray) = tray else {
        return;
    };
    let today = Local::now().format("%Y-%m-%d").to_string();
    let filter = UsageFilter {
        start_date: Some(today.clone()),
        end_date: Some(today),
        ..Default::default()
    };
    if let Ok(kpi) = storage.query_kpi(&filter) {
        desktop::update_tray_tooltip(
            Some(tray),
            kpi.total_tokens,
            kpi.total_cost_usd,
            kpi.requests,
        );
    }
}

fn sync_watcher_state(
    enabled: bool,
    watcher: &mut Option<LogWatcher>,
    watch_tx: &Sender<WorkerCmd>,
    handle: &AppHandle<AppState>,
) {
    if enabled {
        if watcher.is_none() {
            *watcher = LogWatcher::start(watch_tx.clone());
            if let Some(ref w) = *watcher {
                logging::info(format!(
                    "Live log watcher started ({} directories)",
                    w.watched_dir_count()
                ));
            } else {
                logging::warn("Live log watcher could not start (no watchable directories)");
            }
        }
    } else if watcher.is_some() {
        *watcher = None;
        logging::info("Live log watcher stopped");
    }
    let active = watcher.as_ref().is_some_and(|w| w.watched_dir_count() > 0);
    handle.update(move |s, _| {
        s.live_watch_active = active;
    });
}

fn is_mutating_cmd(cmd: &WorkerCmd) -> bool {
    matches!(
        cmd,
        WorkerCmd::SaveOverride { .. }
            | WorkerCmd::DeleteOverride { .. }
            | WorkerCmd::RepriceModel { .. }
            | WorkerCmd::RepriceAll { .. }
            | WorkerCmd::SaveSettings { .. }
            | WorkerCmd::PricingFetched { .. }
            | WorkerCmd::ResetAndRescan(_)
    )
}

fn spawn_pricing_fetch(
    storage: &Storage,
    force_ignore_etag: bool,
    trigger: PricingFetchTrigger,
    query: Option<QueryParams>,
    watch_tx: &Sender<WorkerCmd>,
    in_flight: &mut bool,
) -> bool {
    if *in_flight {
        return false;
    }
    *in_flight = true;
    let etag = if force_ignore_etag {
        None
    } else {
        storage
            .load_settings()
            .ok()
            .and_then(|s| s.last_pricing_etag)
    };
    let tx = watch_tx.clone();
    match thread::Builder::new()
        .name("toktally-pricing-fetch".into())
        .spawn(move || {
            let result = fetch_models_dev(etag.as_deref()).map_err(|e| e.to_string());
            let _ = tx.send(WorkerCmd::PricingFetched {
                trigger,
                result,
                query,
            });
        }) {
        Ok(_) => true,
        Err(e) => {
            *in_flight = false;
            logging::warn(format!("Failed to spawn pricing fetch thread: {e}"));
            false
        }
    }
}

pub(crate) fn select_pricing_fetched_query(
    last_query: Option<&QueryParams>,
    fallback_query: Option<&QueryParams>,
    default_qp: &QueryParams,
) -> QueryParams {
    // Always prefer the worker's latest active filter (`last_query`) over the stale query
    // captured when the async pricing download started.
    last_query
        .or(fallback_query)
        .cloned()
        .unwrap_or_else(|| default_qp.clone())
}

fn worker_loop(
    rx: Receiver<WorkerCmd>,
    watch_tx: Sender<WorkerCmd>,
    handle: AppHandle<AppState>,
    tray: Option<Arc<Tray>>,
    initial_page_size: usize,
) {
    logging::info("TokTally background worker started");
    let mut storage = match Storage::open_default() {
        Ok(s) => s,
        Err(e) => {
            logging::error(format!("Failed to open local SQLite storage: {e}"));
            let msg = format!("打开本地数据库失败: {e}");
            handle.update(move |s, _| {
                s.syncing_logs = false;
                s.syncing_pricing = false;
                s.status_banner = Some(msg);
            });
            return;
        }
    };

    // Reconcile persisted launch-at-login flag with the live Windows Run registry entry
    // in case the user toggled TokTally inside Task Manager Startup Apps.
    let mut init_settings = storage.load_settings().unwrap_or_default();
    let reg_launch = desktop::is_launch_at_login_enabled();
    if init_settings.launch_at_login != reg_launch {
        init_settings.launch_at_login = reg_launch;
        let _ = storage.save_settings(&init_settings);
    }

    // Populate tray tooltip immediately from cached DB before background sync completes.
    refresh_tray_tooltip(tray.as_deref(), &storage);

    // Startup background sync: kick off models.dev HTTP fetch on its own thread (never blocks
    // log scanning or UI filter queries for up to 30s on slow/offline networks), then run
    // incremental log scan immediately.
    let default_qp = QueryParams::default_with_page_size(initial_page_size);
    let mut last_query: Option<QueryParams> = None;
    let mut last_log_tick = Instant::now();
    let mut last_pricing_tick = Instant::now();
    let mut last_local_date = Local::now().format("%Y-%m-%d").to_string();
    let mut pricing_fetch_in_flight = false;

    let need_pricing = should_auto_sync_pricing(&storage).unwrap_or(false);
    if need_pricing
        && spawn_pricing_fetch(
            &storage,
            false,
            PricingFetchTrigger::Startup,
            None,
            &watch_tx,
            &mut pricing_fetch_in_flight,
        )
    {
        handle.update(|s, _| {
            s.syncing_pricing = true;
            s.status_banner = Some("正在后台同步模型价格...".to_owned());
        });
    }

    handle.update(|s, _| {
        s.syncing_logs = true;
    });
    let init_sync = sync_all_default_logs_with_progress(&mut storage, |p: SyncProgress| {
        let msg = format!(
            "正在导入 {} 日志 ({}/{})，已入库 {} 条...",
            p.agent.short_name(),
            p.files_done,
            p.files_total,
            p.events_upserted
        );
        handle.update(move |s, _| {
            s.status_banner = Some(msg);
        });
    });
    if let Err(ref e) = init_sync {
        logging::error(format!("Startup log scan error: {e}"));
    }
    // Auto-backfill any historical unpriced rows now covered by built-in rules or cached pricing.
    // Loads 0 pricing rows when no unpriced events exist.
    let _ = reprice_events_indexed(&mut storage, RepriceScope::UnpricedAll);
    let mut banner_clear_at: Option<Instant> = None;
    refresh_tray_tooltip(tray.as_deref(), &storage);
    if let Ok(snap) = build_snapshot(&storage, &default_qp) {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let banner = match init_sync {
            Ok(rep) if rep.total_events_upserted() > 0 => Some(format!(
                "日志已同步：更新 {} 条记录",
                rep.total_events_upserted()
            )),
            Ok(_) => None,
            Err(e) => Some(format!("日志扫描异常: {e}")),
        };
        if banner.is_some() {
            banner_clear_at = Some(Instant::now() + BANNER_DURATION);
        }
        handle.update(move |s, _| {
            s.syncing_logs = false;
            s.last_log_sync_ms = Some(now_ms);
            s.status_banner = banner;
            s.snapshot = snap;
        });
    }

    let mut watcher: Option<LogWatcher> = None;
    sync_watcher_state(
        init_settings.live_watch_enabled,
        &mut watcher,
        &watch_tx,
        &handle,
    );

    let mut pending_fs_paths: HashSet<PathBuf> = HashSet::new();
    let mut pending_codex_meta = false;
    let mut pending_full_scan = false;
    let mut fs_first_seen: Option<Instant> = None;
    let mut fs_flush_at: Option<Instant> = None;
    let mut highlight_clear_at: Option<Instant> = None;
    let mut shutdown_ack: Option<SyncSender<()>> = None;

    // Event + live watcher debounce + periodic schedule loop (0% CPU while idle).
    'worker: loop {
        let now = Instant::now();
        let mut wait = IDLE_TICK;
        if let Some(deadline) = fs_flush_at {
            wait = wait.min(deadline.saturating_duration_since(now));
        }
        if let Some(deadline) = highlight_clear_at {
            wait = wait.min(deadline.saturating_duration_since(now));
        }
        if let Some(deadline) = banner_clear_at {
            wait = wait.min(deadline.saturating_duration_since(now));
        }

        match rx.recv_timeout(wait) {
            Ok(cmd) => {
                // Coalesce burst interactive commands of the same kind so rapid typing/clicks
                // only execute the latest request; fold FsChanged batches directly into pending state.
                let mut current = Some(cmd);
                let mut shutdown_requested = false;
                while let Some(c) = current.take() {
                    if let WorkerCmd::Shutdown(ack) = c {
                        shutdown_ack = ack;
                        break 'worker;
                    }
                    if let WorkerCmd::FsChanged(batch) = c {
                        let t = Instant::now();
                        pending_fs_paths.extend(batch.log_paths);
                        pending_codex_meta |= batch.codex_meta_changed;
                        pending_full_scan |= batch.needs_full_scan;
                        let first = *fs_first_seen.get_or_insert(t);
                        let cap = first + FS_MAX_WAIT;
                        fs_flush_at = Some((t + FS_DEBOUNCE).min(cap));
                        current = rx.try_recv().ok();
                        continue;
                    }

                    let mut coalesced = c;
                    let mut next_pending: Option<WorkerCmd> = None;
                    while let Ok(next) = rx.try_recv() {
                        if let WorkerCmd::Shutdown(ack) = next {
                            shutdown_ack = ack;
                            shutdown_requested = true;
                            break;
                        }
                        if let WorkerCmd::FsChanged(batch) = next {
                            let t = Instant::now();
                            pending_fs_paths.extend(batch.log_paths);
                            pending_codex_meta |= batch.codex_meta_changed;
                            pending_full_scan |= batch.needs_full_scan;
                            let first = *fs_first_seen.get_or_insert(t);
                            let cap = first + FS_MAX_WAIT;
                            fs_flush_at = Some((t + FS_DEBOUNCE).min(cap));
                            continue;
                        }
                        let can_coalesce = matches!(
                            (&coalesced, &next),
                            (WorkerCmd::SelectDay { .. }, WorkerCmd::SelectDay { .. })
                                | (WorkerCmd::RefreshDetails(_), WorkerCmd::RefreshDetails(_))
                                | (WorkerCmd::SearchCatalog(_), WorkerCmd::SearchCatalog(_))
                                | (
                                    WorkerCmd::RefreshFilter { .. },
                                    WorkerCmd::RefreshFilter { .. }
                                )
                        );
                        if can_coalesce {
                            coalesced = match (coalesced, next) {
                                (
                                    WorkerCmd::RefreshFilter {
                                        refresh_heatmap: hm1,
                                        include_details: d1,
                                        ..
                                    },
                                    WorkerCmd::RefreshFilter {
                                        qp,
                                        refresh_heatmap: hm2,
                                        include_details: d2,
                                    },
                                ) => WorkerCmd::RefreshFilter {
                                    qp,
                                    refresh_heatmap: hm1 || hm2,
                                    include_details: d1 || d2,
                                },
                                (_, next) => next,
                            };
                        } else {
                            next_pending = Some(next);
                            break;
                        }
                    }

                    // If shutdown arrived right behind a read-only query, exit immediately;
                    // if a mutating user command (save settings/override/reprice) was already
                    // popped ahead of Shutdown, finish committing it first so edits are never lost.
                    if shutdown_requested && !is_mutating_cmd(&coalesced) {
                        break 'worker;
                    }

                    handle_cmd(
                        &mut storage,
                        &handle,
                        tray.as_deref(),
                        coalesced,
                        &default_qp,
                        &mut last_query,
                        &mut last_log_tick,
                        &mut last_pricing_tick,
                        &mut pricing_fetch_in_flight,
                        &mut watcher,
                        &watch_tx,
                        &mut highlight_clear_at,
                        &mut banner_clear_at,
                    );
                    if shutdown_requested {
                        break 'worker;
                    }
                    if watcher.is_none() {
                        pending_fs_paths.clear();
                        pending_codex_meta = false;
                        pending_full_scan = false;
                        fs_first_seen = None;
                        fs_flush_at = None;
                    }
                    current = next_pending;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break 'worker,
        }

        // 1. Flush debounced filesystem watcher changes (targeted incremental sync, <10 ms typical).
        let now = Instant::now();
        if let Some(deadline) = fs_flush_at
            && now >= deadline
        {
            fs_flush_at = None;
            fs_first_seen = None;
            let paths: Vec<PathBuf> = pending_fs_paths.drain().collect();
            let codex_meta = std::mem::take(&mut pending_codex_meta);
            let full_scan = std::mem::take(&mut pending_full_scan);

            if watcher.is_some() && (!paths.is_empty() || codex_meta || full_scan) {
                let prev_max_id = storage.query_latest_request_id().unwrap_or(0);
                let sync_res = if full_scan {
                    sync_all_default_logs(&mut storage)
                } else {
                    sync_changed_paths(&mut storage, &paths, codex_meta)
                };
                match sync_res {
                    Ok(rep) => {
                        let new_ids = storage
                            .query_request_ids_after(prev_max_id, 50)
                            .unwrap_or_default();
                        let added_count = storage
                            .query_request_count_after(prev_max_id)
                            .unwrap_or(new_ids.len());
                        if added_count > 0 || rep.total_events_upserted() > 0 || codex_meta {
                            refresh_tray_tooltip(tray.as_deref(), &storage);
                            let qp = last_query.clone().unwrap_or_else(|| default_qp.clone());
                            if let Ok(snap) = build_snapshot(&storage, &qp) {
                                let now_ms = chrono::Utc::now().timestamp_millis();
                                let banner = if added_count > 0 {
                                    Some(format!("实时同步：新增 {added_count} 条请求"))
                                } else if rep.total_events_upserted() > 0 {
                                    Some(format!(
                                        "实时同步：更新 {} 条记录",
                                        rep.total_events_upserted()
                                    ))
                                } else {
                                    None
                                };
                                if !new_ids.is_empty() {
                                    highlight_clear_at = Some(Instant::now() + HIGHLIGHT_DURATION);
                                }
                                if banner.is_some() {
                                    banner_clear_at = Some(Instant::now() + BANNER_DURATION);
                                }
                                handle.update(move |s, tx| {
                                    if should_animate_request_push(s, &new_ids, &snap.requests) {
                                        tx.animated();
                                    }
                                    s.last_log_sync_ms = Some(now_ms);
                                    if let Some(m) = banner {
                                        s.status_banner = Some(m);
                                    }
                                    if !new_ids.is_empty() {
                                        s.highlighted_request_ids.extend(new_ids);
                                    }
                                    s.detail_page = snap.detail_page;
                                    s.snapshot = snap;
                                });
                            }
                        }
                    }
                    Err(err) => {
                        logging::warn(format!("Live log sync error: {err}"));
                    }
                }
            }
        }

        // 2. Clear temporary highlight & transient toast banner once their windows expire.
        if let Some(deadline) = highlight_clear_at
            && Instant::now() >= deadline
        {
            highlight_clear_at = None;
            handle.update(|s, tx| {
                if !s.highlighted_request_ids.is_empty() {
                    s.highlighted_request_ids.clear();
                    if s.nav == NavTab::Details && s.detail_mode == DetailMode::Requests {
                        tx.animated();
                    }
                }
            });
        }
        if let Some(deadline) = banner_clear_at
            && Instant::now() >= deadline
        {
            banner_clear_at = None;
            handle.update(|s, _| {
                if !s.syncing_logs && !s.syncing_pricing {
                    s.status_banner = None;
                }
            });
        }

        // 3. Midnight date rollover + periodic fallback sync & pricing schedule (plus watcher self-heal).
        let settings = storage.load_settings().unwrap_or_default();
        if settings.live_watch_enabled && watcher.is_none() {
            sync_watcher_state(true, &mut watcher, &watch_tx, &handle);
        }
        let mut refreshed = false;

        let cur_local_date = Local::now().format("%Y-%m-%d").to_string();
        if cur_local_date != last_local_date {
            last_local_date = cur_local_date;
            refreshed = true;
        }

        if settings.pricing_sync_interval_hours > 0
            && last_pricing_tick.elapsed()
                >= Duration::from_secs(settings.pricing_sync_interval_hours as u64 * 3600)
        {
            last_pricing_tick = Instant::now();
            if spawn_pricing_fetch(
                &storage,
                false,
                PricingFetchTrigger::Periodic,
                None,
                &watch_tx,
                &mut pricing_fetch_in_flight,
            ) {
                handle.update(|s, _| s.syncing_pricing = true);
            }
        }

        if settings.log_refresh_interval_mins > 0
            && last_log_tick.elapsed()
                >= Duration::from_secs(settings.log_refresh_interval_mins as u64 * 60)
        {
            last_log_tick = Instant::now();
            let prev_max_id = storage.query_latest_request_id().unwrap_or(0);
            match sync_all_default_logs(&mut storage) {
                Ok(rep) => {
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    let new_ids = storage
                        .query_request_ids_after(prev_max_id, 50)
                        .unwrap_or_default();
                    let added_count = storage
                        .query_request_count_after(prev_max_id)
                        .unwrap_or(new_ids.len());
                    let should_refresh = rep.total_events_upserted() > 0 || added_count > 0;
                    let msg = if added_count > 0 {
                        if !new_ids.is_empty() {
                            highlight_clear_at = Some(Instant::now() + HIGHLIGHT_DURATION);
                        }
                        Some(format!("后台自动刷新：新增 {added_count} 条请求"))
                    } else if rep.total_events_upserted() > 0 {
                        Some(format!(
                            "后台自动刷新：更新 {} 条记录",
                            rep.total_events_upserted()
                        ))
                    } else {
                        None
                    };
                    if msg.is_some() {
                        banner_clear_at = Some(Instant::now() + BANNER_DURATION);
                    }
                    let snap = if should_refresh {
                        refresh_tray_tooltip(tray.as_deref(), &storage);
                        let qp = last_query.clone().unwrap_or_else(|| default_qp.clone());
                        refreshed = false;
                        build_snapshot(&storage, &qp).ok()
                    } else {
                        None
                    };
                    handle.update(move |s, tx| {
                        if let Some(ref sn) = snap
                            && should_animate_request_push(s, &new_ids, &sn.requests)
                        {
                            tx.animated();
                        }
                        s.last_log_sync_ms = Some(now_ms);
                        if let Some(m) = msg {
                            s.status_banner = Some(m);
                        }
                        if !new_ids.is_empty() {
                            s.highlighted_request_ids.extend(new_ids);
                        }
                        if let Some(sn) = snap {
                            s.detail_page = sn.detail_page;
                            s.snapshot = sn;
                        }
                    });
                }
                Err(err) => {
                    logging::warn(format!("Periodic log scan error: {err}"));
                }
            }
        }

        if refreshed {
            refresh_tray_tooltip(tray.as_deref(), &storage);
            let qp = last_query.clone().unwrap_or_else(|| default_qp.clone());
            if let Ok(snap) = build_snapshot(&storage, &qp) {
                handle.update(move |s, _| s.snapshot = snap);
            }
        }
    }

    // Graceful shutdown: stop filesystem watcher, flush SQLite WAL cleanly, and acknowledge exit.
    drop(watcher);
    storage.checkpoint_wal();
    logging::info("TokTally background worker stopped cleanly");
    if let Some(ack) = shutdown_ack {
        let _ = ack.try_send(());
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_cmd(
    storage: &mut Storage,
    handle: &AppHandle<AppState>,
    tray: Option<&Tray>,
    cmd: WorkerCmd,
    default_qp: &QueryParams,
    last_query: &mut Option<QueryParams>,
    last_log_tick: &mut Instant,
    last_pricing_tick: &mut Instant,
    pricing_fetch_in_flight: &mut bool,
    watcher: &mut Option<LogWatcher>,
    watch_tx: &Sender<WorkerCmd>,
    highlight_clear_at: &mut Option<Instant>,
    banner_clear_at: &mut Option<Instant>,
) {
    match cmd {
        WorkerCmd::SelectDay { selection, qp } => {
            *last_query = Some(qp.clone());
            let (_, _, heatmap_filter) = qp.resolve_filters();
            let target_date = match &selection {
                DaySelection::Pinned(d) => Some(d.clone()),
                DaySelection::Dismissed | DaySelection::Auto => None,
            };
            let (day_kpi, hourly) = if let Some(ref day) = target_date {
                let mut day_f = heatmap_filter.clone();
                day_f.start_date = Some(day.clone());
                day_f.end_date = Some(day.clone());
                let kpi = storage.query_kpi(&day_f).ok();
                let hrs = storage
                    .query_hourly_usage(day, &heatmap_filter)
                    .unwrap_or_default();
                (kpi, hrs)
            } else {
                (None, Vec::new())
            };
            handle.update(move |s, _| {
                if s.day_selection == selection {
                    s.snapshot.selected_day = target_date;
                    s.snapshot.selected_day_kpi = day_kpi;
                    s.snapshot.selected_day_hourly = hourly;
                }
            });
        }
        WorkerCmd::RefreshDetails(mut qp) => {
            let (detail_filter, _, _) = qp.resolve_filters();
            if let Ok((
                clamped_page,
                sessions,
                sessions_total,
                projects,
                projects_total,
                requests,
                requests_total,
            )) = query_detail_page_clamped(storage, &detail_filter, &qp)
            {
                qp.detail_page = clamped_page;
                let mode = qp.detail_mode;
                *last_query = Some(qp);
                handle.update(move |s, _| {
                    if s.detail_mode == mode {
                        s.detail_page = clamped_page;
                    }
                    match mode {
                        DetailMode::Sessions => {
                            s.snapshot.sessions = sessions;
                            s.snapshot.sessions_total = sessions_total;
                        }
                        DetailMode::Projects => {
                            s.snapshot.projects = projects;
                            s.snapshot.projects_total = projects_total;
                        }
                        DetailMode::Requests => {
                            s.snapshot.requests = requests;
                            s.snapshot.requests_total = requests_total;
                        }
                    }
                });
            } else {
                *last_query = Some(qp);
            }
        }
        WorkerCmd::SearchCatalog(search) => {
            if let Some(ref mut lq) = *last_query {
                lq.pricing_catalog_search = search.clone();
            } else {
                let mut q = default_qp.clone();
                q.pricing_catalog_search = search.clone();
                *last_query = Some(q);
            }
            let limit = if search.is_empty() { 25 } else { 40 };
            if let Ok(matches) = storage.search_pricing_catalog(&search, limit) {
                handle.update(move |s, _| {
                    s.snapshot.catalog_matches = matches;
                });
            }
        }
        WorkerCmd::RefreshFilter {
            qp,
            refresh_heatmap,
            include_details,
        } => {
            *last_query = Some(qp.clone());
            let (detail_filter, dashboard_filter, heatmap_filter) = qp.resolve_filters();
            let kpi = storage.query_kpi(&dashboard_filter).ok();
            let daily_trend = storage.query_daily_usage(&dashboard_filter).ok();
            let agents = storage.query_agent_breakdown(&dashboard_filter).ok();
            let models = storage.query_model_breakdown(&dashboard_filter).ok();

            let heatmap_update = if refresh_heatmap {
                let hm_days = storage.query_daily_usage(&heatmap_filter).ok();
                let resolved_day = match &qp.day_selection {
                    DaySelection::Pinned(d) => Some(d.clone()),
                    DaySelection::Dismissed => None,
                    DaySelection::Auto => hm_days
                        .as_ref()
                        .and_then(|days| days.last().map(|d| d.local_date.clone())),
                };
                let day_update = if let Some(ref day) = resolved_day {
                    let mut day_f = heatmap_filter.clone();
                    day_f.start_date = Some(day.clone());
                    day_f.end_date = Some(day.clone());
                    (
                        resolved_day.clone(),
                        storage.query_kpi(&day_f).ok(),
                        storage
                            .query_hourly_usage(day, &heatmap_filter)
                            .unwrap_or_default(),
                    )
                } else {
                    (None, None, Vec::new())
                };
                Some((hm_days, day_update))
            } else {
                None
            };

            let details_update = if include_details {
                query_detail_page_clamped(storage, &detail_filter, &qp)
                    .ok()
                    .map(|res| (qp.detail_mode, res))
            } else {
                None
            };
            if let Some((_, (clamped_page, ..))) = details_update
                && let Some(ref mut lq) = *last_query
            {
                lq.detail_page = clamped_page;
            }

            handle.update(move |s, _| {
                if let Some(v) = kpi {
                    s.snapshot.kpi = v;
                }
                if let Some(v) = daily_trend {
                    s.snapshot.daily_trend = v;
                }
                if let Some(v) = agents {
                    s.snapshot.agents = v;
                }
                if let Some(v) = models {
                    s.snapshot.models = v;
                }
                if let Some((hm_days, (sel_day, dkpi, hourly))) = heatmap_update {
                    if let Some(days) = hm_days {
                        s.snapshot.heatmap_days = days;
                    }
                    s.snapshot.selected_day = sel_day;
                    s.snapshot.selected_day_kpi = dkpi;
                    s.snapshot.selected_day_hourly = hourly;
                }
                if let Some((
                    mode,
                    (
                        clamped_page,
                        sessions,
                        sessions_total,
                        projects,
                        projects_total,
                        requests,
                        requests_total,
                    ),
                )) = details_update
                {
                    if s.detail_mode == mode {
                        s.detail_page = clamped_page;
                    }
                    match mode {
                        DetailMode::Sessions => {
                            s.snapshot.sessions = sessions;
                            s.snapshot.sessions_total = sessions_total;
                        }
                        DetailMode::Projects => {
                            s.snapshot.projects = projects;
                            s.snapshot.projects_total = projects_total;
                        }
                        DetailMode::Requests => {
                            s.snapshot.requests = requests;
                            s.snapshot.requests_total = requests_total;
                        }
                    }
                }
            });
        }
        WorkerCmd::SyncLogsNow(qp) => {
            *last_query = Some(qp.clone());
            *last_log_tick = Instant::now();
            let prev_max_id = storage.query_latest_request_id().unwrap_or(0);
            let res = sync_all_default_logs_with_progress(storage, |p: SyncProgress| {
                let msg = format!(
                    "正在导入 {} 日志 ({}/{})，已入库 {} 条...",
                    p.agent.short_name(),
                    p.files_done,
                    p.files_total,
                    p.events_upserted
                );
                handle.update(move |s, _| {
                    s.status_banner = Some(msg);
                });
            });
            let new_ids = storage
                .query_request_ids_after(prev_max_id, 50)
                .unwrap_or_default();
            let added_count = storage
                .query_request_count_after(prev_max_id)
                .unwrap_or(new_ids.len());
            if !new_ids.is_empty() {
                *highlight_clear_at = Some(Instant::now() + HIGHLIGHT_DURATION);
            }
            refresh_tray_tooltip(tray, storage);
            let snap = build_snapshot(storage, &qp).ok();
            let now_ms = chrono::Utc::now().timestamp_millis();
            let banner = match res {
                Ok(rep) => Some(if added_count > 0 {
                    format!("同步完成：新增 {added_count} 条请求")
                } else if rep.total_events_upserted() > 0 {
                    format!("同步完成：更新 {} 条记录", rep.total_events_upserted())
                } else {
                    "日志已是最新".to_owned()
                }),
                Err(e) => Some(format!("日志同步失败: {e}")),
            };
            *banner_clear_at = Some(Instant::now() + BANNER_DURATION);
            handle.update(move |s, tx| {
                if let Some(ref sn) = snap
                    && should_animate_request_push(s, &new_ids, &sn.requests)
                {
                    tx.animated();
                }
                s.syncing_logs = false;
                s.last_log_sync_ms = Some(now_ms);
                s.status_banner = banner;
                if !new_ids.is_empty() {
                    s.highlighted_request_ids.extend(new_ids);
                }
                if let Some(sn) = snap {
                    s.snapshot = sn;
                }
            });
        }
        WorkerCmd::ResetAndRescan(qp) => {
            *last_query = Some(qp.clone());
            *last_log_tick = Instant::now();
            let res = storage.reset_all_cursors().and_then(|_| {
                let rep = sync_all_default_logs_with_progress(storage, |p: SyncProgress| {
                    let msg = format!(
                        "正在重建 {} 索引 ({}/{})，已处理 {} 条...",
                        p.agent.short_name(),
                        p.files_done,
                        p.files_total,
                        p.events_upserted
                    );
                    handle.update(move |s, _| {
                        s.status_banner = Some(msg);
                    });
                })?;
                let _ = reprice_events_indexed(storage, RepriceScope::UnpricedAll);
                Ok(rep)
            });
            refresh_tray_tooltip(tray, storage);
            let snap = build_snapshot(storage, &qp).ok();
            let now_ms = chrono::Utc::now().timestamp_millis();
            let banner = match res {
                Ok(rep) => Some(format!(
                    "索引重建完成：解析 {} 个文件，同步 {} 条记录",
                    rep.total_files_parsed(),
                    rep.total_events_upserted()
                )),
                Err(e) => Some(format!("重建索引失败: {e}")),
            };
            *banner_clear_at = Some(Instant::now() + BANNER_DURATION);
            handle.update(move |s, _| {
                s.syncing_logs = false;
                s.last_log_sync_ms = Some(now_ms);
                s.status_banner = banner;
                if let Some(sn) = snap {
                    s.snapshot = sn;
                }
            });
        }
        WorkerCmd::SyncPricingNow { force, query } => {
            *last_query = Some(query.clone());
            *last_pricing_tick = Instant::now();
            if !spawn_pricing_fetch(
                storage,
                force,
                PricingFetchTrigger::Manual,
                Some(query),
                watch_tx,
                pricing_fetch_in_flight,
            ) {
                handle.update(|s, _| {
                    s.syncing_pricing = false;
                });
            }
        }
        WorkerCmd::PricingFetched {
            trigger,
            result,
            query,
        } => {
            *pricing_fetch_in_flight = false;
            *last_pricing_tick = Instant::now();
            let core_res = result.map_err(TokTallyError::Http);
            let res = apply_models_dev_fetch(storage, core_res);
            if let Err(ref e) = res {
                logging::warn(format!("{trigger:?} pricing sync failed: {e}"));
            }
            refresh_tray_tooltip(tray, storage);
            let qp = select_pricing_fetched_query(last_query.as_ref(), query.as_ref(), default_qp);
            let snap = build_snapshot(storage, &qp).ok();
            let banner = match (trigger, res) {
                (PricingFetchTrigger::Manual, Ok(rep)) => {
                    Some(if rep.not_modified && rep.unpriced_backfilled == 0 {
                        format!("模型价格已是最新（{} 模型）", rep.models_cached)
                    } else if rep.unpriced_backfilled > 0 {
                        format!(
                            "价格同步完成（{} 模型），自动回填 {} 条未定价历史",
                            rep.models_cached, rep.unpriced_backfilled
                        )
                    } else {
                        format!(
                            "价格同步完成（{} 模型，已有历史保持稳定）",
                            rep.models_cached
                        )
                    })
                }
                (PricingFetchTrigger::Manual, Err(e)) => Some(format!("价格同步失败: {e}")),
                (PricingFetchTrigger::Startup, Ok(rep)) => Some(if rep.unpriced_backfilled > 0 {
                    format!(
                        "模型价格已同步（{} 模型，自动回填 {} 条未定价历史）",
                        rep.models_cached, rep.unpriced_backfilled
                    )
                } else {
                    format!("模型价格已同步（{} 模型）", rep.models_cached)
                }),
                (PricingFetchTrigger::Startup, Err(e)) => {
                    Some(format!("价格同步失败（使用本地缓存）: {e}"))
                }
                (PricingFetchTrigger::Periodic, Ok(rep)) => Some(if rep.unpriced_backfilled > 0 {
                    format!(
                        "定时价格同步完成，回填 {} 条未定价历史",
                        rep.unpriced_backfilled
                    )
                } else {
                    format!("定时价格同步完成（{} 模型）", rep.models_cached)
                }),
                (PricingFetchTrigger::Periodic, Err(_)) => None,
            };
            if banner.is_some() {
                *banner_clear_at = Some(Instant::now() + BANNER_DURATION);
            }
            handle.update(move |s, _| {
                s.syncing_pricing = false;
                if let Some(m) = banner {
                    s.status_banner = Some(m);
                }
                if let Some(sn) = snap {
                    s.snapshot = sn;
                }
            });
        }
        WorkerCmd::SaveOverride { ov, query } => {
            *last_query = Some(query.clone());
            let model = ov.model_pattern.clone();
            let res = save_override_and_backfill(storage, &ov);
            refresh_tray_tooltip(tray, storage);
            let snap = build_snapshot(storage, &query).ok();
            let (banner, validation_err) = match res {
                Ok(rep) => (
                    Some(if rep.events_updated > 0 {
                        format!(
                            "已保存 {model} 定价，自动回填 {} 条未定价历史",
                            rep.events_updated
                        )
                    } else {
                        format!("已保存 {model} 定价（已有历史未改写，如需覆盖请点「重算历史」）")
                    }),
                    None,
                ),
                Err(e) => {
                    let msg = e.to_string();
                    (Some(format!("保存定价失败: {msg}")), Some(msg))
                }
            };
            *banner_clear_at = Some(Instant::now() + BANNER_DURATION);
            handle.update(move |s, _| {
                s.status_banner = banner;
                if let Some(err) = validation_err {
                    s.pricing_editor.open = true;
                    s.pricing_editor.error_msg = Some(err);
                }
                if let Some(sn) = snap {
                    s.detail_page = sn.detail_page;
                    s.snapshot = sn;
                }
            });
        }
        WorkerCmd::DeleteOverride {
            model_pattern,
            query,
        } => {
            *last_query = Some(query.clone());
            let _ = storage.delete_pricing_override(&model_pattern);
            refresh_tray_tooltip(tray, storage);
            let snap = build_snapshot(storage, &query).ok();
            let banner = Some(format!(
                "已移除 {model_pattern} 的自定义覆盖（如需还原历史请点「重算历史」）"
            ));
            *banner_clear_at = Some(Instant::now() + BANNER_DURATION);
            handle.update(move |s, _| {
                s.status_banner = banner;
                if let Some(sn) = snap {
                    s.snapshot = sn;
                }
            });
        }
        WorkerCmd::RepriceModel {
            model_normalized,
            query,
        } => {
            *last_query = Some(query.clone());
            let res = reprice_events_indexed(storage, RepriceScope::AllForModel(&model_normalized));
            refresh_tray_tooltip(tray, storage);
            let snap = build_snapshot(storage, &query).ok();
            let banner = match res {
                Ok(rep) => Some(format!(
                    "已重算 {model_normalized} 全部历史：更新 {} 条（已计价 {} / 未定价 {}）",
                    rep.events_updated, rep.events_now_priced, rep.events_still_unpriced
                )),
                Err(e) => Some(format!("重算失败: {e}")),
            };
            *banner_clear_at = Some(Instant::now() + BANNER_DURATION);
            handle.update(move |s, _| {
                s.status_banner = banner;
                if let Some(sn) = snap {
                    s.snapshot = sn;
                }
            });
        }
        WorkerCmd::RepriceAll { query } => {
            *last_query = Some(query.clone());
            let res = reprice_events_indexed(storage, RepriceScope::AllEvents);
            refresh_tray_tooltip(tray, storage);
            let snap = build_snapshot(storage, &query).ok();
            let banner = match res {
                Ok(rep) => Some(format!(
                    "全量重算完成：共更新 {} 条历史记录（已计价 {} / 未定价 {}）",
                    rep.events_updated, rep.events_now_priced, rep.events_still_unpriced
                )),
                Err(e) => Some(format!("全量重算失败: {e}")),
            };
            *banner_clear_at = Some(Instant::now() + BANNER_DURATION);
            handle.update(move |s, _| {
                s.confirm_reprice_all = false;
                s.status_banner = banner;
                if let Some(sn) = snap {
                    s.snapshot = sn;
                }
            });
        }
        WorkerCmd::SaveSettings {
            mut settings,
            query,
        } => {
            *last_query = Some(query.clone());
            let mut banner: Option<String> = None;
            let actual_autostart = desktop::is_launch_at_login_enabled();
            if settings.launch_at_login != actual_autostart {
                match desktop::set_launch_at_login(settings.launch_at_login) {
                    Ok(()) => {
                        banner = Some(if settings.launch_at_login {
                            "已开启开机自动启动".to_owned()
                        } else {
                            "已关闭开机自动启动".to_owned()
                        });
                    }
                    Err(e) => {
                        logging::error(&e);
                        settings.launch_at_login = desktop::is_launch_at_login_enabled();
                        banner = Some(e);
                    }
                }
            }
            let _ = storage.save_settings(&settings);
            sync_watcher_state(settings.live_watch_enabled, watcher, watch_tx, handle);
            let snap = build_snapshot(storage, &query).ok();
            if banner.is_some() {
                *banner_clear_at = Some(Instant::now() + BANNER_DURATION);
            }
            handle.update(move |s, _| {
                if let Some(m) = banner {
                    s.status_banner = Some(m);
                }
                if let Some(sn) = snap {
                    s.snapshot = sn;
                }
            });
        }
        WorkerCmd::CheckForUpdates => {
            let h = handle.clone();
            let _ = thread::Builder::new()
                .name("toktally-update-check".into())
                .spawn(move || {
                    let next_state = match check_for_updates() {
                        Ok(UpdateCheckResult::UpToDate { latest, .. }) => {
                            UpdateUiState::UpToDate { latest }
                        }
                        Ok(UpdateCheckResult::UpdateAvailable {
                            latest,
                            release_url,
                            published_at,
                            ..
                        }) => UpdateUiState::Available {
                            latest,
                            release_url,
                            published_at,
                        },
                        Ok(UpdateCheckResult::NoReleaseYet { .. }) => UpdateUiState::NoReleaseYet,
                        Err(e) => {
                            logging::warn(format!("Update check failed: {e}"));
                            UpdateUiState::Error(e.to_string())
                        }
                    };
                    h.update(move |s, _| {
                        s.update_state = next_state;
                    });
                });
        }
        WorkerCmd::FsChanged(_) | WorkerCmd::Shutdown(_) => {}
    }
}
