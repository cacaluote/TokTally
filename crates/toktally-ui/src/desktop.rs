//! Windows desktop integration for TokTally:
//! - Multi-DPI system tray icon, native context menu, and dynamic today-usage tooltip
//! - Window placement persistence (`~/.toktally/window_state.json`)
//! - Windows user-scope launch-at-login (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`)
//! - Launch argument classification (`--minimized` vs headless tooling flags)

use std::fs;
use std::sync::{Arc, OnceLock};

use rune::{
    AppHandle, ColorScheme, Pixels, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec, WindowPlacement,
};
use toktally_core::model::{SavedWindowState, ThemePreference};
use toktally_core::storage::window_state_path;
use toktally_core::{format_tokens, format_usd, logging};

use crate::state::AppState;

pub const APP_INSTANCE_ID: &str = "dev.toktally.app";
pub const MIN_WINDOW_SIZE: (f32, f32) = (980.0, 640.0);

/// Returns true when invoked with Rune's headless inspection/snapshot CLI flags
/// (`--snap`, `--tree`, etc.) so single-instance locking, tray creation, and background
/// watchers stay out of the way during automated snapshots.
pub fn is_headless_cli_run() -> bool {
    std::env::args().skip(1).any(|a| {
        matches!(
            a.as_str(),
            "--snap"
                | "--tree"
                | "--script"
                | "--desktop"
                | "--inspect"
                | "--inspect-socket"
                | "--frames"
                | "--scene"
                | "--list-scenes"
        )
    })
}

/// Returns true when launched with `--minimized` (e.g., from Windows launch-at-login).
pub fn launched_minimized() -> bool {
    std::env::args().skip(1).any(|a| a == "--minimized")
}

const TRAY_PNG_16: &[u8] = include_bytes!("../assets/toktally_tray_16.png");
const TRAY_PNG_24: &[u8] = include_bytes!("../assets/toktally_tray_24.png");
const TRAY_PNG_32: &[u8] = include_bytes!("../assets/toktally_tray_32.png");
const TRAY_PNG_48: &[u8] = include_bytes!("../assets/toktally_tray_48.png");
const BRAND_PNG_64: &[u8] = include_bytes!("../assets/toktally_brand_64.png");

/// Returns the cached 64×64 straight-alpha RGBA `Pixels` handle for the TokTally brand emblem
/// shown in the left sidebar header. Decoded synchronously once so frame 0 renders immediately.
pub fn brand_icon_pixels() -> &'static Pixels {
    static BRAND_PIXELS: OnceLock<Pixels> = OnceLock::new();
    BRAND_PIXELS.get_or_init(|| {
        let (w, h, rgba) = rune::image::png_rgba_bytes_srgb(BRAND_PNG_64)
            .expect("embedded toktally_brand_64.png must be valid PNG");
        Pixels::from_rgba(w, h, rgba)
    })
}

pub fn build_tray_icon() -> TrayIcon {
    let i16 = TrayIcon::from_png(TRAY_PNG_16).expect("embedded toktally_tray_16.png");
    let i24 = TrayIcon::from_png(TRAY_PNG_24).expect("embedded toktally_tray_24.png");
    let i32 = TrayIcon::from_png(TRAY_PNG_32).expect("embedded toktally_tray_32.png");
    let i48 = TrayIcon::from_png(TRAY_PNG_48).expect("embedded toktally_tray_48.png");
    i16.with_representation(i24)
        .with_representation(i32)
        .with_representation(i48)
}

pub fn format_tray_tooltip(today_tokens: u64, today_cost_usd: f64, today_requests: u64) -> String {
    if today_requests > 0 {
        format!(
            "TokTally · 今日 {} · {} ({} 次)",
            format_tokens(today_tokens),
            format_usd(today_cost_usd),
            today_requests
        )
    } else {
        "TokTally · 今日暂无使用记录".to_owned()
    }
}

pub fn theme_to_color_scheme(pref: ThemePreference) -> ColorScheme {
    match pref {
        ThemePreference::System => ColorScheme::System,
        ThemePreference::Dark => ColorScheme::Dark,
        ThemePreference::Light => ColorScheme::Light,
    }
}

pub fn update_tray_tooltip(
    tray: Option<&Tray>,
    today_tokens: u64,
    today_cost_usd: f64,
    today_requests: u64,
) {
    let Some(tray) = tray else {
        return;
    };
    tray.set_tooltip(format_tray_tooltip(
        today_tokens,
        today_cost_usd,
        today_requests,
    ));
}

pub fn spawn_tray(handle: AppHandle<AppState>) -> Option<Arc<Tray>> {
    let menu = vec![
        TrayItem::action("show", "打开 TokTally"),
        TrayItem::action("sync", "立即同步日志"),
        TrayItem::Separator,
        TrayItem::action("quit", "退出 TokTally"),
    ];
    let spec = TraySpec::new(APP_INSTANCE_ID, "TokTally", build_tray_icon())
        .tooltip("TokTally · 本地编程应用用量统计")
        .menu(menu);

    match Tray::new(spec, move |ev| match ev {
        TrayEvent::Activate { .. } => {
            handle.open();
        }
        TrayEvent::Menu(id) => match id.as_str() {
            "show" => handle.open(),
            "sync" => handle.update(|s, _| s.dispatch_sync_logs()),
            "quit" => handle.quit(),
            _ => {}
        },
        _ => {}
    }) {
        Ok(tray) => {
            logging::info("System tray icon initialized");
            Some(Arc::new(tray))
        }
        Err(e) => {
            logging::warn(format!("System tray unavailable: {e}"));
            None
        }
    }
}

