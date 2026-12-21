# Changelog

All notable changes to **TokTally** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-21

### Added
- **Pure-local log ingestion** for **Claude Code**, **Codex** (including `.jsonl.zst` zstd archives and session title metadata), and **Antigravity (`agy`)** with incremental file cursors and SQLite WAL storage under `~/.toktally/toktally.db`.
- **Real-time log watching** via filesystem notifications with debounced incremental updates and smooth row-insertion animation in the Requests table, backed by configurable periodic fallback scanning.
- **Model pricing engine** powered by [models.dev](https://models.dev): automatic & manual catalog sync with ETag caching, per-model custom overrides, zero-cost auto-review handling, automatic backfill for newly priced records, and one-click historical recalculation.
- **Four-view native GPU desktop UI** built with Rust & Rune:
  - **Dashboard**: KPI cards, 53-week activity heatmap with click/hover day drill-down, daily trend stacked bar chart with HoverCard, 24-hour distribution chart, app breakdown, and sortable model ranking (including P50 TTFT, integer `tok/s`, and release dates).
  - **Usage Details**: Requests / Sessions / Projects tabs, fixed headers, viewport-adaptive pagination, sortable columns, search filter, and project-to-session drill-down.
  - **Model Pricing**: observed model pricing status, override editor modal, and searchable `models.dev` catalog.
  - **Settings & Diagnostics**: System/Dark/Light theme switch, system tray & launch-at-login toggles, sync schedules, per-app diagnostics, quick folder links, and manual GitHub Releases update check.
- **Windows desktop integration**: native frameless integrated titlebar, custom multi-size icon, multi-DPI system tray with live today-usage tooltip, single-instance handoff, window placement persistence, rotating log files, Inno Setup installer, and portable ZIP distribution.
