<div align="center">
  <img src="crates/toktally-ui/assets/toktally_brand_64.png" width="72" height="72" alt="TokTally Logo" />
  <h1>TokTally</h1>
  <p><strong>纯本地 AI 编程应用用量、费用与速度统计工具</strong></p>
  <p>直接解析本机 <strong>Claude Code</strong>、<strong>Codex</strong>、<strong>Antigravity</strong> 日志 —— 无需代理、无需 API Key、零遥测上传。</p>

  <p>
    <a href="README.md">English</a> ·
    <a href="README.zh-CN.md"><strong>简体中文</strong></a>
  </p>

  <p>
    <a href="https://github.com/cacaluote/TokTally/releases"><img src="https://img.shields.io/github/v/release/cacaluote/TokTally?style=flat-square&color=10b981" alt="Release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue?style=flat-square" alt="MIT License" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%20x64-0078d4?style=flat-square" alt="Windows x64" />
    <img src="https://img.shields.io/badge/built%20with-Rust%20%2B%20Rune-f97316?style=flat-square" alt="Rust + Rune" />
  </p>
</div>

<p align="center">
  <img src="docs/images/dashboard-dark.png" alt="TokTally 概览看板（深色模式）" width="100%" />
</p>

---

## 为什么做 TokTally？

日常同时使用多个本地 AI 编程助手时，各家日志散落在本机不同目录，很难一眼看清：到底烧了多少 Token、缓存命中率如何、各模型实际首字延迟和吐字速度怎么样、折算成 API 费用大概是多少。

**TokTally** 直接读取本机已有日志写入轻量 SQLite 数据库（`~/.toktally/toktally.db`），通过 Rust 原生 GPU 渲染桌面界面提供即时可视化分析——**不需要配置任何本地代理，也不干扰原有编程工具运行**。

## 核心特性

- **三端本地日志增量采集**：自动扫描并增量解析 **Claude Code**、**Codex**（原生支持 `.jsonl.zst` 压缩归档与会话标题提取）以及 **Antigravity (`agy`)** 的本地日志，完整覆盖子代理调用。
- **毫秒级实时监听**：基于系统文件监听自动捕捉最新对话回合，请求列表支持新行高亮与平滑下推动画，并辅以可配置的定时增量兜底扫描。
- **多维可视化概览看板**：
  - **核心指标卡**：总 Token 消耗、折算费用、缓存命中率、请求与会话次数。
  - **53 周活跃热力图**：悬停与点击按天钻取，联动展示当日 24 小时用量分布。
  - **每日趋势与应用占比**：支持 Token / 费用一键切换与 HoverCard 悬停明细卡片。
  - **模型排行**：支持按费用、Token、请求数、P50 首字耗时、P50 生成速度（`tok/s`）与发布时间点击表头排序。
