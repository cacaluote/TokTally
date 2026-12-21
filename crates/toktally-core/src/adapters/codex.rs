use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use memchr::memmem;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::adapters::{
    AgentAdapter, IncrementalParseResult, home_dir, path_under_any_root,
    read_lines_incremental_prefiltered, read_lines_zstd_prefiltered,
};
use crate::error::Result;
use crate::model::{AgentKind, ParsedEvent, SessionMetaUpsert, sanitize_ttft_ms};
use crate::normalize::{
    extract_project_name, normalize_model_name, parse_rfc3339_to_local, path_stem,
};

pub struct CodexAdapter {
    roots: Vec<PathBuf>,
}

pub(crate) fn resolve_codex_roots(
    env_codex_home: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let base = env_codex_home
        .and_then(|raw| {
            let s = raw.to_string_lossy();
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(PathBuf::from(trimmed))
            }
        })
        .or_else(|| home.map(|h| h.join(".codex")));

    let mut roots = Vec::new();
    if let Some(b) = base {
        roots.push(b.join("sessions"));
        roots.push(b.join("archived_sessions"));
    }
    roots
}

impl Default for CodexAdapter {
    fn default() -> Self {
        let env_home = std::env::var_os("CODEX_HOME");
        let home = home_dir();
        Self {
            roots: resolve_codex_roots(env_home.as_deref(), home.as_deref()),
        }
    }
}

impl CodexAdapter {
    pub fn with_roots(roots: Vec<PathBuf>) -> Self {
        Self { roots }
    }

    pub fn codex_home_dirs(&self) -> Vec<PathBuf> {
        let mut homes = Vec::new();
        for root in &self.roots {
            let fname = root.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let candidate = if fname.eq_ignore_ascii_case("sessions")
                || fname.eq_ignore_ascii_case("archived_sessions")
            {
                root.parent().map(Path::to_path_buf)
            } else {
                Some(root.clone())
            };
            if let Some(dir) = candidate
                && !homes.contains(&dir)
            {
                homes.push(dir);
            }
        }
        homes
    }
}

fn looks_like_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
}

fn clean_codex_title(raw: &str, session_id: &str) -> Option<String> {
    let mut collapsed = String::with_capacity(raw.len().min(128));
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    let trimmed = collapsed.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(session_id) || looks_like_uuid(trimmed) {
        return None;
    }
    const MAX_CHARS: usize = 84;
    if trimmed.chars().count() > MAX_CHARS {
        let cut: String = trimmed.chars().take(MAX_CHARS).collect();
        Some(format!("{}…", cut.trim_end()))
    } else {
        Some(trimmed.to_owned())
    }
}

fn extract_codex_project(cwd: Option<&str>) -> Option<String> {
    let raw = cwd?.trim();
    if raw.is_empty() {
        return None;
    }
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    let trimmed = stripped.trim_end_matches(['\\', '/']);
    // Avoid returning bare Windows drive letter like "D:" as a project name.
    if trimmed.len() <= 2 && trimmed.ends_with(':') {
        return None;
    }
    extract_project_name(Some(stripped), None)
}

fn find_latest_state_sqlite(dir: &Path) -> Option<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return None;
    };
    let mut best: Option<(u32, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let Some(rest) = lower.strip_prefix("state_") else {
            continue;
        };
        let Some(num_str) = rest.strip_suffix(".sqlite") else {
            continue;
        };
        if let Ok(ver) = num_str.parse::<u32>()
            && best.as_ref().is_none_or(|(bv, _)| ver > *bv)
        {
            best = Some((ver, path));
        }
    }
    best.map(|(_, p)| p)
}

fn load_codex_state_sqlite_metas(
    db_path: &Path,
    out: &mut HashMap<String, (Option<String>, bool, Option<String>)>,
) {
    let Ok(conn) = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return;
    };
    let _ = conn.busy_timeout(std::time::Duration::from_millis(1500));

    let mut has_name = false;
    let mut has_title = false;
    let mut has_cwd = false;
    if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(threads)")
        && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1))
    {
        for col in rows.flatten() {
            match col.as_str() {
                "name" => has_name = true,
                "title" => has_title = true,
                "cwd" => has_cwd = true,
                _ => {}
            }
        }
    }
    if !has_name && !has_title && !has_cwd {
        return;
    }

    let name_col = if has_name { "name" } else { "NULL" };
    let title_col = if has_title { "title" } else { "NULL" };
    let cwd_col = if has_cwd { "cwd" } else { "NULL" };
    let sql = format!("SELECT id, {name_col}, {title_col}, {cwd_col} FROM threads");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return;
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
        ))
    }) else {
        return;
    };

    for row in rows.flatten() {
        let (sid, name_opt, title_opt, cwd_opt) = row;
        if sid.trim().is_empty() {
            continue;
        }
        let curated = name_opt.as_deref().and_then(|s| clean_codex_title(s, &sid));
        let fallback = title_opt
            .as_deref()
            .and_then(|s| clean_codex_title(s, &sid));
        let (chosen_title, is_curated) = match curated {
            Some(t) => (Some(t), true),
            None => (fallback, false),
        };
        let proj = extract_codex_project(cwd_opt.as_deref());
        if chosen_title.is_none() && proj.is_none() {
            continue;
        }
        out.entry(sid)
            .and_modify(|(existing_t, existing_curated, existing_p)| {
                if chosen_title.is_some() && (!*existing_curated || is_curated) {
                    *existing_t = chosen_title.clone();
                    *existing_curated = is_curated;
                }
                if existing_p.is_none() && proj.is_some() {
                    *existing_p = proj.clone();
                }
            })
            .or_insert((chosen_title, is_curated, proj));
    }
}

