<div align="center">
  <img src="crates/toktally-ui/assets/toktally_brand_64.png" width="72" height="72" alt="TokTally logo" />
  <h1>TokTally</h1>
  <p><strong>Pure-local usage, cost, and speed analytics for AI coding agents</strong></p>
  <p>Track <strong>Claude Code</strong>, <strong>Codex</strong>, and <strong>Antigravity</strong> directly from local logs — no proxy, no API keys, zero telemetry.</p>

  <p>
    <a href="README.md"><strong>English</strong></a> ·
    <a href="README.zh-CN.md">简体中文</a>
  </p>

  <p>
    <a href="https://github.com/cacaluote/TokTally/releases"><img src="https://img.shields.io/github/v/release/cacaluote/TokTally?style=flat-square&color=10b981" alt="Release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue?style=flat-square" alt="MIT License" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%20x64-0078d4?style=flat-square" alt="Windows x64" />
    <img src="https://img.shields.io/badge/built%20with-Rust%20%2B%20Rune-f97316?style=flat-square" alt="Rust + Rune" />
  </p>
</div>

<p align="center">
  <img src="docs/images/dashboard-dark.png" alt="TokTally Dashboard (Dark)" width="100%" />
</p>

---

## Why TokTally?

Most AI coding tools write rich session logs locally, yet leave you blind to how many tokens you consume across tools, how well prompt caching is working, how fast each model responds, and what your equivalent API spend looks like.

**TokTally** reads your existing local logs directly into a fast embedded SQLite database (`~/.toktally/toktally.db`) and renders a native, GPU-accelerated desktop dashboard in Rust — with **zero proxy setup** and **zero interference** with your coding workflow.

## Features

- **Multi-Agent Local Ingestion**: Automatically discovers and incrementally parses logs from **Claude Code**, **Codex** (including compressed `.jsonl.zst` archives and session titles), and **Antigravity (`agy`)** — including subagent usage.
- **Real-Time Live Watching**: Watches local log directories via OS file notifications, ingesting new turns within milliseconds with smooth animated row insertion and periodic fallback scans.
- **Rich Analytics Dashboard**:
  - **KPI Overview**: Total tokens, estimated cost, cache hit rate, request/session counts.
  - **53-Week Activity Heatmap**: Interactive hover & click day drill-down with 24-hour distribution.
  - **Daily Trend & App Breakdown**: Stacked bar charts with HoverCards, switching cleanly between Tokens and USD Cost.
  - **Model Ranking**: Sortable by cost, tokens, requests, P50 TTFT, P50 generation speed (`tok/s`), and release date.