- **用量明细与项目下钻**：支持 **请求 / 会话 / 项目** 三维度切换，表头与分页器固定、按窗口高度自适应每页条数、支持全文搜索以及点击项目直达对应会话列表。
- **基于 `models.dev` 的可靠计价引擎**：
  - 支持定时/手动同步 [models.dev](https://models.dev) 价格与模型发布日期（ETag 缓存省流量）。
  - **安全历史策略**：同步新价后自动回填历史未定价记录，不静默篡改已计价账单；支持单模型自定义覆写与显式一键重算历史。
- **原生 Windows 桌面体验**：
  - 无边框融合标题栏，支持跟随系统 / 深色 / 浅色主题与高 DPI 清晰中文渲染。
  - 多 DPI 系统托盘（悬停实时查看今日用量）、关闭最小化到托盘、开机静默自启、单实例唤醒、窗口位置记忆。
  - 设置页内置手动「检查更新」（对比 GitHub Releases 最新版本）及一键打开数据/日志目录。

## 界面预览

<table>
  <tr>
    <td><strong>浅色模式看板</strong><br /><img src="docs/images/dashboard-light.png" alt="浅色模式看板" /></td>
    <td><strong>用量明细（请求视图）</strong><br /><img src="docs/images/details-requests.png" alt="用量明细" /></td>
  </tr>
  <tr>
    <td colspan="2"><strong>模型定价与自定义覆写</strong><br /><img src="docs/images/pricing.png" alt="模型定价" /></td>
  </tr>
</table>

> 以上预览截图均由脱敏模拟数据生成。

## 隐私与纯本地承诺

- **所有日志解析结果、会话记录与 SQLite 数据库仅保存在你的本机** `~/.toktally`（`%USERPROFILE%\.toktally`）目录下。
- **零遥测、零账号登录、无需填写任何 API Key。**
- 软件仅在以下两种透明场景发起外网 HTTPS 请求：
  1. 从 `https://models.dev/api.json` 拉取公开模型价格目录（可在设置中关闭自动同步）。
  2. **仅在你手动点击「检查更新」时**，访问 `https://api.github.com/repos/cacaluote/TokTally/releases/latest` 获取最新版本号。

## 支持的数据源

Windows 下自动扫描以下默认本地日志目录：

| 编程应用 | 扫描路径 | 解析内容 |
| --- | --- | --- |
| **Claude Code** | `~/.claude/projects/**/*.jsonl` | 流式回复 Token、5m/1h 缓存读写、思考 Token、首字耗时与速度估算、自定义会话标题 |
| **Codex** | `~/.codex/sessions/**/*.jsonl`<br />`~/.codex/archived_sessions/**/*.jsonl` 与 `*.jsonl.zst` | 输入/输出/缓存/推理 Token、zstd 归档解压、`state_*.sqlite` 与 `session_index.jsonl` 会话标题 |
| **Antigravity (`agy`)** | `~/.gemini/antigravity/brain/*/.system_generated/logs/transcript.jsonl` | 模型步骤 Token、缓存读取、思考 Token 与生成耗时元数据 |

## 下载与安装（Windows x64）

前往 [GitHub Releases](https://github.com/cacaluote/TokTally/releases) 下载最新版本：

- **安装版（推荐）**：`TokTally-v0.1.0-windows-x64-setup.exe`
  - 默认当前用户安装（无需管理员权限），自动创建开始菜单快捷方式，可选开启开机自启；卸载时自动清理开机自启项，并询问是否保留 `~/.toktally` 历史数据。
- **便携免安装版**：`TokTally-v0.1.0-windows-x64-portable.zip`
  - 解压后直接运行 `TokTally.exe` 即可。
  - 如需将数据库与日志保存在自定义目录，可设置环境变量 `TOKTALLY_DATA_DIR`。

### 附带命令行工具（`toktally-cli`）

发布包同时附带了 `toktally-cli.exe`，方便在终端中快速查询或配合脚本使用：

```powershell
toktally-cli summary          # 输出总 Token、缓存命中率与费用汇总
toktally-cli sync             # 增量扫描本机日志
toktally-cli pricing-sync     # 从 models.dev 同步模型价格缓存
toktally-cli reprice          # 回填未定价记录（加 --all 可全量重算）
```

## 从源码构建

需要 **Rust 1.99.1+（已在 `rust-toolchain.toml` 中锁定版本，2024 edition）** 及 Windows 10/11 SDK（`build.rs` 会调用 `rc.exe` 嵌入应用图标和版本信息）。

```powershell
# 运行全部单元测试与 UI 测试
cargo test --workspace

# 编译 Release 优化版（生成 target/release/TokTally.exe 与 toktally-cli.exe）
cargo build --release --workspace
```

### 本地打包 Windows 发布产物

```powershell
# 打包便携 ZIP -> dist/TokTally-v0.1.0-windows-x64-portable.zip
.\packaging\windows\package-portable.ps1

# 打包 Windows 安装程序（需安装 Inno Setup 6）-> dist/TokTally-v0.1.0-windows-x64-setup.exe
iscc /DAppVersion=0.1.0 .\packaging\windows\TokTally.iss
```

## 项目结构

- `crates/toktally-core`：三端日志适配器（`claude`、`codex`、`agy`）、增量游标与 SQLite WAL 存储（含 `daily_rollups` 预聚合）、`models.dev` 计价引擎、轮转日志与 GitHub Release 更新检测。
- `crates/toktally-ui`：基于 [Rune](https://github.com/anomalyco/rune) 构建的原生 GPU 桌面端（`TokTally.exe`，全 crate `#![forbid(unsafe_code)]`）、后台工作线程、文件监听及 Windows 托盘/自启集成。
- `crates/toktally-cli`：复用 `toktally-core` 的轻量命令行工具。
- `vendor/rune-window`：针对上游 `rune-window` 在 Windows 下拖动窗口卡顿问题的小幅本地补丁（详见 [vendor/README.md](vendor/README.md)）。

## 致谢

- UI 框架基于 [Rune](https://github.com/anomalyco/rune)
- 模型价格数据来自 [models.dev](https://models.dev)
- 应用与界面图标参考了 [LobeHub Icons](https://github.com/lobehub/lobe-icons) 与 [Lucide](https://lucide.dev)

## 开源协议

基于 [MIT License](LICENSE) 开源。