pub fn load_window_placement() -> Option<WindowPlacement> {
    let path = window_state_path();
    let raw = fs::read_to_string(&path).ok()?;
    let saved: SavedWindowState = serde_json::from_str(&raw).ok()?;
    placement_from_saved(saved)
}

pub fn save_window_placement(placement: &WindowPlacement) {
    let Some(saved) = saved_from_placement(placement) else {
        return;
    };
    let path = window_state_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(&saved) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

fn saved_from_placement(p: &WindowPlacement) -> Option<SavedWindowState> {
    if p.minimized {
        return None;
    }
    let scale = if p.scale.is_finite() && p.scale > 0.0 {
        p.scale
    } else {
        1.0
    };
    let (w, h) = p.restore.map(|(_, s)| s).unwrap_or(p.content_size);
    let logical_w = w as f64 / scale;
    let logical_h = h as f64 / scale;
    if logical_w < 320.0 || logical_h < 240.0 {
        return None;
    }
    Some(SavedWindowState {
        position: p.position,
        content_position: p.content_position,
        content_size: p.content_size,
        scale,
        maximized: p.maximized,
        restore: p.restore,
        display: p.display,
        work_area: p.work_area,
    })
}

fn placement_from_saved(s: SavedWindowState) -> Option<WindowPlacement> {
    let scale = if s.scale.is_finite() && s.scale > 0.0 {
        s.scale
    } else {
        1.0
    };
    let min_phys_w = (MIN_WINDOW_SIZE.0 as f64 * scale).round() as u32;
    let min_phys_h = (MIN_WINDOW_SIZE.1 as f64 * scale).round() as u32;
    let clamped_size = (
        s.content_size.0.max(min_phys_w),
        s.content_size.1.max(min_phys_h),
    );
    let clamped_restore = s
        .restore
        .map(|(pos, (rw, rh))| (pos, (rw.max(min_phys_w), rh.max(min_phys_h))));
    Some(WindowPlacement {
        position: s.position,
        content_position: s.content_position,
        content_size: clamped_size,
        scale,
        maximized: s.maximized,
        minimized: false,
        full_screen: false,
        restore: clamped_restore,
        display: s.display,
        work_area: s.work_area,
    })
}

#[cfg(target_os = "windows")]
const RUN_REG_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(target_os = "windows")]
const STARTUP_APPROVED_REG_KEY: &str =
    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
#[cfg(target_os = "windows")]
const RUN_REG_VALUE: &str = "TokTally";
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(target_os = "windows")]
fn parse_startup_approved_disabled(reg_stdout: &str) -> bool {
    for line in reg_stdout.lines() {
        let trimmed = line.trim();
        if let Some(idx) = trimmed.find("REG_BINARY") {
            let hex = trimmed[idx + "REG_BINARY".len()..].trim();
            if hex.len() >= 2
                && let Ok(first_byte) = u8::from_str_radix(&hex[..2], 16)
            {
                // Windows Task Manager encodes disabled entries with odd status bytes (0x03/0x07),
                // whereas enabled entries start with 0x02 or 0x06.
                return (first_byte & 1) == 1;
            }
        }
    }
    false
}

