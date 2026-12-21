use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;

use crate::adapters::{
    AgentAdapter, IncrementalParseResult, home_dir, path_under_any_root, read_lines_incremental,
};
use crate::error::Result;
use crate::model::{AgentKind, ParsedEvent, SessionMetaUpsert, sanitize_ttft_ms};
use crate::normalize::{
    clean_session_title, extract_project_from_file_uri, normalize_model_name,
    parse_rfc3339_to_local,
};

pub struct AgyAdapter {
    roots: Vec<PathBuf>,
}

impl Default for AgyAdapter {
    fn default() -> Self {
        let mut roots = Vec::new();
        if let Some(home) = home_dir() {
            roots.push(home.join(".gemini").join("antigravity").join("brain"));
            roots.push(home.join(".gemini").join("antigravity-cli").join("brain"));
        }
        Self { roots }
    }
}

impl AgyAdapter {
    pub fn with_roots(roots: Vec<PathBuf>) -> Self {
        Self { roots }
    }
}

#[derive(Debug, Deserialize)]
struct AgyTranscriptLine {
    step_index: Option<u64>,
    source: Option<String>,
    created_at: Option<String>,
    model: Option<String>,
    input_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_creation_tokens: Option<u64>,
    output_tokens: Option<u64>,
    thinking_tokens: Option<u64>,
}

fn extract_conversation_id(path: &Path) -> String {
    // Expected: .../brain/<conversation-id>/.system_generated/logs/transcript.jsonl
    let comps: Vec<_> = path.components().collect();
    for (i, c) in comps.iter().enumerate() {
        if c.as_os_str() == "brain"
            && let Some(next) = comps.get(i + 1)
            && let Some(s) = next.as_os_str().to_str()
        {
            return s.to_owned();
        }
    }
    path.parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("agy-unknown")
        .to_owned()
}

/// Resolves `<antigravity-root>` (the parent of `brain/`) from `transcript_path`.
fn resolve_antigravity_base_dir(transcript_path: &Path) -> Option<PathBuf> {
    let mut cur = transcript_path.parent();
    while let Some(p) = cur {
        if p.file_name().and_then(|n| n.to_str()) == Some("brain") {
            return p.parent().map(Path::to_path_buf);
        }
        cur = p.parent();
    }
    None
}

/// Resolves `<antigravity-root>/conversations/<conv_id>.db` sibling to `.../brain/<conv_id>/...`.
fn resolve_conversation_db_path(transcript_path: &Path, conv_id: &str) -> Option<PathBuf> {
    Some(
        resolve_antigravity_base_dir(transcript_path)?
            .join("conversations")
            .join(format!("{conv_id}.db")),
    )
}

/// Parses `title:"..."` from `<antigravity-root>/annotations/<conv_id>.pbtxt` as fallback.
fn read_annotation_title(base_dir: &Path, conv_id: &str) -> Option<String> {
    let ann_path = base_dir
        .join("annotations")
        .join(format!("{conv_id}.pbtxt"));
    let text = fs::read_to_string(ann_path).ok()?;
    let pos = text.find("title:")?;
    let rest = text[pos + "title:".len()..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut escaped = false;
    for ch in rest.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            break;
        } else {
            out.push(ch);
        }
    }
    clean_session_title(&out)
}

