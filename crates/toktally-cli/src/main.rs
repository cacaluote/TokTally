use std::env;
use std::process::ExitCode;

use toktally_core::model::{SessionSort, SessionSortCol, SortDir, UsageFilter};
use toktally_core::pricing::{
    RepriceScope, query_observed_models_pricing_view_indexed, reprice_events_indexed,
};
use toktally_core::storage::{Storage, default_db_path};
use toktally_core::sync::{
    default_agent_diagnostics, sync_all_default_logs, sync_models_dev_pricing,
};
use toktally_core::{format_tokens, format_tokens_exact, format_tps, format_ttft_ms, format_usd};

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("summary");

    if !matches!(
        cmd,
        "sync" | "pricing-sync" | "reprice" | "summary" | "diagnostics"
    ) {
        eprintln!(
            "Unknown command `{cmd}`. Use: sync | pricing-sync | reprice [--all|<model>] | summary | diagnostics"
        );
        return ExitCode::from(2);
    }

    match run(cmd, &args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cmd: &str, args: &[String]) -> Result<(), String> {
    let mut storage = Storage::open_default()
        .map_err(|e| format!("Failed to open DB ({}): {e}", default_db_path().display()))?;

    match cmd {
        "sync" => {
            let rep =
                sync_all_default_logs(&mut storage).map_err(|e| format!("Sync failed: {e}"))?;
            println!("DB: {}", default_db_path().display());
            println!(
                "Sync completed in {} ms (upserted {} events across {} parsed files)",
                rep.elapsed_ms,
                rep.total_events_upserted(),
                rep.total_files_parsed()
            );
            println!(
                "  Claude: discovered={} parsed={} upserted={} malformed={}",
                rep.claude.files_discovered,
                rep.claude.files_parsed,
                rep.claude.events_upserted,
                rep.claude.malformed_lines
            );
            println!(
                "  Codex : discovered={} parsed={} upserted={} malformed={}",
                rep.codex.files_discovered,
                rep.codex.files_parsed,
                rep.codex.events_upserted,
                rep.codex.malformed_lines
            );
            println!(
                "  AGY   : discovered={} parsed={} upserted={} malformed={}",
                rep.agy.files_discovered,
                rep.agy.files_parsed,
                rep.agy.events_upserted,
                rep.agy.malformed_lines
            );
        }
        "pricing-sync" => {
            let force = args.iter().any(|a| a == "--force");
            let rep = sync_models_dev_pricing(&mut storage, force)
                .map_err(|e| format!("Pricing sync failed: {e}"))?;
            println!(
                "models.dev sync ok: cached={} not_modified={} unpriced_backfilled={}",
                rep.models_cached, rep.not_modified, rep.unpriced_backfilled
            );
        }
        "reprice" => {
            let scope = match args.get(1).map(String::as_str) {
                Some("--all") => RepriceScope::AllEvents,
                Some(model) => RepriceScope::AllForModel(model),
                None => RepriceScope::UnpricedAll,
            };
            let rep = reprice_events_indexed(&mut storage, scope)
                .map_err(|e| format!("Reprice failed: {e}"))?;
            println!(
                "Reprice done: updated={} now_priced={} still_unpriced={}",
                rep.events_updated, rep.events_now_priced, rep.events_still_unpriced
            );
        }
        "summary" => {
            let filter = UsageFilter::default();
            let kpi = storage
                .query_kpi(&filter)
                .map_err(|e| format!("Failed to query KPI summary: {e}"))?;
            println!("=== TokTally Usage Summary ===");
            println!(
                "Requests: {} | Sessions: {} | Total Tokens: {} ({})",
                kpi.requests,
                kpi.sessions,
                format_tokens(kpi.total_tokens),
                format_tokens_exact(kpi.total_tokens)
            );
            println!(
                "  Uncached In: {} | Cache Read: {} | Cache Write 5m: {} | Cache Write 1h: {} | Output: {} | Reasoning: {}",
                format_tokens(kpi.uncached_input_tokens),
                format_tokens(kpi.cache_read_tokens),
                format_tokens(kpi.cache_write_5m_tokens),
                format_tokens(kpi.cache_write_1h_tokens),
                format_tokens(kpi.output_tokens),
                format_tokens(kpi.reasoning_tokens),
            );
            println!(
                "Cache Hit Rate: {:.1}% | Estimated Cost: {} (priced={}, unpriced={})",
                kpi.cache_hit_rate * 100.0,
                format_usd(kpi.total_cost_usd),
                kpi.priced_requests,
                kpi.unpriced_requests
            );

            println!("\n--- By Agent ---");
            for a in storage
                .query_agent_breakdown(&filter)
                .map_err(|e| format!("Failed to query agent breakdown: {e}"))?
            {
                println!(
                    "  {:12} req={:<5} sess={:<4} tokens={:<10} cache={:5.1}% cost={:<9} unpriced={}",
                    a.agent.display_name(),
                    a.requests,
                    a.sessions,
                    format_tokens(a.total_tokens),
                    a.cache_hit_rate * 100.0,
                    if a.unpriced_requests == a.requests {
                        "—".to_owned()
                    } else {
                        format_usd(a.total_cost_usd)
                    },
                    a.unpriced_requests
                );
            }

            println!("\n--- Observed Models & Pricing ---");
            for m in query_observed_models_pricing_view_indexed(&storage)
                .map_err(|e| format!("Failed to query model pricing: {e}"))?
            {
                let cost_str = if m.unpriced_requests == m.requests {
                    "—".to_owned()
                } else {
                    format_usd(m.total_cost_usd)
                };
                println!(
                    "  {:34} req={:<5} tok={:<10} cost={:<9} status={:?} matched={}",
                    m.model_normalized,
                    m.requests,
                    format_tokens(m.total_tokens),
                    cost_str,
                    m.pricing_status,
                    m.matched_pricing_key.as_deref().unwrap_or("-")
                );
            }

            println!("\n--- Model Performance (P50 Speed & TTFT) ---");
            for m in storage
                .query_model_breakdown(&filter)
                .map_err(|e| format!("Failed to query model breakdown: {e}"))?
            {
                let tps_str = m
                    .median_tps
                    .map(|v| format_tps(v, m.speed_estimated))
                    .unwrap_or_else(|| "—".to_owned());
                let ttft_str = m
                    .median_ttft_ms
                    .map(format_ttft_ms)
                    .unwrap_or_else(|| "—".to_owned());
                println!(
                    "  {:34} speed={:<13} ttft={:<8} samples={}",
                    m.model_normalized, tps_str, ttft_str, m.speed_samples
                );
            }

            println!("\n--- Recent 7 Active Days ---");
            let days = storage
                .query_daily_usage(&filter)
                .map_err(|e| format!("Failed to query daily usage: {e}"))?;
            for d in days.iter().rev().take(7).rev() {
                println!(
                    "  {}  req={:<4} tok={:<10} cost={:<9} (claude={} codex={} agy={})",
                    d.local_date,
                    d.requests,
                    format_tokens(d.total_tokens),
                    format_usd(d.total_cost_usd),
                    format_tokens(d.claude_tokens),
                    format_tokens(d.codex_tokens),
                    format_tokens(d.agy_tokens),
                );
            }

            println!("\n--- Top 5 Sessions by Tokens ---");
            let (sessions, total_sess) = storage
                .query_sessions(
                    &filter,
                    SessionSort::new(SessionSortCol::TotalTokens, SortDir::Desc),
                    5,
                    0,
                )
                .map_err(|e| format!("Failed to query sessions: {e}"))?;
            println!("  (total sessions: {total_sess})");
            for s in sessions {
                let label = match (s.project_name.as_deref(), s.session_title.as_deref()) {
                    (Some(p), Some(t)) if !t.eq_ignore_ascii_case(p) => format!("{p} · {t}"),
                    (Some(p), _) => p.to_owned(),
                    (None, Some(t)) => t.to_owned(),
                    (None, None) => "-".to_owned(),
                };
                println!(
                    "  [{:6}] {:24} {:34} req={:<4} tok={:<10} cost={}",
                    s.agent.short_name(),
                    truncate_chars(&s.session_id, 24),
                    label,
                    s.requests,
                    format_tokens(s.total_tokens),
                    if s.unpriced_requests == s.requests {
                        "—".to_owned()
                    } else {
                        format_usd(s.total_cost_usd)
                    }
                );
            }
        }
        "diagnostics" => {
            for d in default_agent_diagnostics(&storage)
                .map_err(|e| format!("Failed to query diagnostics: {e}"))?
            {
                println!(
                    "{}: files_indexed={} events={} roots={:?}",
                    d.agent.display_name(),
                    d.files_indexed,
                    d.total_events,
                    d.root_paths
                );
            }
        }
        _ => unreachable!(),
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::truncate_chars;

    #[test]
    fn truncate_chars_handles_multibyte_utf8_without_panic() {
        let non_ascii = "会话_中文测试编号_1234567890_非常长的后缀";
        let truncated = truncate_chars(non_ascii, 24);
        assert_eq!(truncated.chars().count(), 24);
        assert!(non_ascii.starts_with(&truncated));

        let mixed = "abcde_中文名称_defghijklmnopqrstuvwxyz";
        assert_eq!(truncate_chars(mixed, 24).chars().count(), 24);
        assert_eq!(truncate_chars("short", 24), "short");
    }
}
