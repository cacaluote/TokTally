pub mod agy;
pub mod claude;
pub mod codex;

use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use directories::BaseDirs;

use crate::error::Result;
use crate::model::{AgentKind, ParsedEvent, SessionMetaUpsert};

const LARGE_LINE_SHRINK_THRESHOLD: usize = 256 * 1024;
const DEFAULT_LINE_CAP: usize = 8 * 1024;

#[derive(Debug, Default)]
pub struct IncrementalParseResult {
    pub events: Vec<ParsedEvent>,
    pub session_metas: Vec<SessionMetaUpsert>,
    pub new_offset: u64,
    pub next_state_json: Option<String>,
    pub malformed_lines: usize,
}

pub trait AgentAdapter: Send + Sync {
    fn agent(&self) -> AgentKind;
    fn root_dirs(&self) -> Vec<PathBuf>;
    fn discover_files(&self) -> Vec<PathBuf>;
    /// Returns `true` if `path` is a supported log file located under this adapter's root dirs.
    fn matches_file(&self, path: &Path) -> bool;
    /// Returns `true` when `path` is a compressed archive that cannot be seeked by
    /// raw disk byte offsets and must be streamed from offset 0 whenever modified.
    fn is_whole_file_archive(&self, _path: &Path) -> bool {
        false
    }
    fn parse_incremental(
        &self,
        path: &Path,
        byte_offset: u64,
        prev_state_json: Option<&str>,
    ) -> Result<IncrementalParseResult>;
    /// Optional fast metadata sweep for agents storing session titles/projects in
    /// sidecar index files or SQLite databases (e.g. Codex `state_*.sqlite` + `session_index.jsonl`).
    fn collect_session_metadata(&self) -> Vec<SessionMetaUpsert> {
        Vec::new()
    }
}

pub fn home_dir() -> Option<PathBuf> {
    BaseDirs::new().map(|b| b.home_dir().to_path_buf())
}

/// Checks whether `path` resides under any directory in `roots`, normalizing Windows
/// verbatim `\\?\` prefixes, slash separators, and ASCII drive-letter casing.
pub fn path_under_any_root(path: &Path, roots: &[PathBuf]) -> bool {
    let norm = |p: &Path| -> String {
        let s = p.to_string_lossy();
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
        let unified = stripped.replace('/', "\\");
        let trimmed = unified.trim_end_matches('\\');
        if cfg!(windows) {
            trimmed.to_ascii_lowercase()
        } else {
            trimmed.to_owned()
        }
    };
    let target = norm(path);
    roots.iter().any(|r| {
        let base = norm(r);
        !base.is_empty()
            && target.starts_with(&base)
            && target
                .as_bytes()
                .get(base.len())
                .is_none_or(|&b| b == b'\\')
    })
}

pub fn default_adapters() -> Vec<Box<dyn AgentAdapter>> {
    vec![
        Box::new(claude::ClaudeAdapter::default()),
        Box::new(codex::CodexAdapter::default()),
        Box::new(agy::AgyAdapter::default()),
    ]
}

/// Core streaming JSONL line reader with an optional raw-byte prefilter.
/// - `offset` tracks uncompressed byte offsets from `start_offset`.
/// - When `allow_eof_without_newline` is `false` (live uncompressed files), a trailing
///   incomplete line without `\n` is deferred to the next sync unless `on_line` accepts it.
/// - When `allow_eof_without_newline` is `true` (complete compressed archive streams),
///   the final line at EOF is processed even if the archive omitted a trailing `\n`.
fn stream_lines_prefiltered<R: BufRead>(
    reader: &mut R,
    start_offset: u64,
    allow_eof_without_newline: bool,
    mut should_parse: impl FnMut(&[u8]) -> bool,
    mut on_line: impl FnMut(u64, &str) -> bool,
) -> Result<(u64, usize)> {
    let mut offset = start_offset;
    let mut malformed_lines = 0usize;
    let mut buf = Vec::with_capacity(DEFAULT_LINE_CAP);

    loop {
        if buf.capacity() > LARGE_LINE_SHRINK_THRESHOLD {
            buf = Vec::with_capacity(DEFAULT_LINE_CAP);
        } else {
            buf.clear();
        }
        let bytes_read = reader.read_until(b'\n', &mut buf)?;
        if bytes_read == 0 {
            break;
        }

        let has_newline = buf.ends_with(b"\n");
        let line_start = offset;

        // Live uncompressed files: never parse or advance past a trailing partial line without `\n`.
        if !has_newline && !allow_eof_without_newline {
            break;
        }

        if !should_parse(&buf) {
            offset += bytes_read as u64;
            continue;
        }

        let line_str = match std::str::from_utf8(&buf) {
            Ok(s) => s,
            Err(_) => {
                offset += bytes_read as u64;
                malformed_lines += 1;
                continue;
            }
        };

        let trimmed = line_str.trim();
        if trimmed.is_empty() {
            offset += bytes_read as u64;
            continue;
        }

        let parsed_ok = on_line(line_start, trimmed);
        offset += bytes_read as u64;
        if !parsed_ok {
            malformed_lines += 1;
        }
    }

    Ok((offset, malformed_lines))
}

/// Streams JSONL lines starting at `start_offset`.
/// - Complete `\n`-terminated lines always advance `offset`.
/// - A trailing line without `\n` is only consumed if it is valid JSON (so a
///   partially-written trailing line in a live session is deferred to the next sync).
pub fn read_lines_incremental(
    path: &Path,
    start_offset: u64,
    on_line: impl FnMut(u64, &str) -> bool,
) -> Result<(u64, usize)> {
    read_lines_incremental_prefiltered(path, start_offset, |_| true, on_line)
}

/// Streams JSONL lines starting at `start_offset`, skipping UTF-8 validation and JSON parsing
/// on lines rejected by `should_parse`.
pub fn read_lines_incremental_prefiltered(
    path: &Path,
    start_offset: u64,
    should_parse: impl FnMut(&[u8]) -> bool,
    on_line: impl FnMut(u64, &str) -> bool,
) -> Result<(u64, usize)> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start_offset))?;
    let mut reader = BufReader::with_capacity(128 * 1024, file);
    stream_lines_prefiltered(&mut reader, start_offset, false, should_parse, on_line)
}

/// Streams a zstd-compressed JSONL archive (`.jsonl.zst`, supporting multi-frame zstd)
/// from uncompressed byte offset 0 without buffering the whole decompressed file in memory.
/// Returns `(uncompressed_bytes_read, malformed_lines)`.
pub fn read_lines_zstd_prefiltered(
    path: &Path,
    should_parse: impl FnMut(&[u8]) -> bool,
    on_line: impl FnMut(u64, &str) -> bool,
) -> Result<(u64, usize)> {
    let file = File::open(path)?;
    let decoder = zstd::stream::read::Decoder::new(file)?;
    let mut reader = BufReader::with_capacity(128 * 1024, decoder);
    stream_lines_prefiltered(&mut reader, 0, true, should_parse, on_line)
}
