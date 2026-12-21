use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};
use walkdir::WalkDir;

fn null_as_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

use crate::adapters::{
    AgentAdapter, IncrementalParseResult, home_dir, path_under_any_root, read_lines_incremental,
};
use crate::error::Result;
use crate::model::{AgentKind, ParsedEvent, SessionMetaUpsert, sanitize_ttft_ms};
use crate::normalize::{
    clean_session_title, extract_project_name, normalize_model_name, parse_rfc3339_to_local,
    path_stem,
};

pub struct ClaudeAdapter {
    roots: Vec<PathBuf>,
}

pub(crate) fn resolve_claude_roots(
    env_config_dir: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    if let Some(raw) = env_config_dir {
        let s = raw.to_string_lossy();
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return vec![PathBuf::from(trimmed).join("projects")];
        }
    }
    let mut roots = Vec::new();
    if let Some(home) = home {
        roots.push(home.join(".claude").join("projects"));
    }
    roots
}

impl Default for ClaudeAdapter {
    fn default() -> Self {
        let env_dir = std::env::var_os("CLAUDE_CONFIG_DIR");
        let home = home_dir();
        Self {
            roots: resolve_claude_roots(env_dir.as_deref(), home.as_deref()),
        }
    }
}

impl ClaudeAdapter {
    pub fn with_roots(roots: Vec<PathBuf>) -> Self {
        Self { roots }
    }
}

const MAX_PENDING_TIMINGS: usize = 16;

#[derive(Debug, Default, Serialize, Deserialize)]
struct ClaudeParserState {
    last_cwd: Option<String>,
    last_session_id: Option<String>,
    #[serde(default)]
    last_trigger_ts_ms: Option<i64>,
    #[serde(default)]
    session_title: Option<String>,
    #[serde(default)]
    pending_timings: HashMap<String, ClaudeTimingAcc>,
}

#[derive(Debug, Deserialize)]
struct ClaudeLine {
    #[serde(rename = "type")]
    line_type: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    uuid: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    cwd: Option<String>,
    #[serde(rename = "customTitle")]
    custom_title: Option<String>,
    summary: Option<String>,
    #[serde(rename = "isSidechain")]
    is_sidechain: Option<bool>,
    #[serde(rename = "thinkingDurationMs")]
    thinking_duration_ms: Option<i64>,
    #[serde(rename = "toolInputStreamMs")]
    tool_input_stream_ms: Option<i64>,
    message: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClaudeTimingAcc {
    trigger_ts_ms: Option<i64>,
    first_chunk_ts_ms: i64,
    first_chunk_block_dur_ms: i64,
    last_chunk_ts_ms: i64,
    any_block_dur_ms: i64,
}

#[derive(Debug, Deserialize)]
struct ClaudeMessage {
    id: Option<String>,
    model: Option<String>,
    usage: Option<ClaudeUsage>,
}

#[derive(Debug, Deserialize)]
struct ClaudeUsage {
    #[serde(default, deserialize_with = "null_as_default")]
    input_tokens: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    output_tokens: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    cache_read_input_tokens: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    cache_creation_input_tokens: u64,
    cache_creation: Option<ClaudeCacheCreation>,
    output_tokens_details: Option<ClaudeOutputDetails>,
    #[serde(default, deserialize_with = "null_as_default")]
    iterations: Vec<ClaudeIteration>,
}

#[derive(Debug, Deserialize)]
struct ClaudeCacheCreation {
    #[serde(default, deserialize_with = "null_as_default")]
    ephemeral_5m_input_tokens: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    ephemeral_1h_input_tokens: u64,
}

#[derive(Debug, Deserialize)]
struct ClaudeOutputDetails {
    #[serde(default, deserialize_with = "null_as_default")]
    thinking_tokens: u64,
}

#[derive(Debug, Deserialize)]
struct ClaudeIteration {
    #[serde(default, deserialize_with = "null_as_default")]
    input_tokens: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    output_tokens: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    cache_read_input_tokens: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    cache_creation_input_tokens: u64,
    cache_creation: Option<ClaudeCacheCreation>,
}

fn extract_claude_project_slug(path: &Path) -> Option<String> {
    // Expected path: .../.claude/projects/<project-slug>/<file>.jsonl
    // or .../.claude/projects/<project-slug>/<session>/subagents/<file>.jsonl
    let comps: Vec<_> = path.components().collect();
    for (i, c) in comps.iter().enumerate() {
        if c.as_os_str() == "projects"
            && let Some(next) = comps.get(i + 1)
        {
            return next.as_os_str().to_str().map(str::to_owned);
        }
    }
    None
}

fn is_subagent_path(path: &Path) -> bool {
    path.components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case("subagents"))
}

