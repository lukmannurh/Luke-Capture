#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("Luke Capture: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    // Mode updater ditangani di sini (lintas platform) sebelum delegasi
    // ke app Windows, agar helper tidak membuka tray/hub.
    match args.first().map(String::as_str) {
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
            return luke_capture::updater::run_update_helper(&setup, &app_exe);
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
    #[cfg(windows)]
    {
        luke_capture::app::windows::run(args)
    }
    #[cfg(not(windows))]
    {
        let _ = args;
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
            let config =
                luke_capture::config::Config::load(&luke_capture::config::default_config_path())
                    .unwrap_or_default();
            config.update_channel
        }
    };
    let current = luke_capture::updater::Version::current();
    match luke_capture::updater::check_for_update(channel) {
        Ok(Some(release)) => {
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
        Ok(None) => {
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