fn load_codex_session_index_metas(
    index_path: &Path,
    out: &mut HashMap<String, (Option<String>, bool, Option<String>)>,
) {
    let Ok(file) = File::open(index_path) else {
        return;
    };
    let reader = BufReader::new(file);
    let mut index_seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for line in reader.lines().map_while(|l| l.ok()) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let Some(sid) = v
            .get("id")
            .or_else(|| v.get("session_id"))
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(raw_title) = v
            .get("thread_name")
            .or_else(|| v.get("title"))
            .or_else(|| v.get("name"))
            .and_then(|x| x.as_str())
        else {
            continue;
        };
        let Some(clean) = clean_codex_title(raw_title, sid) else {
            continue;
        };
        let seen_before_in_index = !index_seen.insert(sid.to_owned());
        out.entry(sid.to_owned())
            .and_modify(|(existing_t, existing_curated, _)| {
                // `session_index.jsonl` stores curated thread names; override raw prompts
                // and always honor later appended renames within the index file.
                if seen_before_in_index || !*existing_curated || existing_t.is_none() {
                    *existing_t = Some(clean.clone());
                    *existing_curated = true;
                }
            })
            .or_insert((Some(clean), true, None));
    }
}

fn is_jsonl_zst(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|n| {
            let lower = n.to_ascii_lowercase();
            lower.ends_with(".jsonl.zst")
        })
        .unwrap_or(false)
}

fn is_supported_codex_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|n| {
            let lower = n.to_ascii_lowercase();
            lower.ends_with(".jsonl") || lower.ends_with(".jsonl.zst")
        })
        .unwrap_or(false)
}

