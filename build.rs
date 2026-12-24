//! Build script RC6 (T5): resource Windows digenerate dari versi Cargo
//! agar tidak pernah basi.
//! - `VS_FIXEDFILEINFO` FileVersion/ProductVersion + StringFileInfo
//!   (2.0.0-rc.7 -> 2.0.0.7) lewat file .rc di OUT_DIR.
//! - `assemblyIdentity` manifest disamakan ke versi numerik yang sama
//!   (sebelumnya tertinggal "0.1.0.0"); isi manifest lain (Per-Monitor
//!   DPI V2, Common Controls v6) diambil apa adanya dari
//!   assets/app.manifest.
//!   File assets/ tidak diubah; hasil generate ada di OUT_DIR.

use std::path::{Path, PathBuf};

fn numeric_version(version: &str) -> (u64, u64, u64, u64) {
    let version = version.trim().trim_start_matches('v');
    let (core, prerelease) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let mut parts = core.split('.').map(|part| part.parse::<u64>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    // "rc.6" / "rc6" -> komponen keempat 6 (selaras MSI ProductVersion).
    let fourth = prerelease
        .and_then(|pre| {
            pre.split('.').find_map(|part| {
                let digits: String = part.chars().filter(|ch| ch.is_ascii_digit()).collect();
                digits.parse::<u64>().ok()
            })
        })
        .unwrap_or(0);
    (major, minor, patch, fourth)
}

fn main() {
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/luke-capture.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" {
        return;
    }
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let (major, minor, patch, fourth) = numeric_version(&version);
    let numeric = format!("{major}.{minor}.{patch}.{fourth}");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR dari Cargo"));

    // Manifest: samakan assemblyIdentity, pertahankan sisanya.
    let manifest_source =
        std::fs::read_to_string("assets/app.manifest").expect("assets/app.manifest harus ada");
    let manifest = replace_assembly_identity_version(&manifest_source, &numeric);
    let manifest_path = out_dir.join("app.manifest");
    std::fs::write(&manifest_path, &manifest).expect("tulis manifest hasil generate");

    if std::env::consts::OS == "windows" {
        // .rc hasil generate: ikon + VERSIONINFO (VS_FIXEDFILEINFO).
        let icon = Path::new("assets/luke-capture.ico")
            .canonicalize()
            .expect("assets/luke-capture.ico harus ada");
        let icon_rc = icon.display().to_string().replace('\\', "/");
        let rc = format!(
            r#"#include <windows.h>
1 ICON "{icon_rc}"
VS_VERSION_INFO VERSIONINFO
 FILEVERSION {major},{minor},{patch},{fourth}
 PRODUCTVERSION {major},{minor},{patch},{fourth}
 FILEFLAGSMASK 0x3fL
#ifdef _DEBUG
 FILEFLAGS 0x1L
#else
 FILEFLAGS 0x0L
#endif
 FILEOS 0x40004L
 FILETYPE 0x1L
 FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "Lukman Nurhakim"
            VALUE "FileDescription", "Luke Capture - screenshot, recording, and editor"
            VALUE "FileVersion", "{numeric}"
            VALUE "InternalName", "LukeCapture"
            VALUE "LegalCopyright", "Copyright (c) Lukman Nurhakim. MIT License."
            VALUE "OriginalFilename", "LukeCapture.exe"
            VALUE "ProductName", "Luke Capture"
            VALUE "ProductVersion", "{numeric}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#
        );
        let rc_path = out_dir.join("app.rc");
        std::fs::write(&rc_path, rc).expect("tulis .rc hasil generate");
        embed_resource::compile(&rc_path, embed_resource::NONE)
            .manifest_optional()
            .expect("failed to embed Windows icon/version resource");
    }
    if target_env == "msvc" {
        let manifest = manifest_path
            .canonicalize()
            .expect("manifest hasil generate harus ada");
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
    }
}

/// Ganti hanya atribut version pada assemblyIdentity pertama (bukan
/// dependentAssembly Common-Controls 6.0.0.0).
fn replace_assembly_identity_version(manifest: &str, numeric: &str) -> String {
    let Some(identity_at) = manifest.find("<assemblyIdentity") else {
        return manifest.to_string();
    };
    let rest = &manifest[identity_at..];
    let Some(version_at) = rest.find("version=\"") else {
        return manifest.to_string();
    };
    let value_start = identity_at + version_at + "version=\"".len();
    let Some(value_end) = manifest[value_start..].find('"') else {
        return manifest.to_string();
    };
    let mut out = String::with_capacity(manifest.len());
    out.push_str(&manifest[..value_start]);
    out.push_str(numeric);
    out.push_str(&manifest[value_start + value_end..]);
    out
}