impl AgentAdapter for ClaudeAdapter {
    fn agent(&self) -> AgentKind {
        AgentKind::Claude
    }

    fn root_dirs(&self) -> Vec<PathBuf> {
        self.roots.clone()
    }

    fn matches_file(&self, path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("jsonl"))
            && path_under_any_root(path, &self.roots)
    }

    fn discover_files(&self) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for root in &self.roots {
            if !root.exists() {
                continue;
            }
            for entry in WalkDir::new(root).into_iter().filter_map(|e| e.ok()) {
                if !entry.file_type().is_file() {
                    continue;
                }
                let p = entry.path();
                if p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("jsonl"))
                    .unwrap_or(false)
                {
                    files.push(p.to_path_buf());
                }
            }
        }
        files.sort();
        files
    }

    fn parse_incremental(
        &self,
        path: &Path,
        byte_offset: u64,
        prev_state_json: Option<&str>,
    ) -> Result<IncrementalParseResult> {
        let mut state: ClaudeParserState = prev_state_json
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();

        let source_file = path.to_string_lossy().into_owned();
        let slug = extract_claude_project_slug(path);
        let fallback_session = path_stem(path).unwrap_or_else(|| "unknown".to_owned());
        let path_subagent = is_subagent_path(path);

        // Cross-batch dedup + timing map: streaming chunks emit multiple lines with identical
        // (requestId, message.id); persist timing accumulators in `parser_state_json` so live
        // watcher batches splitting a message produce the exact same TTFT & tok/s as a full scan.
        let mut dedup_map: HashMap<String, ParsedEvent> = HashMap::new();
        let mut timing_map: HashMap<String, ClaudeTimingAcc> =
            std::mem::take(&mut state.pending_timings);
        let mut dedup_order: Vec<String> = Vec::new();

        let (new_offset, malformed_lines) =
            read_lines_incremental(path, byte_offset, |line_off, line| {
                let parsed: ClaudeLine = match serde_json::from_str(line) {
                    Ok(v) => v,
                    Err(_) => return false,
                };

                if let Some(cwd) = parsed.cwd.as_deref().filter(|s| !s.is_empty()) {
                    // Keep the shortest workspace root cwd so `cd web` / `cd src` doesn't clobber it.
                    let should_update = match state.last_cwd.as_deref() {
                        None => true,
                        Some(prev) => cwd.len() < prev.len(),
                    };
                    if should_update {
                        state.last_cwd = Some(cwd.to_owned());
                    }
                }
                if let Some(sid) = parsed.session_id.as_deref().filter(|s| !s.is_empty()) {
                    state.last_session_id = Some(sid.to_owned());
                }

                // Capture explicit Claude session title / summary lines.
                match parsed.line_type.as_deref() {
                    Some("custom-title") => {
                        if let Some(t) =
                            parsed.custom_title.as_deref().and_then(clean_session_title)
                        {
                            state.session_title = Some(t);
                        }
                        return true;
                    }
                    Some("summary") => {
                        if state.session_title.is_none()
                            && let Some(t) = parsed.summary.as_deref().and_then(clean_session_title)
                        {
                            state.session_title = Some(t);
                        }
                        return true;
                    }
                    _ => {}
                }

                // Track user/tool_result turn boundary timestamp for TTFT estimation.
                if parsed.line_type.as_deref() == Some("user") {
                    if let Some(ts_str) = parsed.timestamp.as_deref()
                        && let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts_str)
                    {
                        state.last_trigger_ts_ms = Some(dt.timestamp_millis());
                    }
                    return true;
                }

                // Only assistant/message entries with usage produce usage events.
                if let Some(ref lt) = parsed.line_type
                    && lt != "assistant"
                    && lt != "message"
                    && lt != "progress"
                {
                    return true;
                }

                let Some(msg_val) = parsed.message.filter(|v| v.is_object()) else {
                    return true;
                };
                let msg: ClaudeMessage = match serde_json::from_value(msg_val) {
                    Ok(m) => m,
                    Err(_) => return true,
                };
                let Some(usage) = msg.usage else {
                    return true;
                };
                let Some(model_raw) = msg
                    .model
                    .filter(|m| !m.trim().is_empty() && m != "<synthetic>")
                else {
                    return true;
                };
                let Some(ts_str) = parsed.timestamp.as_deref() else {
                    return true;
                };
                let Some((timestamp_ms, local_date, local_hour)) = parse_rfc3339_to_local(ts_str)
                else {
                    return true;
                };

                // Resolve top-level vs iterations[] fallback.
                let top_sum = usage.input_tokens
                    + usage.output_tokens
                    + usage.cache_read_input_tokens
                    + usage.cache_creation_input_tokens;

                let (uncached_in, out_tok, cache_read, cache_w5m, cache_w1h) =
                    if top_sum == 0 && !usage.iterations.is_empty() {
                        let mut u_in = 0u64;
                        let mut o = 0u64;
                        let mut cr = 0u64;
                        let mut w5 = 0u64;
                        let mut w1 = 0u64;
                        for it in &usage.iterations {
                            u_in += it.input_tokens;
                            o += it.output_tokens;
                            cr += it.cache_read_input_tokens;
                            let (i5, i1) = split_cache_creation(
                                it.cache_creation_input_tokens,
                                it.cache_creation.as_ref(),
                            );
                            w5 += i5;
                            w1 += i1;
                        }
                        (u_in, o, cr, w5, w1)
                    } else {
                        let (w5, w1) = split_cache_creation(
                            usage.cache_creation_input_tokens,
                            usage.cache_creation.as_ref(),
                        );
                        (
                            usage.input_tokens,
                            usage.output_tokens,
                            usage.cache_read_input_tokens,
                            w5,
                            w1,
                        )
                    };

                let reasoning_tokens = usage
                    .output_tokens_details
                    .as_ref()
                    .map(|d| d.thinking_tokens)
                    .unwrap_or(0);

                if uncached_in + out_tok + cache_read + cache_w5m + cache_w1h == 0 {
                    return true;
                }

                let dedup_key = match (parsed.request_id.as_deref(), msg.id.as_deref()) {
                    (Some(req), Some(mid)) if !req.is_empty() && !mid.is_empty() => {
                        format!("{req}:{mid}")
                    }
                    (_, Some(mid)) if !mid.is_empty() => format!("msg:{mid}"),
                    _ => match parsed.uuid.as_deref() {
                        Some(u) if !u.is_empty() => format!("uuid:{u}"),
                        _ => format!("off:{fallback_session}:{line_off}"),
                    },
                };

                let session_id = parsed
                    .session_id
                    .or_else(|| state.last_session_id.clone())
                    .unwrap_or_else(|| fallback_session.clone());
                let project_name = extract_project_name(
                    state.last_cwd.as_deref().or(parsed.cwd.as_deref()),
                    slug.as_deref(),
                );
                let model_normalized = normalize_model_name(&model_raw);

                let block_dur_ms = parsed.thinking_duration_ms.unwrap_or(0).max(0)
                    + parsed.tool_input_stream_ms.unwrap_or(0).max(0);

                timing_map
                    .entry(dedup_key.clone())
                    .and_modify(|acc| {
                        if timestamp_ms < acc.first_chunk_ts_ms {
                            acc.first_chunk_ts_ms = timestamp_ms;
                            acc.first_chunk_block_dur_ms = block_dur_ms;
                        } else if timestamp_ms == acc.first_chunk_ts_ms
                            && acc.first_chunk_block_dur_ms == 0
                        {
                            acc.first_chunk_block_dur_ms = block_dur_ms;
                        }
                        if timestamp_ms > acc.last_chunk_ts_ms {
                            acc.last_chunk_ts_ms = timestamp_ms;
                        }
                        acc.any_block_dur_ms = acc.any_block_dur_ms.saturating_add(block_dur_ms);
                    })
                    .or_insert(ClaudeTimingAcc {
                        trigger_ts_ms: state.last_trigger_ts_ms,
                        first_chunk_ts_ms: timestamp_ms,
                        first_chunk_block_dur_ms: block_dur_ms,
                        last_chunk_ts_ms: timestamp_ms,
                        any_block_dur_ms: block_dur_ms,
                    });

                let event = ParsedEvent {
                    agent: AgentKind::Claude,
                    dedup_key: dedup_key.clone(),
                    session_id,
                    project_name,
                    timestamp_ms,
                    local_date,
                    local_hour,
                    model_raw,
                    model_normalized,
                    uncached_input_tokens: uncached_in,
                    cache_read_tokens: cache_read,
                    cache_write_5m_tokens: cache_w5m,
                    cache_write_1h_tokens: cache_w1h,
                    output_tokens: out_tok,
                    reasoning_tokens,
                    is_subagent: path_subagent || parsed.is_sidechain.unwrap_or(false),
                    source_file: source_file.clone(),
                    ttft_ms: None,
                    duration_ms: None,
                    speed_estimated: false,
                };

                match dedup_map.get(&dedup_key) {
                    Some(existing) if existing.total_tokens() > event.total_tokens() => {}
                    Some(_) => {
                        dedup_map.insert(dedup_key, event);
                    }
                    None => {
                        dedup_order.push(dedup_key.clone());
                        dedup_map.insert(dedup_key, event);
                    }
                }

                true
            })?;

        let events = dedup_order
            .into_iter()
            .filter_map(|k| {
                let mut ev = dedup_map.remove(&k)?;
                if let Some(acc) = timing_map.get(&k) {
                    if acc.first_chunk_block_dur_ms > 0 {
                        // First content block reports its streaming duration (`thinkingDurationMs`
                        // or `toolInputStreamMs`): recover first-token moment & pure stream time.
                        let first_token_ts = acc
                            .first_chunk_ts_ms
                            .saturating_sub(acc.first_chunk_block_dur_ms);
                        let stream_ms = acc.last_chunk_ts_ms.saturating_sub(first_token_ts);
                        ev.ttft_ms = acc
                            .trigger_ts_ms
                            .and_then(|t0| sanitize_ttft_ms(Some(first_token_ts - t0)));
                        ev.duration_ms = (stream_ms >= 100).then_some(stream_ms);
                        ev.speed_estimated = false;
                    } else if acc.last_chunk_ts_ms > acc.first_chunk_ts_ms
                        || acc.any_block_dur_ms > 0
                    {
                        let stream_ms = (acc.last_chunk_ts_ms - acc.first_chunk_ts_ms)
                            .max(acc.any_block_dur_ms);
                        ev.duration_ms = (stream_ms >= 100).then_some(stream_ms);
                        ev.speed_estimated = false;
                    } else if let Some(t0) = acc.trigger_ts_ms {
                        // Single pure-text chunk: fall back to end-to-end estimate (includes TTFT).
                        let e2e = acc.last_chunk_ts_ms - t0;
                        if (200..=600_000).contains(&e2e) {
                            ev.duration_ms = Some(e2e);
                            ev.speed_estimated = true;
                        }
                    }
                }
                Some(ev)
            })
            .collect();

        // Bound persisted timing accumulators to the most recent messages in this session file.
        if timing_map.len() > MAX_PENDING_TIMINGS {
            let mut entries: Vec<(String, ClaudeTimingAcc)> = timing_map.into_iter().collect();
            entries.sort_by_key(|a| std::cmp::Reverse(a.1.last_chunk_ts_ms));
            entries.truncate(MAX_PENDING_TIMINGS);
            timing_map = entries.into_iter().collect();
        }
        state.pending_timings = timing_map;

        let mut session_metas = Vec::new();
        let meta_sid = state
            .last_session_id
            .clone()
            .or_else(|| (!path_subagent).then(|| fallback_session.clone()));
        let meta_proj = extract_project_name(state.last_cwd.as_deref(), slug.as_deref());
        if let Some(sid) = meta_sid
            && (state.session_title.is_some() || meta_proj.is_some())
        {
            session_metas.push(SessionMetaUpsert {
                agent: AgentKind::Claude,
                session_id: sid,
                title: state.session_title.clone(),
                project_name: meta_proj,
            });
        }

        Ok(IncrementalParseResult {
            events,
            session_metas,
            new_offset,
            next_state_json: serde_json::to_string(&state).ok(),
            malformed_lines,
        })
    }
}