- **Usage Details Explorer**: Switch between **Requests**, **Sessions**, and **Projects** with pinned headers, viewport-adaptive pagination, bidirectional column sorting, full-text search, and project-to-session drill-down.
- **Accurate Pricing via `models.dev`**:
  - Syncs model pricing and release dates from [models.dev](https://models.dev) with ETag caching.
  - Safe pricing policy: automatically backfills previously unpriced rows without silently rewriting historical costs; supports per-model custom overrides and explicit one-click historical recalculation.
- **Native Windows Desktop Polish**:
  - Frameless integrated titlebar, Dark / Light / System themes, crisp CJK rendering at HiDPI.
  - Multi-DPI system tray with live today-usage tooltip, optional close-to-tray, launch-at-login, single-instance handoff, and window placement memory.
  - Built-in manual GitHub Releases update checker in Settings.

## Screenshots

<table>
  <tr>
    <td><strong>Light Mode Dashboard</strong><br /><img src="docs/images/dashboard-light.png" alt="Dashboard Light" /></td>
    <td><strong>Usage Details (Requests)</strong><br /><img src="docs/images/details-requests.png" alt="Usage Details" /></td>
  </tr>
  <tr>
    <td colspan="2"><strong>Model Pricing & Overrides</strong><br /><img src="docs/images/pricing.png" alt="Model Pricing" /></td>
  </tr>
</table>

> All screenshots above are generated from synthetic demo data.

## Privacy & Local-Only Guarantee

- **All logs, parsed events, and SQLite databases stay 100% on your machine** under `~/.toktally` (`%USERPROFILE%\.toktally`).
- **No telemetry, no analytics beacons, no account sign-in, no API keys required.**
- TokTally only makes outbound HTTPS requests in two transparent cases:
  1. Syncing the public model pricing catalog from `https://models.dev/api.json` (configurable or can be turned off in Settings).
  2. Checking `https://api.github.com/repos/cacaluote/TokTally/releases/latest` **only when you manually click "Check for Updates"** in Settings.

## Supported Data Sources

TokTally discovers logs automatically from each tool's default local storage directory on Windows:

| Coding Agent | Local Paths Scanned | Formats & Metadata |
| --- | --- | --- |
| **Claude Code** | `~/.claude/projects/**/*.jsonl` | Streaming assistant messages, 5m/1h cache creation & read, thinking tokens, TTFT & speed estimates, custom session titles |
| **Codex** | `~/.codex/sessions/**/*.jsonl`<br />`~/.codex/archived_sessions/**/*.jsonl` & `*.jsonl.zst` | Token counts, cached input, reasoning tokens, zstd archives, `state_*.sqlite` & `session_index.jsonl` titles |
| **Antigravity (`agy`)** | `~/.gemini/antigravity/brain/*/.system_generated/logs/transcript.jsonl` | Model steps, cache reads, thinking tokens, and generation timing metadata |

## Installation (Windows x64)

Download the latest release from [GitHub Releases](https://github.com/cacaluote/TokTally/releases):

- **Installer (Recommended)**: `TokTally-v0.1.0-windows-x64-setup.exe`
  - Installs per-user with no admin UAC prompt required, adds Start Menu shortcut, optional Launch at Login, and clean uninstall (optionally preserving `~/.toktally`).
- **Portable ZIP**: `TokTally-v0.1.0-windows-x64-portable.zip`
  - Extract anywhere and run `TokTally.exe`.
  - Tip: set the `TOKTALLY_DATA_DIR` environment variable if you want to store the SQLite DB and logs beside the portable binary.

### Companion CLI (`toktally-cli`)

Both release packages also include `toktally-cli.exe` for terminal checks and scripting:

```powershell
toktally-cli summary          # Print overall token, cache, and cost summary
toktally-cli sync             # Incrementally scan local agent logs
toktally-cli pricing-sync     # Refresh cached prices from models.dev
toktally-cli reprice          # Backfill unpriced rows (--all for full recalc)
```

## Building from Source

Requires **Rust 1.99.1+ (pinned via `rust-toolchain.toml`, 2024 edition)** and the Windows 10/11 SDK (`rc.exe` is used by `build.rs` to embed the application icon and version metadata on Windows).

```powershell
# Run all unit & UI tests
cargo test --workspace

# Build optimized release binaries (target/release/TokTally.exe & toktally-cli.exe)
cargo build --release --workspace
```

### Packaging a Windows Release Locally

```powershell
# Portable ZIP -> dist/TokTally-v0.1.0-windows-x64-portable.zip
.\packaging\windows\package-portable.ps1

# Windows Installer (requires Inno Setup 6 `iscc.exe`) -> dist/TokTally-v0.1.0-windows-x64-setup.exe
iscc /DAppVersion=0.1.0 .\packaging\windows\TokTally.iss
```

## Architecture

- `crates/toktally-core`: Log adapters (`claude`, `codex`, `agy`), incremental cursor & SQLite WAL storage with pre-aggregated `daily_rollups`, `models.dev` pricing engine, rotating file logger, and GitHub Releases update checker.
- `crates/toktally-ui`: Native GPU desktop app (`TokTally.exe`) built with [Rune](https://github.com/anomalyco/rune) (`#![forbid(unsafe_code)]`), background worker thread, filesystem watcher, and Windows tray/autostart integration.
- `crates/toktally-cli`: Lightweight command-line interface sharing `toktally-core`.
- `vendor/rune-window`: Local patch over upstream `rune-window` eliminating per-`WM_MOVE` display video-mode enumeration stutter on Windows (see [vendor/README.md](vendor/README.md)).

## Acknowledgments

- UI framework powered by [Rune](https://github.com/anomalyco/rune)
- Model pricing metadata powered by [models.dev](https://models.dev)
- Brand & UI iconography inspired by [LobeHub Icons](https://github.com/lobehub/lobe-icons) and [Lucide](https://lucide.dev)

## License

Licensed under the [MIT License](LICENSE).
