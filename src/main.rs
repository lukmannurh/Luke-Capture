#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    // RC10: panic hook mencatat ke log (tanpa dialog menggantung).
    std::panic::set_hook(Box::new(|info| {
        luke_capture::logging::log(&format!("PANIC: {info}"));
    }));
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("Luke Capture: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Mode CLI yang dikenal. S1: flag asing / argumen rusak ditolak di
/// sini dengan pesan ke stderr + exit non-zero, TIDAK membuka dialog
/// GUI yang menggantung saat dipakai dari skrip/CI.
const KNOWN_MODES: &[&str] = &[
    "--help",
    "-h",
    "--hub",
    // RC9 M2: --settings berdiri sendiri langsung membuka
    // Pengaturan (sama seperti --hub --settings).
    "--settings",
    "--tray",
    "--toast",
    "--overlay",
    "--fullscreen",
    "--monitor",
    "--window",
    "--editor",
    "--pin",
    "--record",
    "--record-area",
    "--video-editor",
    "--review",
    "--list-monitors",
    "--list-windows",
    "--version",
    "--self-check",
    "--check-update",
    "--update-helper",
    "--portable-swap",
    "--encode-test",
    "--encode-test-video-only",
    "--encode-test-video-audio",
    "--encode-test-1366",
    "--thumbnail-test",
    "--trim-test",
    "--export-test",
    "--export-test-1366",
];

pub fn validate_cli(args: &[String]) -> Result<(), String> {
    let Some(mode) = args.first().map(String::as_str) else {
        return Ok(());
    };
    if !KNOWN_MODES.contains(&mode) {
        return Err(format!(
            "mode tidak dikenal: {mode}. Jalankan tanpa argumen untuk Control Hub, atau pakai --version / --self-check / --list-monitors / --list-windows."
        ));
    }
    // --monitor/--window membutuhkan indeks numerik >= 0 yang valid;
    // tanpa itu jangan tebak indeks 0 dan jangan buka dialog GUI.
    if matches!(mode, "--monitor" | "--window") {
        match args.get(1) {
            None => return Err(format!("{mode} membutuhkan nomor indeks, mis. {mode} 0")),
            Some(value) if value.parse::<usize>().is_err() => {
                return Err(format!(
                    "indeks {mode} tidak valid: {value} (harus angka >= 0)"
                ));
            }
            _ => {}
        }
    }
    // --review membuka ulang Layar Review untuk satu berkas MP4
    // (mis. sisa temp pasca-Stop); tanpa path jangan tebak berkas.
    if mode == "--review" && args.get(1).is_none() {
        return Err("--review membutuhkan path berkas MP4".to_string());
    }
    if mode == "--thumbnail-test" && (args.get(1).is_none() || args.get(2).is_none()) {
        return Err("--thumbnail-test membutuhkan <file.mp4> <out.png>".to_string());
    }
    if mode == "--trim-test" && args.get(1).is_none() {
        return Err("--trim-test membutuhkan <file.mp4>".to_string());
    }
    if matches!(mode, "--export-test" | "--export-test-1366") && args.get(1).is_none() {
        return Err("--export-test membutuhkan <out.mp4>".to_string());
    }
    if mode == "--hub"
        && let Some(extra) = args.get(1)
        && !matches!(extra.as_str(), "--settings" | "--record")
    {
        return Err(format!("argumen --hub tidak dikenal: {extra}"));
    }
    // RC10: aritas semua mode divalidasi.
    let required: usize = match mode {
        "--toast" | "--thumbnail-test" | "--update-helper" | "--portable-swap" => 2,
        "--monitor"
        | "--window"
        | "--review"
        | "--trim-test"
        | "--export-test"
        | "--export-test-1366"
        | "--encode-test"
        | "--encode-test-video-only"
        | "--encode-test-video-audio"
        | "--encode-test-1366" => 1,
        _ => 0,
    };
    if args.len() - 1 < required {
        return Err(format!(
            "{mode} membutuhkan {required} argumen, diterima {}",
            args.len() - 1
        ));
    }
    Ok(())
}

fn run(args: &[String]) -> Result<(), String> {
    validate_cli(args)?;
    // RC9 M4: helper pembaruan lama di %TEMP% dibersihkan pada
    // start berikutnya (helper berjalan tidak bisa menghapus
    // dirinya sendiri di Windows). Best-effort, satu stat+unlink.
    luke_capture::updater::cleanup_stale_update_helper();
    // Mode updater ditangani di sini (lintas platform) sebelum delegasi
    // ke app Windows, agar helper tidak membuka tray/hub.
    match args.first().map(String::as_str) {
        Some("--help" | "-h") => {
            println!(
                "Luke Capture {}\n\nPenggunaan: LukeCapture.exe [mode]\nMode: --hub --settings --tray --overlay --fullscreen --monitor <n> --window <n> --editor [file] --pin [file] --record --record-area --video-editor [file] --review <file.mp4> --list-monitors --list-windows --version --self-check --check-update",
                env!("CARGO_PKG_VERSION")
            );
            return Ok(());
        }
        Some("--check-update") => return check_update(args.get(1).map(String::as_str)),
        Some("--update-helper") => {
            let setup = args
                .get(1)
                .map(PathBuf::from)
                .ok_or("--update-helper membutuhkan path setup")?;
            let app_exe = args
                .get(2)
                .map(PathBuf::from)
                .ok_or("--update-helper membutuhkan path aplikasi")?;
            return luke_capture::updater::run_update_helper_with_hash(
                &setup,
                &app_exe,
                args.get(3).map(String::as_str),
            );
        }
        Some("--portable-swap") => {
            let staged = args
                .get(1)
                .map(PathBuf::from)
                .ok_or("--portable-swap membutuhkan path exe baru")?;
            let app_exe = args
                .get(2)
                .map(PathBuf::from)
                .ok_or("--portable-swap membutuhkan path aplikasi")?;
            return luke_capture::updater::run_portable_swap(&staged, &app_exe);
        }
        _ => {}
    }
    // Mode headless murni: stdout/stderr + exit code, tanpa dialog GUI.
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("Luke Capture {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("--self-check") => {
            for line in luke_capture::self_check::run()? {
                println!("{line}");
            }
            return Ok(());
        }
        _ => {}
    }
    #[cfg(windows)]
    {
        luke_capture::app::windows::run(args)
    }
    #[cfg(not(windows))]
    {
        // S2: bedakan "0 jendela" (hasil enumerasi sah di Windows) dari
        // error enumerasi; di platform ini enumerasi memang gagal.
        if matches!(
            args.first().map(String::as_str),
            Some("--list-windows" | "--list-monitors")
        ) {
            return Err(
                "enumerasi jendela/monitor gagal: hanya tersedia pada build Windows (ini bukan hasil 0 jendela)."
                    .to_string(),
            );
        }
        Err("Luke Capture adalah aplikasi Windows. Di Linux hanya library dan unit test yang dijalankan.".to_string())
    }
}

