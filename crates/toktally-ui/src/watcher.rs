//! OS-level recursive filesystem watcher for Claude Code, Codex, and Antigravity logs.
//! Uses `notify` (`ReadDirectoryChangesW` on Windows) so idle CPU usage stays at 0%.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use toktally_core::adapters::codex::CodexAdapter;
use toktally_core::adapters::{AgentAdapter, default_adapters, path_under_any_root};

use crate::state::WorkerCmd;

#[derive(Debug, Default, Clone)]
pub struct FsWatchBatch {
    pub log_paths: Vec<PathBuf>,
    pub codex_meta_changed: bool,
    pub needs_full_scan: bool,
}

impl FsWatchBatch {
    pub fn is_empty(&self) -> bool {
        self.log_paths.is_empty() && !self.codex_meta_changed && !self.needs_full_scan
    }
}

pub struct LogWatcher {
    _watcher: RecommendedWatcher,
    watched_dirs: usize,
}

impl LogWatcher {
    /// Starts watching all currently existing local Coding Agent log roots and forwards
    /// filtered change batches into `tx`.
    pub fn start(tx: Sender<WorkerCmd>) -> Option<Self> {
        let adapters = default_adapters();
        let codex_homes = CodexAdapter::default().codex_home_dirs();

        let mut recursive_roots: Vec<PathBuf> = Vec::new();
        for adapter in &adapters {
            for dir in adapter.root_dirs() {
                if dir.is_dir() && !recursive_roots.contains(&dir) {
                    recursive_roots.push(dir);
                }
            }
        }
        let non_recursive_codex: Vec<PathBuf> =
            codex_homes.into_iter().filter(|d| d.is_dir()).collect();

        if recursive_roots.is_empty() && non_recursive_codex.is_empty() {
            return None;
        }

        let codex_homes_for_cb = non_recursive_codex.clone();
        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<Event>| match res {
                Ok(event) => {
                    if matches!(event.kind, EventKind::Access(_)) {
                        return;
                    }
                    let batch = classify_event(&event, &adapters, &codex_homes_for_cb);
                    if !batch.is_empty() {
                        let _ = tx.send(WorkerCmd::FsChanged(batch));
                    }
                }
                Err(_) => {
                    let _ = tx.send(WorkerCmd::FsChanged(FsWatchBatch {
                        needs_full_scan: true,
                        ..Default::default()
                    }));
                }
            })
            .ok()?;

        let mut watched_dirs = 0usize;
        for dir in &recursive_roots {
            if watcher.watch(dir, RecursiveMode::Recursive).is_ok() {
                watched_dirs += 1;
            }
        }
        for dir in &non_recursive_codex {
            // Watch `~/.codex` non-recursively to capture `state_*.sqlite` / `session_index.jsonl`
            // without receiving noisy events from cache/tmp/logs subdirectories.
            if watcher.watch(dir, RecursiveMode::NonRecursive).is_ok() {
                watched_dirs += 1;
            }
        }

        if watched_dirs == 0 {
            return None;
        }
        Some(Self {
            _watcher: watcher,
            watched_dirs,
        })
    }

    pub fn watched_dir_count(&self) -> usize {
        self.watched_dirs
    }
}

fn is_codex_meta_file(path: &Path, codex_homes: &[PathBuf]) -> bool {
    if !path_under_any_root(path, codex_homes) {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    if lower == "session_index.jsonl" {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("state_") {
        return rest.ends_with(".sqlite") || rest.ends_with(".sqlite-wal");
    }
    false
}

fn classify_event(
    event: &Event,
    adapters: &[Box<dyn AgentAdapter>],
    codex_homes: &[PathBuf],
) -> FsWatchBatch {
    let mut batch = FsWatchBatch::default();
    if event.paths.is_empty() {
        batch.needs_full_scan = true;
        return batch;
    }
    for path in &event.paths {
        if adapters.iter().any(|a| a.matches_file(path)) {
            batch.log_paths.push(path.clone());
        } else if is_codex_meta_file(path, codex_homes) {
            batch.codex_meta_changed = true;
        }
    }
    batch
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{ModifyKind, RenameMode};

    #[test]
    fn classifies_relevant_agent_logs_and_ignores_noise() {
        let base = PathBuf::from(r"C:\Users\Test");
        let claude_root = base.join(".claude").join("projects");
        let codex_home = base.join(".codex");
        let codex_sess = codex_home.join("sessions");
        let agy_root = base.join(".gemini").join("antigravity").join("brain");

        let adapters: Vec<Box<dyn AgentAdapter>> = vec![
            Box::new(toktally_core::adapters::claude::ClaudeAdapter::with_roots(
                vec![claude_root.clone()],
            )),
            Box::new(CodexAdapter::with_roots(vec![codex_sess.clone()])),
            Box::new(toktally_core::adapters::agy::AgyAdapter::with_roots(vec![
                agy_root.clone(),
            ])),
        ];
        let codex_homes = vec![codex_home.clone()];

        let ev = Event {
            kind: EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Any)),
            paths: vec![
                claude_root.join("proj-a").join("sess1.jsonl"),
                codex_sess
                    .join("2026")
                    .join("12")
                    .join("16")
                    .join("rollout.jsonl"),
                agy_root
                    .join("conv-1")
                    .join(".system_generated")
                    .join("logs")
                    .join("transcript.jsonl"),
                // Noise that must be ignored:
                agy_root
                    .join("conv-1")
                    .join(".system_generated")
                    .join("logs")
                    .join("transcript_full.jsonl"),
                codex_home.join("logs_2.sqlite-wal"),
                codex_home.join("state_5.sqlite-wal"),
            ],
            attrs: Default::default(),
        };

        let batch = classify_event(&ev, &adapters, &codex_homes);
        assert_eq!(batch.log_paths.len(), 3);
        assert!(batch.codex_meta_changed);
        assert!(!batch.needs_full_scan);

        // Rename event on session_index.jsonl also flags codex_meta_changed
        let ev2 = Event {
            kind: EventKind::Modify(ModifyKind::Name(RenameMode::Any)),
            paths: vec![codex_home.join("session_index.jsonl")],
            attrs: Default::default(),
        };
        let batch2 = classify_event(&ev2, &adapters, &codex_homes);
        assert!(batch2.log_paths.is_empty());
        assert!(batch2.codex_meta_changed);
    }
}