/// Updates the per-user Windows Run registry key (no elevation required, no console flash).
pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        if enabled {
            let exe = std::env::current_exe().map_err(|e| format!("无法获取当前程序路径: {e}"))?;
            let cmd_val = format!("\"{}\" --minimized", exe.display());
            let out = Command::new("reg.exe")
                .args([
                    "add",
                    RUN_REG_KEY,
                    "/v",
                    RUN_REG_VALUE,
                    "/t",
                    "REG_SZ",
                    "/d",
                    &cmd_val,
                    "/f",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|e| format!("执行 reg.exe 失败: {e}"))?;
            if out.status.success() {
                // Clear any prior Task Manager disabled override so toggling ON in Settings takes effect.
                let _ = Command::new("reg.exe")
                    .args([
                        "delete",
                        STARTUP_APPROVED_REG_KEY,
                        "/v",
                        RUN_REG_VALUE,
                        "/f",
                    ])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output();
                logging::info(format!("Enabled launch-at-login: {cmd_val}"));
                Ok(())
            } else {
                let stderr = String::from_utf8_lossy(&out.stderr);
                Err(format!("写入开机自启失败: {}", stderr.trim()))
            }
        } else {
            let out = Command::new("reg.exe")
                .args(["delete", RUN_REG_KEY, "/v", RUN_REG_VALUE, "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|e| format!("执行 reg.exe 失败: {e}"))?;
            if out.status.success() {
                logging::info("Disabled launch-at-login");
                Ok(())
            } else {
                // Deleting a non-existent value returns exit code 1; treat already-absent as Ok.
                if !is_launch_at_login_enabled() {
                    Ok(())
                } else {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    Err(format!("移除开机自启失败: {}", stderr.trim()))
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = enabled;
        Ok(())
    }
}

pub fn is_launch_at_login_enabled() -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        let run_exists = Command::new("reg.exe")
            .args(["query", RUN_REG_KEY, "/v", RUN_REG_VALUE])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !run_exists {
            return false;
        }
        // Respect Task Manager's Startup Apps disabled toggle stored under StartupApproved\Run.
        if let Ok(out) = Command::new("reg.exe")
            .args(["query", STARTUP_APPROVED_REG_KEY, "/v", RUN_REG_VALUE])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            && out.status.success()
        {
            let stdout = String::from_utf8_lossy(&out.stdout);
            if parse_startup_approved_disabled(&stdout) {
                return false;
            }
        }
        true
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// If launch-at-login is ALREADY enabled in Windows Registry (and enabled in settings), refreshes
/// the target executable path after moving a portable EXE or upgrading. Never silently recreates
/// a Run entry that the user manually removed or disabled in Task Manager.
pub fn sync_launch_at_login_path_if_enabled(enabled_in_settings: bool) {
    if !enabled_in_settings || !is_launch_at_login_enabled() {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let expected = format!("\"{}\" --minimized", exe.display());
        let current = if expected.is_ascii() {
            Command::new("reg.exe")
                .args(["query", RUN_REG_KEY, "/v", RUN_REG_VALUE])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        } else {
            // Use UTF-8 PowerShell query for non-ASCII paths to avoid `reg.exe` ANSI codepage loss.
            Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "[Console]::OutputEncoding=[Text.UTF8Encoding]::new(); Get-ItemPropertyValue -Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run' -Name 'TokTally' -ErrorAction SilentlyContinue",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        };
        let Some(out) = current else {
            return;
        };
        if !out.contains(&expected)
            && let Err(e) = set_launch_at_login(true)
        {
            logging::warn(format!("Failed to refresh launch-at-login path: {e}"));
        }
    }
}

/// Opens an `https://` URL in the user's default browser without blocking the UI thread.
pub fn open_external_url(url: &str) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        let _ = Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", trimmed])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(trimmed).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(trimmed).spawn();
    }
}

/// Opens a local directory in the OS file manager (creates it first if missing).
pub fn open_folder(path: &std::path::Path) {
    let _ = fs::create_dir_all(path);
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_and_tooltip_format_cleanly() {
        let _tray_icon = build_tray_icon();
        let (bw, bh, brand_rgba) = rune::image::png_rgba_bytes_srgb(BRAND_PNG_64)
            .expect("embedded brand PNG should decode");
        assert_eq!((bw, bh), (64, 64));
        // Outer corner must stay fully transparent; center of icon body must be opaque.
        assert_eq!(brand_rgba[3], 0);
        assert_eq!(brand_rgba[(32 * 64 + 32) * 4 + 3], 255);
        assert_eq!(brand_icon_pixels().size(), (64, 64));

        let tip = format_tray_tooltip(178_150_000, 46.17, 633);
        assert_eq!(tip, "TokTally · 今日 178.15M · $46.17 (633 次)");
        assert_eq!(
            format_tray_tooltip(0, 0.0, 0),
            "TokTally · 今日暂无使用记录"
        );
    }

    #[test]
    fn window_placement_round_trips_and_rejects_minimized() {
        let normal = WindowPlacement {
            position: (120, 80),
            content_position: (128, 112),
            content_size: (1440, 900),
            scale: 1.0,
            maximized: false,
            minimized: false,
            full_screen: false,
            restore: None,
            display: Some(((0, 0), (1920, 1080))),
            work_area: Some(((0, 0), (1920, 1040))),
        };
        let saved = saved_from_placement(&normal).expect("valid placement should serialize");
        let restored = placement_from_saved(saved).expect("saved state should restore");
        assert_eq!(restored.position, (120, 80));
        assert_eq!(restored.content_size, (1440, 900));
        assert!(!restored.minimized);

        let minimized = WindowPlacement {
            minimized: true,
            ..normal
        };
        assert!(saved_from_placement(&minimized).is_none());

        // Overshrunk persisted size gets clamped up to MIN_WINDOW_SIZE.
        let tiny_saved = SavedWindowState {
            content_size: (200, 150),
            ..saved
        };
        let clamped = placement_from_saved(tiny_saved).unwrap();
        assert_eq!(clamped.content_size, (980, 640));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn startup_approved_binary_parser_detects_task_manager_disable() {
        let enabled_out = "\nHKEY_CURRENT_USER\\...\\StartupApproved\\Run\n    TokTally    REG_BINARY    020000000000000000000000\n";
        let disabled_out = "\nHKEY_CURRENT_USER\\...\\StartupApproved\\Run\n    TokTally    REG_BINARY    03000000A1B2C3D4E5F6D801\n";
        assert!(!parse_startup_approved_disabled(enabled_out));
        assert!(parse_startup_approved_disabled(disabled_out));
    }
}