fn split_cache_creation(total_cc: u64, detail: Option<&ClaudeCacheCreation>) -> (u64, u64) {
    if let Some(d) = detail {
        let e5 = d.ephemeral_5m_input_tokens;
        let e1 = d.ephemeral_1h_input_tokens;
        let rem = total_cc.saturating_sub(e5.saturating_add(e1));
        (e5.saturating_add(rem), e1)
    } else {
        (total_cc, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn deduplicates_streaming_blocks_and_handles_iterations_fallback() {
        let tmp =
            std::env::temp_dir().join(format!("toktally_claude_test_{}.jsonl", std::process::id()));
        let mut f = std::fs::File::create(&tmp).unwrap();
        // 3 duplicate entries for the same (requestId, message.id)
        for out in [120, 519, 519] {
            writeln!(
                f,
                r#"{{"type":"assistant","timestamp":"2026-12-07T14:31:53Z","requestId":"req_1","sessionId":"sess_a","cwd":"D:\\code\\rust\\TokTally","message":{{"id":"msg_1","model":"claude-opus-5-5","usage":{{"input_tokens":2,"output_tokens":{out},"cache_read_input_tokens":44148,"cache_creation_input_tokens":22384,"cache_creation":{{"ephemeral_5m_input_tokens":22000,"ephemeral_1h_input_tokens":384}}}}}}}}"#
            )
            .unwrap();
        }
        // Entry with top-level 0 and real tokens inside iterations[]
        writeln!(
            f,
            r#"{{"type":"assistant","timestamp":"2026-12-07T14:35:00Z","requestId":"req_2","sessionId":"sess_a","message":{{"id":"msg_2","model":"claude-opus-5-5","usage":{{"input_tokens":0,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens_details":{{"thinking_tokens":107}},"iterations":[{{"input_tokens":4,"output_tokens":264,"cache_read_input_tokens":466840,"cache_creation_input_tokens":13,"cache_creation":{{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":13}}}}]}}}}}}"#
        )
        .unwrap();
        drop(f);

        let adapter = ClaudeAdapter::with_roots(vec![]);
        let res = adapter.parse_incremental(&tmp, 0, None).unwrap();
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(res.malformed_lines, 0);
        assert_eq!(res.events.len(), 2);

        assert_eq!(res.events[0].dedup_key, "req_1:msg_1");
        assert_eq!(res.events[0].output_tokens, 519);
        assert_eq!(res.events[0].cache_write_5m_tokens, 22000);
        assert_eq!(res.events[0].cache_write_1h_tokens, 384);
        assert_eq!(res.events[0].project_name.as_deref(), Some("TokTally"));

        assert_eq!(res.events[1].dedup_key, "req_2:msg_2");
        assert_eq!(res.events[1].uncached_input_tokens, 4);
        assert_eq!(res.events[1].output_tokens, 264);
        assert_eq!(res.events[1].cache_read_tokens, 466840);
        assert_eq!(res.events[1].cache_write_1h_tokens, 13);
        assert_eq!(res.events[1].reasoning_tokens, 107);
    }

    #[test]
    fn extracts_claude_ttft_and_streaming_duration_with_text_fallback() {
        let tmp = std::env::temp_dir().join(format!(
            "toktally_claude_timing_test_{}.jsonl",
            std::process::id()
        ));
        let mut f = std::fs::File::create(&tmp).unwrap();
        // Turn 1: user at 00.000s, thinking block completes at 02.967s (thinkingDurationMs=1671 => first token at 01.296s, TTFT=1296ms),
        // tool_use completes at 06.521s => pure stream duration = 6521 - 1296 = 5225ms.
        writeln!(
            f,
            r#"{{"type":"user","timestamp":"2026-12-07T14:33:00.000Z","sessionId":"s1"}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"type":"assistant","timestamp":"2026-12-07T14:33:02.967Z","requestId":"r1","sessionId":"s1","thinkingDurationMs":1671,"message":{{"id":"m1","model":"claude-opus-5-5","usage":{{"input_tokens":10,"output_tokens":671}}}}}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"type":"assistant","timestamp":"2026-12-07T14:33:06.521Z","requestId":"r1","sessionId":"s1","toolInputStreamMs":3554,"message":{{"id":"m1","model":"claude-opus-5-5","usage":{{"input_tokens":10,"output_tokens":671}}}}}}"#
        )
        .unwrap();
        // Turn 2: single pure text chunk without thinking/tool duration => coarse E2E estimate.
        writeln!(
            f,
            r#"{{"type":"user","timestamp":"2026-12-07T14:33:10.000Z","sessionId":"s1"}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"type":"assistant","timestamp":"2026-12-07T14:33:19.307Z","requestId":"r2","sessionId":"s1","message":{{"id":"m2","model":"claude-opus-5-5","usage":{{"input_tokens":10,"output_tokens":870}}}}}}"#
        )
        .unwrap();
        drop(f);

        let adapter = ClaudeAdapter::with_roots(vec![]);
        let res = adapter.parse_incremental(&tmp, 0, None).unwrap();
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(res.events.len(), 2);
        assert_eq!(res.events[0].ttft_ms, Some(1296));
        assert_eq!(res.events[0].duration_ms, Some(5225));
        assert!(!res.events[0].speed_estimated);

        assert_eq!(res.events[1].ttft_ms, None);
        assert_eq!(res.events[1].duration_ms, Some(9307));
        assert!(res.events[1].speed_estimated);
    }

    #[test]
    fn preserves_workspace_root_project_and_custom_title_despite_subdir_cwd() {
        let dir = std::env::temp_dir()
            .join(format!("toktally_claude_proj_{}", std::process::id()))
            .join("projects")
            .join("D--work-rust-acme-service");
        std::fs::create_dir_all(&dir).unwrap();
        let fp = dir.join("sess-xyz.jsonl");
        let mut f = std::fs::File::create(&fp).unwrap();
        writeln!(
            f,
            r#"{{"type":"custom-title","customTitle":"项目技术全面评审","sessionId":"sess-xyz"}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"type":"assistant","timestamp":"2026-12-07T14:33:02Z","requestId":"r1","sessionId":"sess-xyz","cwd":"D:\\work\\rust\\acme-service\\web","message":{{"id":"m1","model":"claude-opus-5-5","usage":{{"input_tokens":10,"output_tokens":200}}}}}}"#
        )
        .unwrap();
        drop(f);

        let adapter = ClaudeAdapter::with_roots(vec![]);
        let res = adapter.parse_incremental(&fp, 0, None).unwrap();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap().parent().unwrap());

        assert_eq!(res.events.len(), 1);
        assert_eq!(res.events[0].project_name.as_deref(), Some("acme-service"));
        assert_eq!(res.session_metas.len(), 1);
        assert_eq!(
            res.session_metas[0].title.as_deref(),
            Some("项目技术全面评审")
        );
        assert_eq!(
            res.session_metas[0].project_name.as_deref(),
            Some("acme-service")
        );
    }

    #[test]
    fn incremental_streaming_batches_preserve_ttft_and_duration() {
        let dir =
            std::env::temp_dir().join(format!("toktally_claude_inc_timing_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fp = dir.join("sess-stream.jsonl");

        let batch1 = concat!(
            "{\"type\":\"user\",\"timestamp\":\"2026-12-16T10:00:00.000Z\",\"sessionId\":\"sess-stream\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
            "{\"type\":\"assistant\",\"timestamp\":\"2026-12-16T10:00:02.500Z\",\"requestId\":\"req-1\",\"sessionId\":\"sess-stream\",\"thinkingDurationMs\":1000,\"message\":{\"id\":\"msg-1\",\"model\":\"claude-opus-5-5\",\"content\":[{\"type\":\"thinking\",\"thinking\":\"...\"}],\"usage\":{\"input_tokens\":100,\"output_tokens\":20}}}\n"
        );
        let batch2 = "{\"type\":\"assistant\",\"timestamp\":\"2026-12-16T10:00:07.500Z\",\"requestId\":\"req-1\",\"sessionId\":\"sess-stream\",\"message\":{\"id\":\"msg-1\",\"model\":\"claude-opus-5-5\",\"content\":[{\"type\":\"text\",\"text\":\"done\"}],\"usage\":{\"input_tokens\":100,\"output_tokens\":250}}}\n";

        let adapter = ClaudeAdapter::with_roots(vec![]);

        // 1. Single-shot reference parse of the complete file.
        std::fs::write(&fp, format!("{batch1}{batch2}")).unwrap();
        let full = adapter.parse_incremental(&fp, 0, None).unwrap();
        assert_eq!(full.events.len(), 1);

        // 2. Two incremental batches split mid-stream (simulating live watcher).
        std::fs::write(&fp, batch1).unwrap();
        let part1 = adapter.parse_incremental(&fp, 0, None).unwrap();
        assert_eq!(part1.events.len(), 1);
        assert_eq!(part1.events[0].ttft_ms, Some(1_500));

        let mut f = std::fs::OpenOptions::new().append(true).open(&fp).unwrap();
        f.write_all(batch2.as_bytes()).unwrap();
        drop(f);

        let part2 = adapter
            .parse_incremental(&fp, part1.new_offset, part1.next_state_json.as_deref())
            .unwrap();
        assert_eq!(part2.events.len(), 1);
        assert_eq!(part2.events[0].ttft_ms, full.events[0].ttft_ms);
        assert_eq!(part2.events[0].duration_ms, full.events[0].duration_ms);
        assert_eq!(
            part2.events[0].speed_estimated,
            full.events[0].speed_estimated
        );
        assert_eq!(part2.events[0].ttft_ms, Some(1_500));
        assert_eq!(part2.events[0].duration_ms, Some(6_000));
        assert!(!part2.events[0].speed_estimated);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fallback_dedup_key_includes_session_stem_to_avoid_cross_file_collision() {
        let dir =
            std::env::temp_dir().join(format!("toktally_claude_dedup_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let line = "{\"type\":\"assistant\",\"timestamp\":\"2026-12-16T10:00:00.000Z\",\"message\":{\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":10,\"output_tokens\":20}}}\n";
        let fp_a = dir.join("sess-alpha.jsonl");
        let fp_b = dir.join("sess-beta.jsonl");
        std::fs::write(&fp_a, line).unwrap();
        std::fs::write(&fp_b, line).unwrap();

        let adapter = ClaudeAdapter::with_roots(vec![]);
        let res_a = adapter.parse_incremental(&fp_a, 0, None).unwrap();
        let res_b = adapter.parse_incremental(&fp_b, 0, None).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(res_a.events.len(), 1);
        assert_eq!(res_b.events.len(), 1);
        assert_ne!(res_a.events[0].dedup_key, res_b.events[0].dedup_key);
        assert!(res_a.events[0].dedup_key.contains("sess-alpha"));
        assert!(res_b.events[0].dedup_key.contains("sess-beta"));
    }

    #[test]
    fn resolves_claude_config_dir_env_override() {
        let home = PathBuf::from(r"C:\Users\Demo");
        let custom = std::ffi::OsStr::new(r"D:\custom-claude");
        assert_eq!(
            resolve_claude_roots(Some(custom), Some(&home)),
            vec![PathBuf::from(r"D:\custom-claude").join("projects")]
        );
        assert_eq!(
            resolve_claude_roots(Some(std::ffi::OsStr::new("   ")), Some(&home)),
            vec![home.join(".claude").join("projects")]
        );
        assert_eq!(
            resolve_claude_roots(None, Some(&home)),
            vec![home.join(".claude").join("projects")]
        );
    }
}