/// Loads `(title, project_name)` for an Antigravity conversation from its native
/// `conversation_summaries.db` (falling back to `annotations/<conv_id>.pbtxt`).
fn load_agy_session_meta(
    transcript_path: &Path,
    conv_id: &str,
) -> (Option<String>, Option<String>) {
    let Some(base_dir) = resolve_antigravity_base_dir(transcript_path) else {
        return (None, None);
    };

    let mut title: Option<String> = None;
    let mut project_name: Option<String> = None;

    let summaries_db = base_dir.join("conversation_summaries.db");
    if summaries_db.is_file()
        && let Ok(conn) = Connection::open_with_flags(
            &summaries_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
    {
        let _ = conn.busy_timeout(std::time::Duration::from_millis(1500));
        let row: std::result::Result<(String, String, String), _> = conn.query_row(
                "SELECT title, preview, workspace_uris FROM conversation_summaries WHERE conversation_id = ?1",
                rusqlite::params![conv_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            );
        if let Ok((t_raw, p_raw, ws_raw)) = row {
            title = clean_session_title(&t_raw).or_else(|| clean_session_title(&p_raw));
            if !ws_raw.trim().is_empty()
                && let Ok(uris) = serde_json::from_str::<Vec<String>>(&ws_raw)
            {
                project_name = uris.iter().find_map(|u| extract_project_from_file_uri(u));
            }
        }
    }

    if title.is_none() {
        title = read_annotation_title(&base_dir, conv_id);
    }

    (title, project_name)
}

#[derive(Debug, Clone, Default)]
struct AgyGenMeta {
    last_step_index: Option<u64>,
    output_tokens: u64,
    thinking_tokens: u64,
    ttft_ms: Option<i64>,
    stream_ms: Option<i64>,
}

fn read_pb_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    while *pos < buf.len() {
        let b = buf[*pos];
        *pos += 1;
        if shift < 64 {
            val |= ((b & 0x7f) as u64) << shift;
        }
        if (b & 0x80) == 0 {
            return Some(val);
        }
        shift = shift.saturating_add(7);
        if shift > 70 {
            return None;
        }
    }
    None
}

fn skip_pb_field(buf: &[u8], pos: &mut usize, wire_type: u64) -> Option<()> {
    match wire_type {
        0 => {
            read_pb_varint(buf, pos)?;
        }
        1 => {
            *pos = pos.checked_add(8)?;
            if *pos > buf.len() {
                return None;
            }
        }
        2 => {
            let len = read_pb_varint(buf, pos)? as usize;
            *pos = pos.checked_add(len)?;
            if *pos > buf.len() {
                return None;
            }
        }
        5 => {
            *pos = pos.checked_add(4)?;
            if *pos > buf.len() {
                return None;
            }
        }
        _ => return None,
    }
    Some(())
}

fn read_pb_bytes<'a>(buf: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let len = read_pb_varint(buf, pos)? as usize;
    let end = pos.checked_add(len)?;
    if end > buf.len() {
        return None;
    }
    let slice = &buf[*pos..end];
    *pos = end;
    Some(slice)
}

/// Decodes a `google.protobuf.Duration` (`f1` = seconds, `f2` = nanos) into milliseconds.
fn decode_pb_duration_ms(buf: &[u8]) -> Option<i64> {
    let mut pos = 0usize;
    let mut secs = 0i64;
    let mut nanos = 0i64;
    let mut seen = false;
    while pos < buf.len() {
        let tag = read_pb_varint(buf, &mut pos)?;
        let fn_num = tag >> 3;
        let wt = tag & 7;
        match (fn_num, wt) {
            (1, 0) => {
                secs = read_pb_varint(buf, &mut pos)? as i64;
                seen = true;
            }
            (2, 0) => {
                nanos = read_pb_varint(buf, &mut pos)? as i64;
                seen = true;
            }
            _ => skip_pb_field(buf, &mut pos, wt)?,
        }
    }
    if !seen {
        return None;
    }
    let ms = secs
        .saturating_mul(1_000)
        .saturating_add((nanos.saturating_add(500_000)) / 1_000_000);
    if ms >= 0 { Some(ms) } else { None }
}

fn decode_pb_usage_f4(buf: &[u8]) -> (u64, u64) {
    let mut pos = 0usize;
    let mut out_tok = 0u64;
    let mut think_tok = 0u64;
    while pos < buf.len() {
        let Some(tag) = read_pb_varint(buf, &mut pos) else {
            break;
        };
        let fn_num = tag >> 3;
        let wt = tag & 7;
        match (fn_num, wt) {
            (3, 0) => {
                if let Some(v) = read_pb_varint(buf, &mut pos) {
                    out_tok = v;
                }
            }
            (9, 0) => {
                if let Some(v) = read_pb_varint(buf, &mut pos) {
                    think_tok = v;
                }
            }
            _ => {
                if skip_pb_field(buf, &mut pos, wt).is_none() {
                    break;
                }
            }
        }
    }
    (out_tok, think_tok)
}

