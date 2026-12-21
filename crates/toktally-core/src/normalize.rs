use std::path::Path;

use chrono::{DateTime, Local, Timelike};

const PROVIDER_PREFIXES: &[&str] = &[
    "anthropic/",
    "openai/",
    "google/",
    "vertex/",
    "google-vertex/",
    "bedrock/",
    "amazon-bedrock/",
    "openrouter/",
    "models/",
    "publishers/google/models/",
    "publishers/anthropic/models/",
];

const VARIANT_SUFFIXES: &[&str] = &[
    "-tiered-xhigh",
    "-tiered-high",
    "-tiered-medium",
    "-tiered-low",
    "-xhigh",
    "-high",
    "-medium",
    "-low",
    "-max",
    "-minimal",
    "-thinking",
    "-reasoning",
    ":latest",
    ":free",
];

/// Normalizes a raw model ID for display and grouping:
/// - trims whitespace and lowercases ASCII
/// - strips common provider prefixes (`anthropic/`, `openai/`, `google/`, etc.)
/// - strips trailing 8-digit release date stamps (`-20251101` or `@20251101`)
/// - preserves effort/tier suffixes (`-xhigh`, `-high`) so charts still distinguish them.
pub fn normalize_model_name(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    for prefix in PROVIDER_PREFIXES {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_owned();
            break;
        }
    }
    s = strip_date_suffix(&s);
    s
}

/// Strips a trailing `-YYYYMMDD` or `@YYYYMMDD` date stamp if present.
pub fn strip_date_suffix(s: &str) -> String {
    if s.len() > 9 {
        let bytes = s.as_bytes();
        let sep_idx = s.len() - 9;
        let sep = bytes[sep_idx];
        if (sep == b'-' || sep == b'@')
            && bytes[sep_idx + 1..].iter().all(|b| b.is_ascii_digit())
            && (&s[sep_idx + 1..sep_idx + 3] == "20")
        {
            return s[..sep_idx].to_owned();
        }
    }
    s.to_owned()
}

/// Strips effort / tier suffixes (e.g. `gemini-4-neon-xhigh` -> `gemini-4-neon`)
/// used as a fallback lookup against `models.dev`.
pub fn strip_variant_suffix(s: &str) -> Option<String> {
    let lower = s.trim().to_ascii_lowercase();
    for suffix in VARIANT_SUFFIXES {
        if let Some(base) = lower.strip_suffix(suffix)
            && !base.is_empty()
        {
            return Some(base.to_owned());
        }
    }
    None
}

/// Generates candidate lookup keys in priority order for matching against `models.dev`.
pub fn pricing_lookup_candidates(model_normalized: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |cand: String| {
        if !cand.is_empty() && !out.contains(&cand) {
            out.push(cand);
        }
    };

    let base = model_normalized.trim().to_ascii_lowercase();
    push_unique(base.clone());

    let no_date = strip_date_suffix(&base);
    push_unique(no_date.clone());

    // Dot <-> dash version variants (e.g. claude-opus-4-5 <-> claude-opus-4.5)
    push_unique(swap_version_dots_to_dashes(&no_date));
    push_unique(swap_version_dashes_to_dots(&no_date));

    if let Some(stripped) = strip_variant_suffix(&no_date) {
        push_unique(stripped.clone());
        let stripped_no_date = strip_date_suffix(&stripped);
        push_unique(stripped_no_date.clone());
        push_unique(swap_version_dots_to_dashes(&stripped_no_date));
        push_unique(swap_version_dashes_to_dots(&stripped_no_date));
        // Handle double suffixes such as `-preview-04-2026-high`
        if let Some(stripped2) = strip_variant_suffix(&stripped_no_date) {
            push_unique(stripped2);
        }
    }

    out
}

fn swap_version_dots_to_dashes(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    for (i, ch) in s.char_indices() {
        if ch == '.'
            && i > 0
            && i + 1 < bytes.len()
            && bytes[i - 1].is_ascii_digit()
            && bytes[i + 1].is_ascii_digit()
        {
            out.push('-');
        } else {
            out.push(ch);
        }
    }
    out
}

