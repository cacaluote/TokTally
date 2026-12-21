//! Lightweight GitHub Releases update checker for TokTally.
//!
//! Only runs when the user explicitly clicks「检查更新」in Settings — never phones home
//! automatically in the background.

use std::cmp::Ordering;
use std::time::Duration;

use serde::Deserialize;

use crate::error::{Result, TokTallyError};

pub const GITHUB_REPO: &str = "cacaluote/TokTally";
pub const GITHUB_REPO_URL: &str = "https://github.com/cacaluote/TokTally";
pub const GITHUB_RELEASES_URL: &str = "https://github.com/cacaluote/TokTally/releases";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckResult {
    UpToDate {
        current: String,
        latest: String,
        release_url: String,
    },
    UpdateAvailable {
        current: String,
        latest: String,
        release_url: String,
        published_at: Option<String>,
    },
    NoReleaseYet {
        current: String,
        releases_url: String,
    },
}

#[derive(Debug, Deserialize)]
struct GithubReleaseBlob {
    tag_name: Option<String>,
    html_url: Option<String>,
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
}

/// Checks GitHub's `/releases/latest` endpoint against [`CURRENT_VERSION`].
pub fn check_for_updates() -> Result<UpdateCheckResult> {
    check_github_release(CURRENT_VERSION, GITHUB_REPO)
}

pub fn check_github_release(current_version: &str, repo: &str) -> Result<UpdateCheckResult> {
    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let releases_fallback = format!("https://github.com/{repo}/releases");

    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build();
    let agent: ureq::Agent = config.into();

    let mut resp = agent
        .get(&api_url)
        .header("User-Agent", &format!("TokTally/{current_version}"))
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| TokTallyError::Http(format!("无法连接 GitHub Releases: {e}")))?;

    let status = resp.status().as_u16();
    if status == 404 {
        return Ok(UpdateCheckResult::NoReleaseYet {
            current: normalize_version_display(current_version),
            releases_url: releases_fallback,
        });
    }
    if !(200..300).contains(&status) {
        return Err(TokTallyError::Http(format!(
            "GitHub API 返回状态码 HTTP {status}"
        )));
    }

    let body = resp
        .body_mut()
        .with_config()
        .limit(2 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| TokTallyError::Http(format!("读取版本信息失败: {e}")))?;

    parse_github_release_response(&body, current_version, &releases_fallback)
}

pub fn parse_github_release_response(
    json_text: &str,
    current_version: &str,
    releases_fallback: &str,
) -> Result<UpdateCheckResult> {
    let blob: GithubReleaseBlob = serde_json::from_str(json_text)?;
    if blob.draft {
        return Ok(UpdateCheckResult::NoReleaseYet {
            current: normalize_version_display(current_version),
            releases_url: releases_fallback.to_owned(),
        });
    }

    let Some(raw_tag) = blob
        .tag_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(UpdateCheckResult::NoReleaseYet {
            current: normalize_version_display(current_version),
            releases_url: releases_fallback.to_owned(),
        });
    };

    let release_url = blob
        .html_url
        .as_deref()
        .map(str::trim)
        .filter(|u| u.starts_with("https://github.com/"))
        .unwrap_or(releases_fallback)
        .to_owned();

    let current = normalize_version_display(current_version);
    let latest = normalize_version_display(raw_tag);

    if is_newer_version(current_version, raw_tag) {
        Ok(UpdateCheckResult::UpdateAvailable {
            current,
            latest,
            release_url,
            published_at: blob
                .published_at
                .as_deref()
                .and_then(|s| s.get(0..10))
                .map(str::to_owned),
        })
    } else {
        Ok(UpdateCheckResult::UpToDate {
            current,
            latest,
            release_url,
        })
    }
}

fn normalize_version_display(raw: &str) -> String {
    let stripped = raw.trim().trim_start_matches(['v', 'V']);
    format!("v{stripped}")
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedSemver<'a> {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<&'a str>,
}

fn parse_semver(raw: &str) -> Option<ParsedSemver<'_>> {
    let s = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = s.split('+').next()?;
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) => (c, (!p.is_empty()).then_some(p)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some(ParsedSemver {
        major,
        minor,
        patch,
        pre,
    })
}

fn cmp_semver(a: &ParsedSemver<'_>, b: &ParsedSemver<'_>) -> Ordering {
    (a.major, a.minor, a.patch)
        .cmp(&(b.major, b.minor, b.patch))
        .then_with(|| match (a.pre, b.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(pa), Some(pb)) => pa.cmp(pb),
        })
}

/// Returns true iff `latest` is strictly newer than `current` under SemVer ordering.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(c), Some(l)) => cmp_semver(&l, &c) == Ordering::Greater,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_tags_accurately() {
        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.1.9", "v0.1.10"));
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.1.0-rc.1", "v0.1.0"));
        assert!(!is_newer_version("0.1.0", "v0.1.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
        assert!(!is_newer_version("0.1.0", "v0.1.0-beta.1"));
        assert!(!is_newer_version("0.1.0", "not-a-version"));
    }

    #[test]
    fn parses_github_release_json_and_sanitizes_urls() {
        let json = r#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/cacaluote/TokTally/releases/tag/v0.2.0",
            "published_at": "2026-12-25T10:00:00Z",
            "draft": false
        }"#;
        let res = parse_github_release_response(json, "0.1.0", GITHUB_RELEASES_URL).unwrap();
        assert_eq!(
            res,
            UpdateCheckResult::UpdateAvailable {
                current: "v0.1.0".to_owned(),
                latest: "v0.2.0".to_owned(),
                release_url: "https://github.com/cacaluote/TokTally/releases/tag/v0.2.0".to_owned(),
                published_at: Some("2026-12-25".to_owned()),
            }
        );

        let untrusted_url = r#"{
            "tag_name": "v0.1.0",
            "html_url": "https://evil.example/payload",
            "draft": false
        }"#;
        let res2 =
            parse_github_release_response(untrusted_url, "0.1.0", GITHUB_RELEASES_URL).unwrap();
        assert_eq!(
            res2,
            UpdateCheckResult::UpToDate {
                current: "v0.1.0".to_owned(),
                latest: "v0.1.0".to_owned(),
                release_url: GITHUB_RELEASES_URL.to_owned(),
            }
        );
    }
}