fn decode_pb_kv_f20(buf: &[u8]) -> Option<(&str, &str)> {
    let mut pos = 0usize;
    let mut key: Option<&str> = None;
    let mut val: Option<&str> = None;
    while pos < buf.len() {
        let tag = read_pb_varint(buf, &mut pos)?;
        let fn_num = tag >> 3;
        let wt = tag & 7;
        match (fn_num, wt) {
            (1, 2) => {
                key = std::str::from_utf8(read_pb_bytes(buf, &mut pos)?).ok();
            }
            (2, 2) => {
                val = std::str::from_utf8(read_pb_bytes(buf, &mut pos)?).ok();
            }
            _ => skip_pb_field(buf, &mut pos, wt)?,
        }
    }
    Some((key?, val?))
}

/// Decodes an Antigravity `gen_metadata` protobuf blob:
/// - Outer `f1` contains:
///   - `f4`: usage (`f3` = output_tokens, `f9` = thinking_tokens)
///   - `f11`: `google.protobuf.Duration` time-to-first-token (TTFT)
///   - `f12`: `google.protobuf.Duration` streaming duration
///   - `f20`: repeated key/value metadata (`last_step_index`)
fn decode_gen_metadata_blob(blob: &[u8]) -> Option<AgyGenMeta> {
    let mut pos = 0usize;
    let mut inner: Option<&[u8]> = None;
    while pos < blob.len() {
        let tag = read_pb_varint(blob, &mut pos)?;
        let fn_num = tag >> 3;
        let wt = tag & 7;
        if fn_num == 1 && wt == 2 {
            inner = Some(read_pb_bytes(blob, &mut pos)?);
            break;
        } else {
            skip_pb_field(blob, &mut pos, wt)?;
        }
    }
    let f1 = inner?;
    let mut p = 0usize;
    let mut meta = AgyGenMeta::default();
    while p < f1.len() {
        let Some(tag) = read_pb_varint(f1, &mut p) else {
            break;
        };
        let fn_num = tag >> 3;
        let wt = tag & 7;
        match (fn_num, wt) {
            (4, 2) => {
                if let Some(sub) = read_pb_bytes(f1, &mut p) {
                    let (out_tok, think_tok) = decode_pb_usage_f4(sub);
                    meta.output_tokens = out_tok;
                    meta.thinking_tokens = think_tok;
                }
            }
            (11, 2) => {
                if let Some(sub) = read_pb_bytes(f1, &mut p) {
                    meta.ttft_ms = decode_pb_duration_ms(sub);
                }
            }
            (12, 2) => {
                if let Some(sub) = read_pb_bytes(f1, &mut p) {
                    meta.stream_ms = decode_pb_duration_ms(sub);
                }
            }
            (20, 2) => {
                if let Some(sub) = read_pb_bytes(f1, &mut p)
                    && let Some(("last_step_index", v)) = decode_pb_kv_f20(sub)
                    && let Ok(idx) = v.parse::<u64>()
                {
                    meta.last_step_index = Some(idx);
                }
            }
            _ => {
                if skip_pb_field(f1, &mut p, wt).is_none() {
                    break;
                }
            }
        }
    }
    Some(meta)
}

/// Loads native millisecond timing and thinking tokens from Antigravity's
/// `conversations/<conv_id>.db` (`gen_metadata` table) in read-only mode.
fn load_agy_gen_metadata(transcript_path: &Path, conv_id: &str) -> HashMap<u64, Vec<AgyGenMeta>> {
    let mut by_last_step: HashMap<u64, Vec<AgyGenMeta>> = HashMap::new();
    let Some(db_path) = resolve_conversation_db_path(transcript_path, conv_id) else {
        return by_last_step;
    };
    if !db_path.is_file() {
        return by_last_step;
    }
    let Ok(conn) = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return by_last_step;
    };
    let _ = conn.busy_timeout(std::time::Duration::from_millis(1500));
    let Ok(mut stmt) = conn.prepare("SELECT data FROM gen_metadata ORDER BY idx ASC") else {
        return by_last_step;
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0)) else {
        return by_last_step;
    };
    for row in rows.flatten() {
        if let Some(meta) = decode_gen_metadata_blob(&row)
            && let Some(ls) = meta.last_step_index
        {
            by_last_step.entry(ls).or_default().push(meta);
        }
    }
    by_last_step
}