fn swap_version_dashes_to_dots(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    for (i, ch) in s.char_indices() {
        if ch == '-'
            && i > 0
            && i + 1 < bytes.len()
            && bytes[i - 1].is_ascii_digit()
            && bytes[i + 1].is_ascii_digit()
            // Avoid turning `2025-11` dates into dots
            && !(i >= 4 && bytes[i - 4..i].iter().all(|b| b.is_ascii_digit()))
        {
            out.push('.');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Parses an RFC3339 timestamp string into `(utc_millis, local_YYYY_MM_DD, local_hour)`.
pub fn parse_rfc3339_to_local(ts: &str) -> Option<(i64, String, u8)> {
    let dt = DateTime::parse_from_rfc3339(ts.trim()).ok()?;
    let utc_ms = dt.timestamp_millis();
    let local = dt.with_timezone(&Local);
    let local_date = local.format("%Y-%m-%d").to_string();
    let local_hour = local.hour() as u8;
    Some((utc_ms, local_date, local_hour))
}

/// Encodes a filesystem path the same way Claude Code encodes `~/.claude/projects/<slug>`
/// (replacing `:`, `\`, `/`, `.`, spaces, etc. with `-`).
pub fn claude_slugify_path(path: &str) -> String {
    path.trim_end_matches(['\\', '/'])
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn last_path_segment(path: &str) -> Option<String> {
    let cleaned = path.trim().trim_end_matches(['\\', '/']);
    if cleaned.is_empty() {
        return None;
    }
    cleaned
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| Some(cleaned.to_owned()))
}

/// Extracts a concise human-readable project name from a working directory path
/// or Claude's encoded directory slug (e.g. `D--code-rust-TokTally` -> `TokTally`).
/// When both `cwd` and `claude_project_slug` are provided, walks ancestors of `cwd`
/// to match the workspace root encoded in `claude_project_slug` so navigating into
/// subdirectories like `web/` or `src/` never replaces the real repository name.
pub fn extract_project_name(
    cwd: Option<&str>,
    claude_project_slug: Option<&str>,
) -> Option<String> {
    let cwd_clean = cwd.map(str::trim).filter(|s| !s.is_empty());
    let slug_clean = claude_project_slug.map(str::trim).filter(|s| !s.is_empty());

    if let (Some(c), Some(slug)) = (cwd_clean, slug_clean) {
        let mut cur = c.trim_end_matches(['\\', '/']);
        loop {
            if claude_slugify_path(cur).eq_ignore_ascii_case(slug) {
                return last_path_segment(cur);
            }
            match cur.rfind(['\\', '/']) {
                Some(idx) if idx > 0 => cur = &cur[..idx],
                _ => break,
            }
        }
    }

    if let Some(c) = cwd_clean {
        return last_path_segment(c);
    }
    if let Some(slug) = slug_clean {
        // Claude encodes `D:\code\rust\TokTally` as `D--code-rust-TokTally`.
        if let Some(pos) = slug.find("--") {
            let tail = &slug[pos + 2..];
            if !tail.is_empty() {
                return Some(tail.to_owned());
            }
        }
        return Some(slug.to_owned());
    }
    None
}

/// Decodes a `file:///...` URI (e.g. `file:///d%3A/code/rust/TokTally`) and extracts
/// its trailing directory/project name.
pub fn extract_project_from_file_uri(uri: &str) -> Option<String> {
    let trimmed = uri.trim();
    let rest = trimmed
        .strip_prefix("file:///")
        .or_else(|| trimmed.strip_prefix("file://"))
        .unwrap_or(trimmed);
    let decoded = percent_decode_utf8(rest);
    extract_project_name(Some(&decoded), None)
}

fn percent_decode_utf8(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Normalizes a session title into a compact single-line string (up to ~80 chars).
pub fn clean_session_title(raw: &str) -> Option<String> {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut chars = trimmed.chars();
    let out: String = chars.by_ref().take(80).collect();
    if chars.next().is_some() {
        Some(format!("{out}…"))
    } else {
        Some(out)
    }
}

/// Returns a displayable file stem or path basename.
pub fn path_stem(path: &Path) -> Option<String> {
    path.file_stem().and_then(|s| s.to_str()).map(str::to_owned)
}

/// Infers a clean canonical vendor display name from a normalized model identifier.
/// Returns `None` when the model name does not match a known vendor prefix so callers can
/// fall back to cached `models.dev` provider metadata or `"其他"`.
pub fn infer_model_vendor(model_normalized: &str) -> Option<&'static str> {
    let m = model_normalized.trim().to_ascii_lowercase();
    if m.is_empty() {
        return None;
    }

    if let Some((prefix, _)) = m.split_once('/')
        && let Some(v) = vendor_display_from_provider_id(prefix)
    {
        return Some(v);
    }

    let is_openai_o = |s: &str| -> bool {
        let bytes = s.as_bytes();
        if bytes.len() < 2 || bytes[0] != b'o' || !matches!(bytes[1], b'1' | b'3' | b'4') {
            return false;
        }
        bytes.len() == 2 || matches!(bytes[2], b'-' | b'.' | b'_')
    };

    if m.starts_with("gpt-")
        || m.starts_with("gpt4")
        || m.starts_with("gpt5")
        || m.starts_with("gpt6")
        || m.starts_with("chatgpt-")
        || m.starts_with("codex-")
        || m == "codex"
        || is_openai_o(&m)
        || m.starts_with("dall-e")
        || m.starts_with("whisper")
        || m.starts_with("text-embedding-")
    {
        return Some("OpenAI");
    }
    if m.starts_with("claude-") || m == "claude" {
        return Some("Anthropic");
    }
    if m.starts_with("gemini-") || m.starts_with("gemma-") || m.starts_with("palm-") {
        return Some("Google");
    }
    if m.starts_with("deepseek-") || m == "deepseek" {
        return Some("DeepSeek");
    }
    if m.starts_with("glm-") || m.starts_with("chatglm") || m.starts_with("codegeex") {
        return Some("Zhipu");
    }
    if m.starts_with("qwen") || m.starts_with("qwq") {
        return Some("Alibaba");
    }
    if m.starts_with("minimax-") || m.starts_with("abab") {
        return Some("MiniMax");
    }
    if m.starts_with("kimi-") || m.starts_with("moonshot-") {
        return Some("Moonshot");
    }
    if m.starts_with("grok-") || m == "grok" {
        return Some("xAI");
    }
    if m.starts_with("mistral")
        || m.starts_with("mixtral")
        || m.starts_with("codestral")
        || m.starts_with("devstral")
        || m.starts_with("pixtral")
        || m.starts_with("ministral")
    {
        return Some("Mistral");
    }
    if m.starts_with("llama") || m.starts_with("meta-llama") {
        return Some("Meta");
    }
    if m.starts_with("doubao") || m.starts_with("seed-") {
        return Some("ByteDance");
    }
    if m.starts_with("step-") {
        return Some("StepFun");
    }
    if m.starts_with("command-") {
        return Some("Cohere");
    }
    if m.starts_with("yi-") {
        return Some("01.AI");
    }
    None
}

/// Maps a first-party `models.dev` `provider_id` to a clean display vendor name.
/// Multi-vendor aggregators (e.g. `openrouter`, `vercel`, `bedrock`) return `None`.
pub fn vendor_display_from_provider_id(provider_id: &str) -> Option<&'static str> {
    match provider_id.trim().to_ascii_lowercase().as_str() {
        "openai" => Some("OpenAI"),
        "anthropic" => Some("Anthropic"),
        "google" | "google-vertex" => Some("Google"),
        "deepseek" => Some("DeepSeek"),
        "zhipuai" | "zhipu" | "zai" | "z-ai" => Some("Zhipu"),
        "alibaba" | "alibaba-cn" | "dashscope" | "qwen" => Some("Alibaba"),
        "minimax" | "minimax-cn" => Some("MiniMax"),
        "moonshotai" | "moonshotai-cn" | "moonshot" => Some("Moonshot"),
        "xai" => Some("xAI"),
        "mistral" => Some("Mistral"),
        "meta" => Some("Meta"),
        "cohere" => Some("Cohere"),
        "stepfun" => Some("StepFun"),
        "bytedance" | "volcengine" => Some("ByteDance"),
        "01ai" | "lingyiwanwu" => Some("01.AI"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_models_and_generates_fallback_candidates() {
        assert_eq!(
            normalize_model_name("anthropic/claude-opus-4-5-20251101"),
            "claude-opus-4-5"
        );
        assert_eq!(normalize_model_name("MiniMax-M2.1"), "minimax-m2.1");
        assert_eq!(
            normalize_model_name("gemini-4-neon-xhigh"),
            "gemini-4-neon-xhigh"
        );

        let cands = pricing_lookup_candidates("gemini-4-neon-xhigh");
        assert!(cands.contains(&"gemini-4-neon-xhigh".to_owned()));
        assert!(cands.contains(&"gemini-4-neon".to_owned()));

        let cands2 = pricing_lookup_candidates("gemini-4-hydrogen-tiered-high");
        assert!(cands2.contains(&"gemini-4-hydrogen".to_owned()));

        let cands3 = pricing_lookup_candidates("claude-opus-4-5");
        assert!(cands3.contains(&"claude-opus-4.5".to_owned()));
    }

    #[test]
    fn extracts_project_name_cleanly() {
        assert_eq!(
            extract_project_name(Some(r"D:\work\demo-video"), None).as_deref(),
            Some("demo-video")
        );
        assert_eq!(
            extract_project_name(None, Some("D--work-rust-acme-service")).as_deref(),
            Some("work-rust-acme-service")
        );
        // Subdirectory `web` or `crates/server/src` must resolve back to the slug root `acme-service`.
        assert_eq!(
            extract_project_name(
                Some(r"D:\work\rust\acme-service\web"),
                Some("D--work-rust-acme-service")
            )
            .as_deref(),
            Some("acme-service")
        );
        assert_eq!(
            extract_project_name(
                Some(r"D:\work\rust\acme-service\crates\server\src"),
                Some("D--work-rust-acme-service")
            )
            .as_deref(),
            Some("acme-service")
        );
        assert_eq!(
            extract_project_from_file_uri("file:///d%3A/work/rust/TokTally").as_deref(),
            Some("TokTally")
        );
    }

    #[test]
    fn infers_model_vendor_from_name_and_provider_id() {
        assert_eq!(infer_model_vendor("gpt-5.6-sol"), Some("OpenAI"));
        assert_eq!(infer_model_vendor("codex-auto-review"), Some("OpenAI"));
        assert_eq!(infer_model_vendor("o3-mini"), Some("OpenAI"));
        assert_eq!(infer_model_vendor("claude-opus-5-5"), Some("Anthropic"));
        assert_eq!(infer_model_vendor("gemini-4-neon-xhigh"), Some("Google"));
        assert_eq!(infer_model_vendor("deepseek-r1"), Some("DeepSeek"));
        assert_eq!(infer_model_vendor("glm-4.5"), Some("Zhipu"));
        assert_eq!(infer_model_vendor("qwen3-coder"), Some("Alibaba"));
        assert_eq!(infer_model_vendor("minimax-m2.1"), Some("MiniMax"));
        assert_eq!(infer_model_vendor("kimi-k2"), Some("Moonshot"));
        assert_eq!(infer_model_vendor("custom-internal-model"), None);
        assert_eq!(
            vendor_display_from_provider_id("anthropic"),
            Some("Anthropic")
        );
        assert_eq!(vendor_display_from_provider_id("openrouter"), None);
    }
}
