//! Lightweight rotating file logger writing to `~/.toktally/logs/toktally.log`.
//!
//! Because release builds run under `windows_subsystem = "windows"` without an attached console,
//! lifecycle events, sync errors, and unexpected panics are persisted here (max ~4 MiB total).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use chrono::Local;

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB per file (current + .1 backup)

static LOG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn lock() -> &'static Mutex<()> {
    LOG_LOCK.get_or_init(|| Mutex::new(()))
}

pub fn log_file_path() -> PathBuf {
    crate::storage::logs_dir().join("toktally.log")
}

pub fn info(msg: impl AsRef<str>) {
    write_entry(&log_file_path(), "INFO", msg.as_ref(), MAX_LOG_BYTES);
}

pub fn warn(msg: impl AsRef<str>) {
    write_entry(&log_file_path(), "WARN", msg.as_ref(), MAX_LOG_BYTES);
}

pub fn error(msg: impl AsRef<str>) {
    write_entry(&log_file_path(), "ERROR", msg.as_ref(), MAX_LOG_BYTES);
}

/// Installs a panic hook that appends crash diagnostics to `toktally.log` before chaining
/// to the previous hook.
pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_owned());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_owned()
        };
        error(format!("PANIC at {loc}: {payload}"));
        prev(info);
    }));
}

fn write_entry(path: &Path, level: &str, msg: &str, max_bytes: u64) {
    let _guard = lock().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(path)
        && meta.len() >= max_bytes
    {
        let rotated = path.with_extension("log.1");
        let _ = fs::remove_file(&rotated);
        let _ = fs::rename(path, &rotated);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let ts = Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let sanitized = msg.replace('\r', " ").replace('\n', " | ");
        let _ = writeln!(file, "{ts} [{level}] {sanitized}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_rotates_log_when_size_limit_reached() {
        let dir = std::env::temp_dir().join(format!(
            "toktally-log-test-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let path = dir.join("toktally.log");
        write_entry(&path, "INFO", "first line of enough length", 40);
        assert!(path.exists());
        write_entry(&path, "WARN", "second line triggers rotation", 40);
        let rotated = path.with_extension("log.1");
        assert!(rotated.exists(), "rotated backup file should exist");
        let cur = fs::read_to_string(&path).unwrap();
        let old = fs::read_to_string(&rotated).unwrap();
        assert!(old.contains("first line"));
        assert!(cur.contains("[WARN] second line"));
        let _ = fs::remove_dir_all(&dir);
    }
}