impl AgentAdapter for AgyAdapter {
    fn agent(&self) -> AgentKind {
        AgentKind::Agy
    }

    fn root_dirs(&self) -> Vec<PathBuf> {
        self.roots.clone()
    }

    fn matches_file(&self, path: &Path) -> bool {
        path.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("transcript.jsonl"))
            && path_under_any_root(path, &self.roots)
    }

    fn discover_files(&self) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for root in &self.roots {
            let Ok(read_dir) = fs::read_dir(root) else {
                continue;
            };
            // Directly probe brain/<conv-id>/.system_generated/logs/transcript.jsonl
            // avoiding deep traversal of scratch/artifacts and strictly excluding transcript_full.jsonl.
            for entry in read_dir.filter_map(|e| e.ok()) {
                let candidate = entry
                    .path()
                    .join(".system_generated")
                    .join("logs")
                    .join("transcript.jsonl");
                if candidate.is_file() {
                    files.push(candidate);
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
        _prev_state_json: Option<&str>,
    ) -> Result<IncrementalParseResult> {
        let source_file = path.to_string_lossy().into_owned();
        let conv_id = extract_conversation_id(path);
        let gen_meta_map = load_agy_gen_metadata(path, &conv_id);
        let (session_title, session_project) = load_agy_session_meta(path, &conv_id);
        let mut events = Vec::new();

        let (new_offset, malformed_lines) =
            read_lines_incremental(path, byte_offset, |line_off, line| {
                let parsed: AgyTranscriptLine = match serde_json::from_str(line) {
                    Ok(v) => v,
                    Err(_) => return false,
                };

                let is_model = parsed
                    .source
                    .as_deref()
                    .map(|s| s.eq_ignore_ascii_case("MODEL"))
                    .unwrap_or(false);
                if !is_model {
                    return true;
                }

                let uncached_in = parsed.input_tokens.unwrap_or(0);
                let cache_read = parsed.cache_read_tokens.unwrap_or(0);
                let cache_write_5m = parsed.cache_creation_tokens.unwrap_or(0);
                let output = parsed.output_tokens.unwrap_or(0);
                let mut reasoning = parsed.thinking_tokens.unwrap_or(0);

                if uncached_in + cache_read + cache_write_5m + output == 0 {
                    return true;
                }

                let Some(model_raw) = parsed.model.filter(|m| !m.trim().is_empty()) else {
                    return true;
                };
                let Some(ts_str) = parsed.created_at.as_deref() else {
                    return true;
                };
                let Some((timestamp_ms, local_date, local_hour)) = parse_rfc3339_to_local(ts_str)
                else {
                    return true;
                };

                // Enrich from native `conversations/<conv_id>.db` `gen_metadata` when available:
                // - `ttft_ms` from protobuf field 11 (native TTFT, includes thinking)
                // - `duration_ms` = `f11 + f12` (full generation window so thinking tokens in
                //   `output_tokens` don't artificially inflate speed, matching cc-switch v4.0.38+)
                // - `reasoning_tokens` from protobuf field 4.9 (`thinking_tokens`)
                let matched_meta = parsed.step_index.and_then(|step| {
                    step.checked_sub(1)
                        .and_then(|ls| gen_meta_map.get(&ls))
                        .and_then(|cands| {
                            cands
                                .iter()
                                .find(|m| m.output_tokens == output)
                                .or_else(|| cands.first().filter(|_| cands.len() == 1))
                        })
                });

                let (ttft_ms, duration_ms) = if let Some(meta) = matched_meta {
                    if meta.thinking_tokens > reasoning {
                        reasoning = meta.thinking_tokens;
                    }
                    let ttft = sanitize_ttft_ms(meta.ttft_ms);
                    let total_dur = match (meta.ttft_ms, meta.stream_ms) {
                        (Some(a), Some(b)) if a + b > 0 => Some(a + b),
                        (Some(a), None) if a > 0 => Some(a),
                        (None, Some(b)) if b > 0 => Some(b),
                        _ => None,
                    };
                    (ttft, total_dur)
                } else {
                    (None, None)
                };

                let dedup_key = match parsed.step_index {
                    Some(step) => format!("{conv_id}:step:{step}"),
                    None => format!("{conv_id}:off:{line_off}"),
                };

                let model_normalized = normalize_model_name(&model_raw);

                events.push(ParsedEvent {
                    agent: AgentKind::Agy,
                    dedup_key,
                    session_id: conv_id.clone(),
                    project_name: session_project.clone(),
                    timestamp_ms,
                    local_date,
                    local_hour,
                    model_raw,
                    model_normalized,
                    uncached_input_tokens: uncached_in,
                    cache_read_tokens: cache_read,
                    cache_write_5m_tokens: cache_write_5m,
                    cache_write_1h_tokens: 0,
                    output_tokens: output,
                    reasoning_tokens: reasoning,
                    is_subagent: false,
                    source_file: source_file.clone(),
                    ttft_ms,
                    duration_ms,
                    speed_estimated: false,
                });

                true
            })?;

        let mut session_metas = Vec::new();
        if session_title.is_some() || session_project.is_some() {
            session_metas.push(SessionMetaUpsert {
                agent: AgentKind::Agy,
                session_id: conv_id,
                title: session_title,
                project_name: session_project,
            });
        }

        Ok(IncrementalParseResult {
            events,
            session_metas,
            new_offset,
            next_state_json: None,
            malformed_lines,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn parses_model_steps_and_ignores_transcript_full() {
        let dir = std::env::temp_dir().join(format!(
            "toktally_agy_test_{}\\brain\\conv-abc\\.system_generated\\logs",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let compact = dir.join("transcript.jsonl");
        let full = dir.join("transcript_full.jsonl");

        let mut f = std::fs::File::create(&compact).unwrap();
        writeln!(
            f,
            r#"{{"step_index":0,"source":"USER","type":"USER_INPUT","status":"DONE","created_at":"2026-12-15T11:59:15Z","content":"hi"}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-15T11:59:15Z","model":"gemini-4-neon-xhigh","input_tokens":14621,"cache_read_tokens":0,"output_tokens":651}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"step_index":7,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-15T11:59:36Z","model":"gemini-4-neon-xhigh","input_tokens":5082,"cache_read_tokens":14622,"output_tokens":992}}"#
        )
        .unwrap();
        drop(f);
        std::fs::copy(&compact, &full).unwrap();

        let brain_root = dir
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let adapter = AgyAdapter::with_roots(vec![brain_root.clone()]);
        let files = adapter.discover_files();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].file_name().unwrap(), "transcript.jsonl");

        let res = adapter.parse_incremental(&files[0], 0, None).unwrap();
        let _ = std::fs::remove_dir_all(brain_root.parent().unwrap());

        assert_eq!(res.malformed_lines, 0);
        assert_eq!(res.events.len(), 2);
        assert_eq!(res.events[0].session_id, "conv-abc");
        assert_eq!(res.events[0].dedup_key, "conv-abc:step:1");
        assert_eq!(res.events[1].uncached_input_tokens, 5082);
        assert_eq!(res.events[1].cache_read_tokens, 14622);
        assert_eq!(res.events[1].output_tokens, 992);
        assert_eq!(res.events[1].total_tokens(), 20696);
    }

    fn pb_varint(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn pb_field_varint(out: &mut Vec<u8>, fn_num: u64, v: u64) {
        pb_varint(out, fn_num << 3);
        pb_varint(out, v);
    }

    fn pb_field_bytes(out: &mut Vec<u8>, fn_num: u64, data: &[u8]) {
        pb_varint(out, (fn_num << 3) | 2);
        pb_varint(out, data.len() as u64);
        out.extend_from_slice(data);
    }

    #[test]
    fn enriches_timing_and_thinking_tokens_from_gen_metadata_db() {
        let base =
            std::env::temp_dir().join(format!("toktally_agy_meta_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let logs_dir = base
            .join("brain")
            .join("conv-meta")
            .join(".system_generated")
            .join("logs");
        let conv_dir = base.join("conversations");
        std::fs::create_dir_all(&logs_dir).unwrap();
        std::fs::create_dir_all(&conv_dir).unwrap();

        let tr_path = logs_dir.join("transcript.jsonl");
        let mut f = std::fs::File::create(&tr_path).unwrap();
        writeln!(
            f,
            r#"{{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","created_at":"2026-12-15T11:59:15Z","model":"gemini-4-neon-xhigh","input_tokens":2662,"cache_read_tokens":14623,"output_tokens":817}}"#
        )
        .unwrap();
        drop(f);

        // Build synthetic protobuf blob matching real Antigravity `gen_metadata` wire format:
        // f1 -> { f4: { f3: 817, f9: 396 }, f11: { f1: 4, f2: 706_200_000 }, f12: { f1: 5, f2: 208_400_000 }, f20: { f1: "last_step_index", f2: "0" } }
        let mut f4 = Vec::new();
        pb_field_varint(&mut f4, 3, 817);
        pb_field_varint(&mut f4, 9, 396);
        let mut f11 = Vec::new();
        pb_field_varint(&mut f11, 1, 4);
        pb_field_varint(&mut f11, 2, 706_200_000);
        let mut f12 = Vec::new();
        pb_field_varint(&mut f12, 1, 5);
        pb_field_varint(&mut f12, 2, 208_400_000);
        let mut f20 = Vec::new();
        pb_field_bytes(&mut f20, 1, b"last_step_index");
        pb_field_bytes(&mut f20, 2, b"0");
        let mut f1 = Vec::new();
        pb_field_bytes(&mut f1, 4, &f4);
        pb_field_bytes(&mut f1, 11, &f11);
        pb_field_bytes(&mut f1, 12, &f12);
        pb_field_bytes(&mut f1, 20, &f20);
        let mut blob = Vec::new();
        pb_field_bytes(&mut blob, 1, &f1);

        let db_path = conv_dir.join("conv-meta.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB, size INTEGER)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO gen_metadata (idx, data, size) VALUES (0, ?1, ?2)",
            rusqlite::params![blob, blob.len() as i64],
        )
        .unwrap();
        drop(conn);

        // Also populate sibling `conversation_summaries.db` with title & workspace URI.
        let sum_conn = Connection::open(base.join("conversation_summaries.db")).unwrap();
        sum_conn
            .execute(
                "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, title TEXT, preview TEXT, workspace_uris TEXT)",
                [],
            )
            .unwrap();
        sum_conn
            .execute(
                "INSERT INTO conversation_summaries VALUES ('conv-meta', 'Local Usage Stats', '', '[\"file:///d%3A/code/rust/TokTally\"]')",
                [],
            )
            .unwrap();
        drop(sum_conn);

        let adapter = AgyAdapter::with_roots(vec![base.join("brain")]);
        let res = adapter.parse_incremental(&tr_path, 0, None).unwrap();
        let _ = std::fs::remove_dir_all(&base);

        assert_eq!(res.events.len(), 1);
        let ev = &res.events[0];
        assert_eq!(ev.ttft_ms, Some(4706));
        assert_eq!(ev.duration_ms, Some(4706 + 5208));
        assert!(!ev.speed_estimated);
        assert_eq!(ev.reasoning_tokens, 396);
        assert_eq!(ev.project_name.as_deref(), Some("TokTally"));
        assert_eq!(res.session_metas.len(), 1);
        assert_eq!(
            res.session_metas[0].title.as_deref(),
            Some("Local Usage Stats")
        );
        assert_eq!(
            res.session_metas[0].project_name.as_deref(),
            Some("TokTally")
        );
    }
}