fn codex_fallback_session(path: &Path) -> String {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".jsonl.zst") && name.len() > ".jsonl.zst".len() {
            return name[..name.len() - ".jsonl.zst".len()].to_owned();
        }
        if lower.ends_with(".jsonl") && name.len() > ".jsonl".len() {
            return name[..name.len() - ".jsonl".len()].to_owned();
        }
    }
    path_stem(path).unwrap_or_else(|| "codex-unknown".to_owned())
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CodexTokenUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cached_input_tokens: u64,
    #[serde(default)]
    cache_write_input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    reasoning_output_tokens: u64,
    #[serde(default)]
    total_tokens: u64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct CodexTurnTiming {
    ttft_ms: Option<i64>,
    duration_ms: Option<i64>,
    speed_estimated: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CodexParserState {
    session_id: Option<String>,
    cwd: Option<String>,
    current_model: Option<String>,
    last_total: Option<CodexTokenUsage>,
    event_seq: u64,
    #[serde(default)]
    turn_start_ms: Option<i64>,
    #[serde(default)]
    first_token_ms: Option<i64>,
    #[serde(default)]
    model_end_ms: Option<i64>,
    #[serde(default)]
    pending_timing: Option<CodexTurnTiming>,
}

fn extract_prefix_timestamp_ms(line: &str) -> Option<i64> {
    let end = line.floor_char_boundary(line.len().min(192));
    let head = &line[..end];
    let pos = head.find("\"timestamp\"")?;
    let after_key = &head[pos + "\"timestamp\"".len()..];
    let colon = after_key.find(':')?;
    let after_colon = after_key[colon + 1..].trim_start();
    let rest = after_colon.strip_prefix('"')?;
    let close = rest.find('"')?;
    let ts_str = &rest[..close];
    chrono::DateTime::parse_from_rfc3339(ts_str)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

fn extract_json_i64_field(line: &str, key_pattern: &str) -> Option<i64> {
    let pos = line.find(key_pattern)?;
    let rest = line[pos + key_pattern.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let bytes = rest.as_bytes();
    let mut i = 0usize;
    if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    let start_digits = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == start_digits {
        return None;
    }
    rest[..i].parse::<i64>().ok()
}

fn snapshot_turn_timing(
    turn_start_ms: Option<i64>,
    first_token_ms: Option<i64>,
    end_ms: i64,
) -> Option<CodexTurnTiming> {
    if let Some(ft) = first_token_ms
        && ft <= end_ms
        && turn_start_ms.is_none_or(|ts| ft >= ts)
    {
        let ttft_ms = turn_start_ms.and_then(|ts| sanitize_ttft_ms(Some(ft - ts)));
        let stream_ms = end_ms - ft;
        let duration_ms = (stream_ms >= 100).then_some(stream_ms);
        if ttft_ms.is_some() || duration_ms.is_some() {
            return Some(CodexTurnTiming {
                ttft_ms,
                duration_ms,
                speed_estimated: false,
            });
        }
    }
    if let Some(ts) = turn_start_ms {
        let e2e = end_ms - ts;
        if (200..=600_000).contains(&e2e) {
            return Some(CodexTurnTiming {
                ttft_ms: None,
                duration_ms: Some(e2e),
                speed_estimated: true,
            });
        }
    }
    None
}

#[derive(Debug, Deserialize)]
struct CodexLine {
    timestamp: Option<String>,
    #[serde(rename = "type")]
    line_type: Option<String>,
    payload: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct CodexTokenCountInfo {
    total_token_usage: Option<CodexTokenUsage>,
    last_token_usage: Option<CodexTokenUsage>,
    last_usage_includes_reasoning: Option<bool>,
}

impl AgentAdapter for CodexAdapter {
    fn agent(&self) -> AgentKind {
        AgentKind::Codex
    }

    fn root_dirs(&self) -> Vec<PathBuf> {
        self.roots.clone()
    }

    fn matches_file(&self, path: &Path) -> bool {
        is_supported_codex_file(path) && path_under_any_root(path, &self.roots)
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
                if is_supported_codex_file(p) {
                    files.push(p.to_path_buf());
                }
            }
        }
        files.sort();
        files
    }

    fn is_whole_file_archive(&self, path: &Path) -> bool {
        is_jsonl_zst(path)
    }

    fn collect_session_metadata(&self) -> Vec<SessionMetaUpsert> {
        let mut by_sid: HashMap<String, (Option<String>, bool, Option<String>)> = HashMap::new();
        for home in self.codex_home_dirs() {
            if let Some(db_path) = find_latest_state_sqlite(&home)
                .or_else(|| find_latest_state_sqlite(&home.join("sqlite")))
            {
                load_codex_state_sqlite_metas(&db_path, &mut by_sid);
            }
            let idx_path = home.join("session_index.jsonl");
            if idx_path.is_file() {
                load_codex_session_index_metas(&idx_path, &mut by_sid);
            }
        }
        by_sid
            .into_iter()
            .filter_map(|(session_id, (title, _, project_name))| {
                if title.is_none() && project_name.is_none() {
                    None
                } else {
                    Some(SessionMetaUpsert {
                        agent: AgentKind::Codex,
                        session_id,
                        title,
                        project_name,
                    })
                }
            })
            .collect()
    }

    fn parse_incremental(
        &self,
        path: &Path,
        byte_offset: u64,
        prev_state_json: Option<&str>,
    ) -> Result<IncrementalParseResult> {
        let is_zst = is_jsonl_zst(path);
        let mut state: CodexParserState = if is_zst {
            CodexParserState::default()
        } else {
            prev_state_json
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default()
        };

        let source_file = path.to_string_lossy().into_owned();
        let fallback_session = codex_fallback_session(path);
        let mut events = Vec::new();

        // Fast SIMD raw-byte prefilter: Codex logs are 90%+ tool/response payloads.
        // We check full-line markers for usage/metadata/item_completed, and ONLY the first
        // 256 bytes for turn-boundary timestamps so giant tool outputs never trigger JSON parsing.
        let find_token_count = memmem::Finder::new(b"\"token_count\"");
        let find_turn_context = memmem::Finder::new(b"\"turn_context\"");
        let find_session_meta = memmem::Finder::new(b"\"session_meta\"");
        let find_token_usage_rec = memmem::Finder::new(b"\"token_usage_record\"");
        let find_item_completed = memmem::Finder::new(b"\"item_completed\"");
        let find_started_at = memmem::Finder::new(b"\"started_at_ms\"");
        let find_item_user = memmem::Finder::new(b"\"UserMessage\"");
        let find_item_agent = memmem::Finder::new(b"\"AgentMessage\"");
        let find_item_reason = memmem::Finder::new(b"\"Reasoning\"");
        let find_fc_out = memmem::Finder::new(b"\"function_call_output\"");
        let find_ctc_out = memmem::Finder::new(b"\"custom_tool_call_output\"");
        let find_user_msg = memmem::Finder::new(b"\"user_message\"");
        let find_fc = memmem::Finder::new(b"\"function_call\"");
        let find_ctc = memmem::Finder::new(b"\"custom_tool_call\"");
        let find_agent_msg = memmem::Finder::new(b"\"agent_message\"");

        let prefilter = |raw: &[u8]| -> bool {
            let head = &raw[..raw.len().min(256)];
            if find_token_count.find(head).is_some()
                || find_turn_context.find(head).is_some()
                || find_session_meta.find(head).is_some()
                || find_token_usage_rec.find(head).is_some()
                || find_fc_out.find(head).is_some()
                || find_ctc_out.find(head).is_some()
                || find_user_msg.find(head).is_some()
                || find_fc.find(head).is_some()
                || find_ctc.find(head).is_some()
                || find_agent_msg.find(head).is_some()
            {
                return true;
            }
            if find_item_completed.find(head).is_some() && find_started_at.find(raw).is_some() {
                return find_item_user.find(raw).is_some()
                    || find_item_agent.find(raw).is_some()
                    || find_item_reason.find(raw).is_some();
            }
            // Fallback in case a small event_msg has type past byte 256.
            raw.len() <= 2048
                && (find_token_count.find(raw).is_some()
                    || find_turn_context.find(raw).is_some()
                    || find_session_meta.find(raw).is_some())
        };

        let handle_line = |line_off: u64, line: &str| -> bool {
            let head_end = line.floor_char_boundary(line.len().min(256));
            let head = &line[..head_end];

            // Zero-allocation fast path for timing-only lines (never JSON-parses tool payloads).
            if head.contains("\"token_usage_record\"") {
                if let Some(ts) = extract_prefix_timestamp_ms(line) {
                    if let Some(timing) =
                        snapshot_turn_timing(state.turn_start_ms, state.first_token_ms, ts)
                    {
                        state.pending_timing = Some(timing);
                    }
                    state.first_token_ms = None;
                    state.model_end_ms = Some(ts);
                }
                return true;
            }
            if head.contains("\"item_completed\"") {
                let is_user = line.contains("\"type\":\"UserMessage\"")
                    || line.contains("\"type\": \"UserMessage\"");
                let is_model_item = !is_user
                    && (line.contains("\"type\":\"AgentMessage\"")
                        || line.contains("\"type\": \"AgentMessage\"")
                        || line.contains("\"type\":\"Reasoning\"")
                        || line.contains("\"type\": \"Reasoning\""));
                if is_user {
                    let ts = extract_json_i64_field(line, "\"completed_at_ms\"")
                        .or_else(|| extract_prefix_timestamp_ms(line));
                    if let Some(t) = ts {
                        state.turn_start_ms = Some(t);
                        state.first_token_ms = None;
                        state.model_end_ms = None;
                        state.pending_timing = None;
                    }
                } else if is_model_item {
                    if state.first_token_ms.is_none()
                        && let Some(st_ms) = extract_json_i64_field(line, "\"started_at_ms\"")
                    {
                        state.first_token_ms = Some(st_ms);
                    }
                    if let Some(end_ms) = extract_json_i64_field(line, "\"completed_at_ms\"")
                        .or_else(|| extract_prefix_timestamp_ms(line))
                    {
                        state.model_end_ms = Some(end_ms);
                    }
                }
                return true;
            }
            if head.contains("\"function_call_output\"")
                || head.contains("\"custom_tool_call_output\"")
            {
                if let Some(ts) = extract_prefix_timestamp_ms(line) {
                    // Snapshot prior turn's timing before advancing `turn_start_ms`, because
                    // Codex may emit the previous turn's `token_count` right after tool output.
                    if state.pending_timing.is_none()
                        && let Some(end_ms) = state.model_end_ms.take()
                    {
                        state.pending_timing =
                            snapshot_turn_timing(state.turn_start_ms, state.first_token_ms, end_ms);
                    }
                    state.turn_start_ms = Some(ts);
                    state.first_token_ms = None;
                    state.model_end_ms = None;
                }
                return true;
            }
            if head.contains("\"user_message\"") {
                if let Some(ts) = extract_prefix_timestamp_ms(line) {
                    state.turn_start_ms = Some(ts);
                    state.first_token_ms = None;
                    state.model_end_ms = None;
                    state.pending_timing = None;
                }
                return true;
            }
            if (head.contains("\"function_call\"")
                || head.contains("\"custom_tool_call\"")
                || head.contains("\"agent_message\""))
                && !head.contains("\"token_count\"")
            {
                if let Some(ts) = extract_prefix_timestamp_ms(line) {
                    state.model_end_ms = Some(ts);
                }
                return true;
            }

            let parsed: CodexLine = match serde_json::from_str(line) {
                Ok(v) => v,
                Err(_) => return false,
            };

            let Some(line_type) = parsed.line_type.as_deref() else {
                return true;
            };
            let Some(payload) = parsed.payload else {
                return true;
            };

            match line_type {
                "session_meta" => {
                    if let Some(id) = payload
                        .get("id")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        state.session_id = Some(id.to_owned());
                    }
                    if let Some(cwd) = payload
                        .get("cwd")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        let should_update = match state.cwd.as_deref() {
                            None => true,
                            Some(prev) => cwd.len() < prev.len(),
                        };
                        if should_update {
                            state.cwd = Some(cwd.to_owned());
                        }
                    }
                    if let Some(m) = payload
                        .get("model")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        state.current_model = Some(m.to_owned());
                    }
                }
                "turn_context" => {
                    if let Some(m) = payload
                        .get("model")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        state.current_model = Some(m.to_owned());
                    }
                    if let Some(cwd) = payload
                        .get("cwd")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        let should_update = match state.cwd.as_deref() {
                            None => true,
                            Some(prev) => cwd.len() < prev.len(),
                        };
                        if should_update {
                            state.cwd = Some(cwd.to_owned());
                        }
                    }
                }
                "event_msg" => {
                    if payload.get("type").and_then(|v| v.as_str()) != Some("token_count") {
                        return true;
                    }
                    let Some(info_val) = payload.get("info").filter(|v| !v.is_null()) else {
                        return true;
                    };
                    let info: CodexTokenCountInfo = match serde_json::from_value(info_val.clone()) {
                        Ok(v) => v,
                        Err(_) => return true,
                    };

                    let delta = match (&info.total_token_usage, &state.last_total) {
                        (Some(curr), Some(prev)) => {
                            // Codex often emits consecutive duplicate token_count events with identical totals.
                            if curr == prev {
                                return true;
                            }
                            if curr.input_tokens >= prev.input_tokens
                                && curr.output_tokens >= prev.output_tokens
                                && curr.cached_input_tokens >= prev.cached_input_tokens
                                && curr.cache_write_input_tokens >= prev.cache_write_input_tokens
                                && curr.reasoning_output_tokens >= prev.reasoning_output_tokens
                            {
                                let d = CodexTokenUsage {
                                    input_tokens: curr.input_tokens - prev.input_tokens,
                                    cached_input_tokens: curr.cached_input_tokens
                                        - prev.cached_input_tokens,
                                    cache_write_input_tokens: curr.cache_write_input_tokens
                                        - prev.cache_write_input_tokens,
                                    output_tokens: curr.output_tokens - prev.output_tokens,
                                    reasoning_output_tokens: curr.reasoning_output_tokens
                                        - prev.reasoning_output_tokens,
                                    total_tokens: curr
                                        .total_tokens
                                        .saturating_sub(prev.total_tokens),
                                };
                                state.last_total = Some(curr.clone());
                                d
                            } else {
                                // Counter reset; fall back to last_token_usage.
                                state.last_total = Some(curr.clone());
                                info.last_token_usage.unwrap_or_else(|| curr.clone())
                            }
                        }
                        (Some(curr), None) => {
                            state.last_total = Some(curr.clone());
                            info.last_token_usage.unwrap_or_else(|| curr.clone())
                        }
                        (None, _) => match info.last_token_usage {
                            Some(last) => last,
                            None => return true,
                        },
                    };

                    // Normalize Codex input semantics: `input_tokens` includes `cached_input_tokens`
                    // (and if input + output == total, it also includes cache_write_input_tokens).
                    let cache_read = delta.cached_input_tokens;
                    let cache_write_5m = delta.cache_write_input_tokens;
                    let uncached_in = if delta.total_tokens > 0
                        && delta.input_tokens.saturating_add(delta.output_tokens)
                            == delta.total_tokens
                    {
                        delta
                            .input_tokens
                            .saturating_sub(cache_read)
                            .saturating_sub(cache_write_5m)
                    } else {
                        delta.input_tokens.saturating_sub(cache_read)
                    };

                    let reasoning = delta.reasoning_output_tokens;
                    let output = if info.last_usage_includes_reasoning == Some(false) {
                        delta.output_tokens.saturating_add(reasoning)
                    } else {
                        delta.output_tokens
                    };

                    if uncached_in + cache_read + cache_write_5m + output == 0 {
                        return true;
                    }

                    let Some(ts_str) = parsed.timestamp.as_deref() else {
                        return true;
                    };
                    let Some((timestamp_ms, local_date, local_hour)) =
                        parse_rfc3339_to_local(ts_str)
                    else {
                        return true;
                    };

                    let model_raw = state
                        .current_model
                        .clone()
                        .unwrap_or_else(|| "codex-unknown".to_owned());
                    let model_normalized = normalize_model_name(&model_raw);
                    let session_id = state
                        .session_id
                        .clone()
                        .unwrap_or_else(|| fallback_session.clone());
                    let project_name = extract_project_name(state.cwd.as_deref(), None);

                    let timing = state.pending_timing.take().or_else(|| {
                        let end_ms = state.model_end_ms.unwrap_or(timestamp_ms);
                        snapshot_turn_timing(state.turn_start_ms, state.first_token_ms, end_ms)
                    });
                    state.first_token_ms = None;
                    state.model_end_ms = None;

                    state.event_seq += 1;
                    // `line_off` is ALWAYS the uncompressed byte offset in the JSONL stream,
                    // so migrating `foo.jsonl` -> `foo.jsonl.zst` produces identical dedup keys.
                    let dedup_key = format!("{session_id}:off:{line_off}");

                    events.push(ParsedEvent {
                        agent: AgentKind::Codex,
                        dedup_key,
                        session_id,
                        project_name,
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
                        ttft_ms: timing.as_ref().and_then(|t| t.ttft_ms),
                        duration_ms: timing.as_ref().and_then(|t| t.duration_ms),
                        speed_estimated: timing
                            .as_ref()
                            .map(|t| t.speed_estimated)
                            .unwrap_or(false),
                    });
                }
                _ => {}
            }

            true
        };

        let (new_offset, malformed_lines) = if is_zst {
            let (_uncompressed_bytes, malformed) =
                read_lines_zstd_prefiltered(path, prefilter, handle_line)?;
            // Record the compressed file's on-disk byte length as cursor EOF so subsequent
            // syncs skip unchanged `.jsonl.zst` archives in O(1) without decompressing.
            let disk_len = std::fs::metadata(path)?.len();
            (disk_len, malformed)
        } else {
            read_lines_incremental_prefiltered(path, byte_offset, prefilter, handle_line)?
        };

        Ok(IncrementalParseResult {
            events,
            session_metas: Vec::new(),
            new_offset,
            next_state_json: if is_zst {
                None
            } else {
                serde_json::to_string(&state).ok()
            },
            malformed_lines,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ModelPricingCacheEntry, UsageFilter};
    use crate::pricing::PricingEngine;
    use crate::storage::Storage;
    use crate::sync::sync_logs_with_adapters_lazy;
    use std::io::Write;

    fn sample_codex_jsonl_bytes() -> Vec<u8> {
        let mut out = Vec::new();
        writeln!(
            out,
            r#"{{"timestamp":"2026-12-12T18:52:11Z","type":"session_meta","payload":{{"id":"sess_codex_1","cwd":"D:\\work\\demo-video"}}}}"#
        )
        .unwrap();
        writeln!(
            out,
            r#"{{"timestamp":"2026-12-12T18:52:12Z","type":"turn_context","payload":{{"model":"gpt-6.3-astra"}}}}"#
        )
        .unwrap();
        // Large irrelevant response_item line (should be skipped by byte prefilter)
        writeln!(
            out,
            r#"{{"timestamp":"2026-12-12T18:53:00Z","type":"response_item","payload":{{"type":"message","content":"{}"}}}}"#,
            "x".repeat(4096)
        )
        .unwrap();
        // First token_count
        writeln!(
            out,
            r#"{{"timestamp":"2026-12-12T18:55:00Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":10000,"cached_input_tokens":4000,"cache_write_input_tokens":0,"output_tokens":500,"reasoning_output_tokens":100,"total_tokens":10500}},"last_token_usage":{{"input_tokens":10000,"cached_input_tokens":4000,"cache_write_input_tokens":0,"output_tokens":500,"reasoning_output_tokens":100,"total_tokens":10500}},"last_usage_includes_reasoning":true}}}}}}"#
        )
        .unwrap();
        // Exact duplicate token_count (must be skipped)
        writeln!(
            out,
            r#"{{"timestamp":"2026-12-12T18:55:01Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":10000,"cached_input_tokens":4000,"cache_write_input_tokens":0,"output_tokens":500,"reasoning_output_tokens":100,"total_tokens":10500}},"last_token_usage":{{"input_tokens":10000,"cached_input_tokens":4000,"cache_write_input_tokens":0,"output_tokens":500,"reasoning_output_tokens":100,"total_tokens":10500}},"last_usage_includes_reasoning":true}}}}}}"#
        )
        .unwrap();
        // Second distinct token_count
        writeln!(
            out,
            r#"{{"timestamp":"2026-12-12T18:57:46Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":36813,"cached_input_tokens":19104,"cache_write_input_tokens":0,"output_tokens":796,"reasoning_output_tokens":100,"total_tokens":37609}},"last_token_usage":{{"input_tokens":26813,"cached_input_tokens":15104,"cache_write_input_tokens":0,"output_tokens":296,"reasoning_output_tokens":0,"total_tokens":27109}},"last_usage_includes_reasoning":true}}}}}}"#
        )
        .unwrap();
        out
    }

    #[test]
    fn tracks_turn_context_model_dedups_totals_and_subtracts_cached_input() {
        let tmp =
            std::env::temp_dir().join(format!("toktally_codex_test_{}.jsonl", std::process::id()));
        std::fs::write(&tmp, sample_codex_jsonl_bytes()).unwrap();

        let adapter = CodexAdapter::with_roots(vec![]);
        let res = adapter.parse_incremental(&tmp, 0, None).unwrap();
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(res.malformed_lines, 0);
        assert_eq!(res.events.len(), 2);

        // Event 1: 10000 input - 4000 cached = 6000 uncached; total = 6000 + 4000 + 500 = 10500
        assert_eq!(res.events[0].model_normalized, "gpt-6.3-astra");
        assert_eq!(res.events[0].uncached_input_tokens, 6000);
        assert_eq!(res.events[0].cache_read_tokens, 4000);
        assert_eq!(res.events[0].output_tokens, 500);
        assert_eq!(res.events[0].total_tokens(), 10500);
        assert_eq!(res.events[0].project_name.as_deref(), Some("demo-video"));

        // Event 2: delta 26813 input - 15104 cached = 11709 uncached; output 296; total = 27109
        assert_eq!(res.events[1].uncached_input_tokens, 11709);
        assert_eq!(res.events[1].cache_read_tokens, 15104);
        assert_eq!(res.events[1].output_tokens, 296);
        assert_eq!(res.events[1].total_tokens(), 27109);
    }

    #[test]
    fn zstd_archive_matches_plain_dedup_keys_skips_on_resync_and_preserves_historical_cost() {
        let dir =
            std::env::temp_dir().join(format!("toktally_codex_zst_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let raw = sample_codex_jsonl_bytes();
        let jsonl_path = dir.join("rollout-2026-12-12-abc.jsonl");
        std::fs::write(&jsonl_path, &raw).unwrap();

        let mut storage = Storage::open_in_memory().unwrap();
        storage
            .replace_pricing_cache(&[ModelPricingCacheEntry {
                model_key: "openai/gpt-6.3-astra".to_owned(),
                provider_id: "openai".to_owned(),
                model_id: "gpt-6.3-astra".to_owned(),
                display_name: "GPT-6.3 Astra".to_owned(),
                input_per_m: 10.0,
                output_per_m: 20.0,
                cache_read_per_m: Some(1.0),
                cache_write_per_m: None,
                release_date: Some("2026-12-11".to_owned()),
                synced_at_ms: 1,
            }])
            .unwrap();

        let adapters: Vec<Box<dyn AgentAdapter>> =
            vec![Box::new(CodexAdapter::with_roots(vec![dir.clone()]))];

        // 1. Sync plain .jsonl first at $10/$20 pricing.
        let r1 = sync_logs_with_adapters_lazy(&mut storage, &adapters, PricingEngine::from_storage)
            .unwrap();
        assert_eq!(r1.codex.files_discovered, 1);
        assert_eq!(r1.codex.files_parsed, 1);
        let kpi1 = storage.query_kpi(&UsageFilter::default()).unwrap();
        assert_eq!(kpi1.requests, 2);
        assert_eq!(kpi1.total_tokens, 37609);

        // 2. Now update models.dev pricing to $99/$199, compress .jsonl -> .jsonl.zst, and remove .jsonl.
        storage
            .replace_pricing_cache(&[ModelPricingCacheEntry {
                model_key: "openai/gpt-6.3-astra".to_owned(),
                provider_id: "openai".to_owned(),
                model_id: "gpt-6.3-astra".to_owned(),
                display_name: "GPT-6.3 Astra".to_owned(),
                input_per_m: 99.0,
                output_per_m: 199.0,
                cache_read_per_m: Some(9.0),
                cache_write_per_m: None,
                release_date: Some("2026-12-11".to_owned()),
                synced_at_ms: 2,
            }])
            .unwrap();

        let zst_path = dir.join("rollout-2026-12-12-abc.jsonl.zst");
        let compressed = zstd::stream::encode_all(raw.as_slice(), 3).unwrap();
        std::fs::write(&zst_path, &compressed).unwrap();
        std::fs::remove_file(&jsonl_path).unwrap();

        // 3. Re-sync: .jsonl.zst should parse cleanly, deduplicate without double-counting,
        // preserve original historical cost snapshot, and prune stale .jsonl cursor.
        let r2 = sync_logs_with_adapters_lazy(&mut storage, &adapters, PricingEngine::from_storage)
            .unwrap();
        assert_eq!(r2.codex.files_discovered, 1);
        assert_eq!(r2.codex.files_parsed, 1);
        let kpi2 = storage.query_kpi(&UsageFilter::default()).unwrap();
        assert_eq!(kpi2.requests, 2);
        assert_eq!(kpi2.total_tokens, kpi1.total_tokens);
        assert!((kpi2.total_cost_usd - kpi1.total_cost_usd).abs() < 1e-9);

        // Stale .jsonl cursor pruned, only 1 cursor remains for Codex.
        let diag = storage
            .query_agent_diagnostics(&[(AgentKind::Codex, vec![])])
            .unwrap();
        assert_eq!(diag[0].files_indexed, 1);

        // 4. Subsequent sync skips unchanged .jsonl.zst in O(1) with 0 files parsed.
        let r3 = sync_logs_with_adapters_lazy(&mut storage, &adapters, PricingEngine::from_storage)
            .unwrap();
        assert_eq!(r3.codex.files_discovered, 1);
        assert_eq!(r3.codex.files_parsed, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_codex_ttft_and_excludes_local_tool_execution_time() {
        let tmp = std::env::temp_dir().join(format!(
            "toktally_codex_timing_test_{}.jsonl",
            std::process::id()
        ));
        let mut f = std::fs::File::create(&tmp).unwrap();
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-12T18:52:11.967Z","type":"session_meta","payload":{{"id":"sess_t","cwd":"D:\\code"}}}}"#
        ).unwrap();
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-12T18:52:13.029Z","type":"turn_context","payload":{{"model":"gpt-6.3-astra"}}}}"#
        ).unwrap();
        // Turn 1: UserMessage completed at 18:52:13.065 (1797101533065), AgentMessage started at 18:52:15.220 (1797101535220) => TTFT=2155ms.
        // Model finishes at token_usage_record 18:52:18.382 (1797101538382) => stream=3162ms.
        // Then 2s local tool runs before custom_tool_call_output (20.349) and delayed token_count (20.359)!
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-12T18:52:13.065Z","type":"event_msg","payload":{{"type":"item_completed","started_at_ms":1797101533065,"completed_at_ms":1797101533065,"item":{{"type":"UserMessage","id":"u1"}}}}}}"#
        ).unwrap();
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-12T18:52:16.233Z","type":"event_msg","payload":{{"type":"item_completed","started_at_ms":1797101535220,"completed_at_ms":1797101536233,"item":{{"type":"AgentMessage","id":"a1"}}}}}}"#
        ).unwrap();
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-12T18:52:18.382Z","type":"token_usage_record","payload":{{"model":"gpt-6.3-astra"}}}}"#
        ).unwrap();
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-12T18:52:20.334Z","type":"event_msg","payload":{{"type":"item_completed","started_at_ms":1797101538348,"completed_at_ms":1797101540334,"item":{{"type":"Extension","id":"e1"}}}}}}"#
        ).unwrap();
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-12T18:52:20.349Z","type":"response_item","payload":{{"type":"custom_tool_call_output","output":"ok"}}}}"#
        ).unwrap();
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-12T18:52:20.359Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":1000,"cached_input_tokens":0,"output_tokens":136,"reasoning_output_tokens":0,"total_tokens":1136}}}}}}}}"#
        ).unwrap();
        // Turn 2: no AgentMessage/Reasoning -> coarse E2E from 20.349 to 25.163 = 4814ms.
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-12T18:52:25.163Z","type":"token_usage_record","payload":{{"model":"gpt-6.3-astra"}}}}"#
        ).unwrap();
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-12T18:52:26.995Z","type":"response_item","payload":{{"type":"custom_tool_call_output","output":"ok2"}}}}"#
        ).unwrap();
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-12T18:52:27.005Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":2000,"cached_input_tokens":0,"output_tokens":386,"reasoning_output_tokens":0,"total_tokens":2386}}}}}}}}"#
        ).unwrap();
        drop(f);

        let adapter = CodexAdapter::with_roots(vec![]);
        let res = adapter.parse_incremental(&tmp, 0, None).unwrap();
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(res.events.len(), 2);
        assert_eq!(res.events[0].ttft_ms, Some(2155));
        assert_eq!(res.events[0].duration_ms, Some(3162));
        assert!(!res.events[0].speed_estimated);

        assert_eq!(res.events[1].ttft_ms, None);
        assert_eq!(res.events[1].duration_ms, Some(4814));
        assert!(res.events[1].speed_estimated);
    }

    #[test]
    fn collects_codex_session_titles_from_state_sqlite_and_session_index() {
        let base = std::env::temp_dir().join(format!("toktally_codex_meta_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let sessions_dir = base.join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();

        // Create a mock state_5.sqlite with threads table (name + title + cwd).
        let db_path = base.join("state_5.sqlite");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE threads (id TEXT PRIMARY KEY, name TEXT, title TEXT, cwd TEXT);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO threads (id, name, title, cwd) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![
                    "sess-curated",
                    "实现视频导出队列",
                    "很长的原始第一句输入\n带换行",
                    r"\\?\D:\work\demo-video"
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO threads (id, name, title, cwd) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![
                    "sess-fallback",
                    Option::<String>::None,
                    "给文档列表添加预览功能\r\n  支持对比查看",
                    r"\\?\D:\work\python\docs-rag"
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO threads (id, name, title, cwd) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![
                    "sess-upgraded",
                    Option::<String>::None,
                    "原始较长的提问文本",
                    r"D:\work\rust\TokTally"
                ],
            )
            .unwrap();
        }

        // Create session_index.jsonl that upgrades `sess-upgraded` and adds `sess-idx-only`.
        let idx_path = base.join("session_index.jsonl");
        fs::write(
            &idx_path,
            concat!(
                "{\"id\":\"sess-upgraded\",\"thread_name\":\"精简摘要标题\"}\n",
                "{\"id\":\"sess-idx-only\",\"thread_name\":\"仅在索引中的会话\"}\n"
            ),
        )
        .unwrap();

        let adapter = CodexAdapter::with_roots(vec![sessions_dir]);
        let metas = adapter.collect_session_metadata();
        let _ = fs::remove_dir_all(&base);

        let map: HashMap<String, SessionMetaUpsert> = metas
            .into_iter()
            .map(|m| (m.session_id.clone(), m))
            .collect();

        let m1 = map.get("sess-curated").expect("curated thread");
        assert_eq!(m1.title.as_deref(), Some("实现视频导出队列"));
        assert_eq!(m1.project_name.as_deref(), Some("demo-video"));

        let m2 = map.get("sess-fallback").expect("fallback thread");
        assert_eq!(
            m2.title.as_deref(),
            Some("给文档列表添加预览功能 支持对比查看")
        );
        assert_eq!(m2.project_name.as_deref(), Some("docs-rag"));

        let m3 = map.get("sess-upgraded").expect("index-upgraded thread");
        assert_eq!(m3.title.as_deref(), Some("精简摘要标题"));
        assert_eq!(m3.project_name.as_deref(), Some("TokTally"));

        let m4 = map.get("sess-idx-only").expect("index-only thread");
        assert_eq!(m4.title.as_deref(), Some("仅在索引中的会话"));
        assert_eq!(m4.project_name, None);
    }

    #[test]
    fn session_index_later_rename_overwrites_earlier_title() {
        let base =
            std::env::temp_dir().join(format!("toktally_codex_idx_rename_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let sessions_dir = base.join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();

        fs::write(
            base.join("session_index.jsonl"),
            concat!(
                "{\"id\":\"sess-r\",\"thread_name\":\"最初的标题\"}\n",
                "{\"id\":\"sess-r\",\"thread_name\":\"重命名后的最新标题\"}\n"
            ),
        )
        .unwrap();

        let adapter = CodexAdapter::with_roots(vec![sessions_dir]);
        let metas = adapter.collect_session_metadata();
        let _ = fs::remove_dir_all(&base);

        let found = metas
            .into_iter()
            .find(|m| m.session_id == "sess-r")
            .expect("renamed session must be present");
        assert_eq!(found.title.as_deref(), Some("重命名后的最新标题"));
    }

    #[test]
    fn incomplete_trailing_line_does_not_advance_cursor() {
        let fp = std::env::temp_dir().join(format!(
            "toktally_codex_partial_{}.jsonl",
            std::process::id()
        ));
        let line1 = "{\"timestamp\":\"2026-12-16T10:00:00.000Z\",\"type\":\"session_meta\",\"payload\":{\"id\":\"sess-p\",\"cwd\":\"D:\\\\work\\\\TokTally\"}}\n";
        let line2 = "{\"timestamp\":\"2026-12-16T10:00:01.000Z\",\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6.3-astra\"}}\n";
        let line3_prefix = "{\"timestamp\":\"2026-12-16T10:00:05.000Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":500,";
        let line3_suffix = "\"cached_input_tokens\":100,\"output_tokens\":200,\"reasoning_output_tokens\":0,\"total_tokens\":700}}}}\n";

        fs::write(&fp, format!("{line1}{line2}{line3_prefix}")).unwrap();

        let adapter = CodexAdapter::with_roots(vec![]);
        let res1 = adapter.parse_incremental(&fp, 0, None).unwrap();
        assert_eq!(res1.events.len(), 0);
        // Cursor MUST stop right at the end of line2, NOT past the partial line3_prefix!
        let expected_offset = (line1.len() + line2.len()) as u64;
        assert_eq!(res1.new_offset, expected_offset);

        // Complete the trailing line and parse incrementally from res1.new_offset.
        let mut f = fs::OpenOptions::new().append(true).open(&fp).unwrap();
        f.write_all(line3_suffix.as_bytes()).unwrap();
        drop(f);

        let res2 = adapter
            .parse_incremental(&fp, res1.new_offset, res1.next_state_json.as_deref())
            .unwrap();
        let _ = fs::remove_file(&fp);

        assert_eq!(res2.events.len(), 1);
        assert_eq!(res2.events[0].output_tokens, 200);
        assert_eq!(res2.events[0].uncached_input_tokens, 400);
    }

    #[test]
    fn resolves_codex_home_env_override() {
        let home = PathBuf::from(r"C:\Users\Demo");
        let custom = std::ffi::OsStr::new(r"D:\custom-codex");
        assert_eq!(
            resolve_codex_roots(Some(custom), Some(&home)),
            vec![
                PathBuf::from(r"D:\custom-codex").join("sessions"),
                PathBuf::from(r"D:\custom-codex").join("archived_sessions"),
            ]
        );
        assert_eq!(
            resolve_codex_roots(None, Some(&home)),
            vec![
                home.join(".codex").join("sessions"),
                home.join(".codex").join("archived_sessions"),
            ]
        );
    }
}
