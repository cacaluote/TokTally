//! Embeds the multi-size TokTally brand icon (resource ID 1) and Windows
//! version metadata into `TokTally.exe` via the Windows SDK resource compiler.

fn main() {
    println!("cargo:rerun-if-changed=assets/toktally.ico");
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(target_os = "windows")]
    embed_windows_resources();
}

#[cfg(target_os = "windows")]
fn embed_windows_resources() {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico_path = manifest_dir.join("assets").join("toktally.ico");
    if !ico_path.exists() {
        println!(
            "cargo:warning=TokTally icon missing at {}",
            ico_path.display()
        );
        return;
    }

    let Some(rc_exe) = find_rc_exe() else {
        println!("cargo:warning=Windows rc.exe not found; building without embedded EXE icon");
        return;
    };

    let ico_rc = ico_path.to_string_lossy().replace('\\', "\\\\");
    let pkg_ver = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_owned());
    let parts: Vec<u16> = pkg_ver
        .split('.')
        .take(3)
        .map(|p| p.parse::<u16>().unwrap_or(0))
        .collect();
    let (maj, min, pat) = (
        *parts.first().unwrap_or(&0),
        *parts.get(1).unwrap_or(&1),
        *parts.get(2).unwrap_or(&0),
    );

    let rc_content = format!(
        r#"#pragma code_page(65001)
1 ICON "{ico_rc}"

1 VERSIONINFO
FILEVERSION {maj},{min},{pat},0
PRODUCTVERSION {maj},{min},{pat},0
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "TokTally"
            VALUE "FileDescription", "TokTally - Local Coding Agent Usage Analytics"
            VALUE "FileVersion", "{pkg_ver}.0"
            VALUE "InternalName", "TokTally"
            VALUE "OriginalFilename", "TokTally.exe"
            VALUE "ProductName", "TokTally"
            VALUE "ProductVersion", "{pkg_ver}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );

    let rc_file = out_dir.join("toktally.rc");
    let res_file = out_dir.join("toktally.res");
    std::fs::write(&rc_file, rc_content).expect("write toktally.rc");

    let status = Command::new(&rc_exe)
        .args(["/nologo", "/fo"])
        .arg(&res_file)
        .arg(&rc_file)
        .status();

    match status {
        Ok(s) if s.success() && Path::new(&res_file).exists() => {
            println!("cargo:rustc-link-arg-bin=TokTally={}", res_file.display());
        }
        Ok(s) => {
            println!("cargo:warning=rc.exe exited with {s}; skipping embedded EXE icon");
        }
        Err(e) => {
            println!("cargo:warning=Failed to invoke rc.exe ({e}); skipping embedded EXE icon");
        }
    }
}

#[cfg(target_os = "windows")]
fn find_rc_exe() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    use std::process::Command;

    if let Ok(out) = Command::new("where.exe").arg("rc.exe").output()
        && out.status.success()
        && let Some(first) = String::from_utf8_lossy(&out.stdout).lines().next()
    {
        let p = PathBuf::from(first.trim());
        if p.exists() {
            return Some(p);
        }
    }

    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(&kits)
        .ok()?
        .flatten()
        .map(|e| e.path().join("x64").join("rc.exe"))
        .filter(|p| p.exists())
        .collect();
    candidates.sort();
    candidates.pop()
}