/// `LukeCapture.exe --check-update [stable|pre-release]`
/// Tanpa argumen kanal memakai `update_channel` dari config.toml.
/// Hanya memeriksa; tidak mengunduh/memasang apa pun.
fn check_update(channel_arg: Option<&str>) -> Result<(), String> {
    let channel = match channel_arg {
        Some(value) => luke_capture::config::UpdateChannel::parse(value)
            .ok_or_else(|| format!("kanal tidak dikenal: {value} (stable|pre-release)"))?,
        None => {
            // K1: config rusak tidak ditimpa dan tidak diam-diam dianggap
            // default; .bak dibuat, peringatan ke stderr, kanal default
            // hanya dipakai di memori untuk cek ini.
            let path = luke_capture::config::default_config_path();
            let load = luke_capture::config::Config::load_or_report(&path);
            if let Some(message) = load.dialog_message() {
                eprintln!("Luke Capture: {message}");
            }
            load.config_or_default_in_memory().update_channel
        }
    };
    let current = luke_capture::updater::Version::current();
    match luke_capture::updater::check_for_update(channel) {
        // RC7 1.2: stable 404 = pesan tenang, exit 0, bukan error.
        Ok(luke_capture::updater::UpdateCheck::NoStableRelease) => {
            println!("{}", luke_capture::updater::NO_STABLE_RELEASE_MESSAGE);
            Ok(())
        }
        Ok(luke_capture::updater::UpdateCheck::Available(release)) => {
            println!(
                "Pembaruan tersedia: {} (sekarang {}, kanal {})",
                release.tag,
                current,
                channel.as_str()
            );
            luke_capture::logging::log(&format!(
                "check-update channel={} available={}",
                channel.as_str(),
                release.tag
            ));
            Ok(())
        }
        Ok(luke_capture::updater::UpdateCheck::UpToDate) => {
            println!(
                "Sudah versi terbaru: {} (kanal {})",
                current,
                channel.as_str()
            );
            Ok(())
        }
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn cli_unknown_flag_is_rejected_without_gui() {
        assert!(validate_cli(&args(&["--bogus-flag"])).is_err());
        assert!(validate_cli(&args(&["--window"])).is_err());
        assert!(validate_cli(&args(&["--window", "abc"])).is_err());
        assert!(validate_cli(&args(&["--window", "-1"])).is_err());
        assert!(validate_cli(&args(&["--monitor", "1.5"])).is_err());
        assert!(validate_cli(&args(&["--hub", "--bogus"])).is_err());
    }

    #[test]
    fn cli_known_modes_pass_validation() {
        assert!(validate_cli(&args(&[])).is_ok());
        assert!(validate_cli(&args(&["--version"])).is_ok());
        assert!(validate_cli(&args(&["--list-windows"])).is_ok());
        assert!(validate_cli(&args(&["--window", "0"])).is_ok());
        assert!(validate_cli(&args(&["--hub", "--settings"])).is_ok());
        // RC9 M2: --settings sendiri sah, membuka Pengaturan.
        assert!(validate_cli(&args(&["--settings"])).is_ok());
        assert!(validate_cli(&args(&["--check-update", "stable"])).is_ok());
        assert!(validate_cli(&args(&["--review", "hasil.mp4"])).is_ok());
        assert!(validate_cli(&args(&["--export-test", "--export-test-1366", "hasil.mp4"])).is_ok());
        assert!(validate_cli(&args(&["--export-test"])).is_err());
        assert!(validate_cli(&args(&["--review"])).is_err());
    }
}
