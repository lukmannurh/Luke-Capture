#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // RC10/B18-N6: panic hook mencatat ke log beserta mode
    // start proses ini (tanpa dialog menggantung).
    let panic_mode = args.first().cloned();
    std::panic::set_hook(Box::new(move |info| {
        luke_capture::logging::log(&format!("PANIC mode={panic_mode:?}: {info}"));
    }));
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
    "--export-test-speed",
];

/// `B12-N2`: teks `--help` dibangkitkan dari satu tabel, bukan string
/// tangan yang tertinggal saat mode baru ditambah.
struct ModeHelp {
    mode: &'static str,
    argument: Option<&'static str>,
    description: &'static str,
    /// Mode uji/CI: tetap dicantumkan, ditandai `[internal]`.
    internal: bool,
}

const MODE_HELP: &[ModeHelp] = &[
    ModeHelp {
        mode: "--help",
        argument: Some("-h"),
        description: "Tampilkan bantuan ini",
        internal: false,
    },
    ModeHelp {
        mode: "--hub",
        argument: None,
        description: "Control Hub (default tanpa argumen)",
        internal: false,
    },
    ModeHelp {
        mode: "--settings",
        argument: None,
        description: "Buka Pengaturan",
        internal: false,
    },
    ModeHelp {
        mode: "--tray",
        argument: None,
        description: "Mulai langsung ke tray",
        internal: false,
    },
    ModeHelp {
        mode: "--toast",
        argument: None,
        description: "Tampilkan toast singkat",
        internal: false,
    },
    ModeHelp {
        mode: "--overlay",
        argument: None,
        description: "Pilih area di layar",
        internal: false,
    },
    ModeHelp {
        mode: "--fullscreen",
        argument: None,
        description: "Tangkap seluruh layar",
        internal: false,
    },
    ModeHelp {
        mode: "--monitor",
        argument: Some("<n>"),
        description: "Tangkap monitor ke-n",
        internal: false,
    },
    ModeHelp {
        mode: "--window",
        argument: Some("<n>"),
        description: "Tangkap jendela ke-n",
        internal: false,
    },
    ModeHelp {
        mode: "--editor",
        argument: Some("[file]"),
        description: "Editor gambar",
        internal: false,
    },
    ModeHelp {
        mode: "--pin",
        argument: Some("<file>"),
        description: "Sematkan gambar di layar",
        internal: false,
    },
    ModeHelp {
        mode: "--record",
        argument: None,
        description: "Rekam seluruh layar",
        internal: false,
    },
    ModeHelp {
        mode: "--record-area",
        argument: None,
        description: "Rekam area pilihan",
        internal: false,
    },
    ModeHelp {
        mode: "--video-editor",
        argument: Some("[file]"),
        description: "Editor video",
        internal: false,
    },
    ModeHelp {
        mode: "--review",
        argument: Some("<file.mp4>"),
        description: "Review rekaman",
        internal: false,
    },
    ModeHelp {
        mode: "--list-monitors",
        argument: None,
        description: "Cetak daftar monitor",
        internal: false,
    },
    ModeHelp {
        mode: "--list-windows",
        argument: None,
        description: "Cetak daftar jendela",
        internal: false,
    },
    ModeHelp {
        mode: "--version",
        argument: None,
        description: "Cetak versi",
        internal: false,
    },
    ModeHelp {
        mode: "--self-check",
        argument: None,
        description: "Periksa lingkungan lokal",
        internal: false,
    },
    ModeHelp {
        mode: "--check-update",
        argument: None,
        description: "Periksa pembaruan",
        internal: false,
    },
    ModeHelp {
        mode: "--update-helper",
        argument: Some("<setup> <app> <sha256>"),
        description: "Helper pembaruan",
        internal: true,
    },
    ModeHelp {
        mode: "--portable-swap",
        argument: None,
        description: "Tukar binari portable",
        internal: true,
    },
    ModeHelp {
        mode: "--encode-test",
        argument: None,
        description: "Uji encoder video+audio",
        internal: true,
    },
    ModeHelp {
        mode: "--encode-test-video-only",
        argument: None,
        description: "Uji encoder video saja",
        internal: true,
    },
    ModeHelp {
        mode: "--encode-test-video-audio",
        argument: None,
        description: "Uji encoder video+audio",
        internal: true,
    },
    ModeHelp {
        mode: "--encode-test-1366",
        argument: None,
        description: "Uji encoder 1366x768",
        internal: true,
    },
    ModeHelp {
        mode: "--thumbnail-test",
        argument: None,
        description: "Uji pembuatan thumbnail",
        internal: true,
    },
    ModeHelp {
        mode: "--trim-test",
        argument: None,
        description: "Uji pemotongan klip",
        internal: true,
    },
    ModeHelp {
        mode: "--export-test",
        argument: None,
        description: "Uji ekspor video",
        internal: true,
    },
    ModeHelp {
        mode: "--export-test-1366",
        argument: None,
        description: "Uji ekspor 1366x768",
        internal: true,
    },
    ModeHelp {
        mode: "--export-test-speed",
        argument: None,
        description: "Uji ekspor dengan perubahan kecepatan",
        internal: true,
    },
];

/// `B12-N2`: teks `--help` dibangkitkan dari satu tabel, bukan string
/// tangan yang tertinggal saat mode baru ditambah.
struct ModeHelp {
    mode: &'static str,
    argument: Option<&'static str>,
    description: &'static str,
    /// Mode uji/CI: tetap dicantumkan, ditandai `[internal]`.
    internal: bool,
}

const MODE_HELP: &[ModeHelp] = &[
    ModeHelp {
        mode: "--help",
        argument: Some("-h"),
        description: "Tampilkan bantuan ini",
        internal: false,
    },
    ModeHelp {
        mode: "--hub",
        argument: None,
        description: "Control Hub (default tanpa argumen)",
        internal: false,
    },
    ModeHelp {
        mode: "--settings",
        argument: None,
        description: "Buka Pengaturan",
        internal: false,
    },
    ModeHelp {
        mode: "--tray",
        argument: None,
        description: "Mulai langsung ke tray",
        internal: false,
    },
    ModeHelp {
        mode: "--toast",
        argument: None,
        description: "Tampilkan toast singkat",
        internal: false,
    },
    ModeHelp {
        mode: "--overlay",
        argument: None,
        description: "Pilih area di layar",
        internal: false,
    },
    ModeHelp {
        mode: "--fullscreen",
        argument: None,
        description: "Tangkap seluruh layar",
        internal: false,
    },
    ModeHelp {
        mode: "--monitor",
        argument: Some("<n>"),
        description: "Tangkap monitor ke-n",
        internal: false,
    },
    ModeHelp {
        mode: "--window",
        argument: Some("<n>"),
        description: "Tangkap jendela ke-n",
        internal: false,
    },
    ModeHelp {
        mode: "--editor",
        argument: Some("[file]"),
        description: "Editor gambar",
        internal: false,
    },
    ModeHelp {
        mode: "--pin",
        argument: Some("<file>"),
        description: "Sematkan gambar di layar",
        internal: false,
    },
    ModeHelp {
        mode: "--record",
        argument: None,
        description: "Rekam seluruh layar",
        internal: false,
    },
    ModeHelp {
        mode: "--record-area",
        argument: None,
        description: "Rekam area pilihan",
        internal: false,
    },
    ModeHelp {
        mode: "--video-editor",
        argument: Some("[file]"),
        description: "Editor video",
        internal: false,
    },
    ModeHelp {
        mode: "--review",
        argument: Some("<file.mp4>"),
        description: "Review rekaman",
        internal: false,
    },
    ModeHelp {
        mode: "--list-monitors",
        argument: None,
        description: "Cetak daftar monitor",
        internal: false,
    },
    ModeHelp {
        mode: "--list-windows",
        argument: None,
        description: "Cetak daftar jendela",
        internal: false,
    },
    ModeHelp {
        mode: "--version",
        argument: None,
        description: "Cetak versi",
        internal: false,
    },
    ModeHelp {
        mode: "--self-check",
        argument: None,
        description: "Periksa lingkungan lokal",
        internal: false,
    },
    ModeHelp {
        mode: "--check-update",
        argument: None,
        description: "Periksa pembaruan",
        internal: false,
    },
    ModeHelp {
        mode: "--update-helper",
        argument: Some("<setup> <app> <sha256>"),
        description: "Helper pembaruan",
        internal: true,
    },
    ModeHelp {
        mode: "--portable-swap",
        argument: None,
        description: "Tukar binari portable",
        internal: true,
    },
    ModeHelp {
        mode: "--encode-test",
        argument: None,
        description: "Uji encoder video+audio",
        internal: true,
    },
    ModeHelp {
        mode: "--encode-test-video-only",
        argument: None,
        description: "Uji encoder video saja",
        internal: true,
    },
    ModeHelp {
        mode: "--encode-test-video-audio",
        argument: None,
        description: "Uji encoder video+audio",
        internal: true,
    },
    ModeHelp {
        mode: "--encode-test-1366",
        argument: None,
        description: "Uji encoder 1366x768",
        internal: true,
    },
    ModeHelp {
        mode: "--thumbnail-test",
        argument: None,
        description: "Uji pembuatan thumbnail",
        internal: true,
    },
    ModeHelp {
        mode: "--trim-test",
        argument: None,
        description: "Uji pemotongan klip",
        internal: true,
    },
    ModeHelp {
        mode: "--export-test",
        argument: None,
        description: "Uji ekspor video",
        internal: true,
    },
    ModeHelp {
        mode: "--export-test-1366",
        argument: None,
        description: "Uji ekspor 1366x768",
        internal: true,
    },
    ModeHelp {
        mode: "--export-test-speed",
        argument: None,
        description: "Uji ekspor dengan perubahan kecepatan",
        internal: true,
    },
];

/// Teks bantuan. Setiap mode di `KNOWN_MODES` wajib muncul di sini;
/// tes `help_menyebut_semua_mode` menjaga hal itu.
pub fn help_text(version: &str) -> String {
    let mut text = format!("Luke Capture {version}\n\nPenggunaan: LukeCapture.exe [mode]\n\nMode:");
    for entry in MODE_HELP {
        let argument = entry.argument.map(|a| format!(" {a}")).unwrap_or_default();
        let tag = if entry.internal { " [internal]" } else { "" };
        text.push_str(&format!(
            "\n  {}{}{}\n      {}",
            entry.mode, argument, tag, entry.description
        ));
    }
    text.push_str("\n\nTanpa argumen: Control Hub.");
    text
}

pub fn validate_cli(args: &[String]) -> Result<(), String> {
    let Some(mode) = args.first().map(String::as_str) else {
        return Ok(());
    };
    if !KNOWN_MODES.contains(&mode) {
        return Err(luke_capture::config::tr_format(
            "mode tidak dikenal: {}. Jalankan tanpa argumen untuk Control Hub, atau pakai --version / --self-check / --list-monitors / --list-windows.",
            "unknown mode: {}. Run without arguments for the Control Hub, or use --version / --self-check / --list-monitors / --list-windows.",
            &[mode],
        ));
    }
    // --monitor/--window membutuhkan indeks numerik >= 0 yang valid;
    // tanpa itu jangan tebak indeks 0 dan jangan buka dialog GUI.
    if matches!(mode, "--monitor" | "--window") {
        match args.get(1) {
            None => {
                return Err(luke_capture::config::tr_format(
                    "{} membutuhkan nomor indeks, mis. {} 0",
                    "{} requires an index number, e.g. {} 0",
                    &[mode, mode],
                ));
            }
            Some(value) if value.parse::<usize>().is_err() => {
                return Err(luke_capture::config::tr_format(
                    "indeks {} tidak valid: {} (harus angka >= 0)",
                    "invalid {} index: {} (must be a number >= 0)",
                    &[mode, value],
                ));
            }
            _ => {}
        }
    }
    // --review membuka ulang Layar Review untuk satu berkas MP4
    // (mis. sisa temp pasca-Stop); tanpa path jangan tebak berkas.
    if mode == "--review" && args.get(1).is_none() {
        return Err(luke_capture::config::tr(
            "--review membutuhkan path berkas MP4",
            "--review requires an MP4 file path",
        )
        .to_string());
    }
    // S173: --pin tanpa argumen dulu exit 0 diam-diam (picker
    // batal = sukses). Sekarang wajib path gambar, exit 1.
    if mode == "--pin" && args.get(1).is_none() {
        return Err(format!(
            "--pin {}",
            luke_capture::config::tr("membutuhkan path gambar", "requires an image path")
        ));
    }
    if mode == "--thumbnail-test" && (args.get(1).is_none() || args.get(2).is_none()) {
        return Err(luke_capture::config::tr(
            "--thumbnail-test membutuhkan <file.mp4> <out.png>",
            "--thumbnail-test requires <file.mp4> <out.png>",
        )
        .to_string());
    }
    if mode == "--trim-test" && args.get(1).is_none() {
        return Err(luke_capture::config::tr(
            "--trim-test membutuhkan <file.mp4>",
            "--trim-test requires <file.mp4>",
        )
        .to_string());
    }
    // RC11: --export-test-speed <0.5|1.5|2.0> <out.mp4>, aritas
    // persis 2 dan kecepatan persis tiga nilai itu; selain itu
    // error dwibahasa + exit 1 (main), tanpa dialog GUI.
    if mode == "--export-test-speed" {
        let valid = args.len() == 3
            && matches!(args.get(1).map(String::as_str), Some("0.5" | "1.5" | "2.0"));
        if !valid {
            return Err(luke_capture::config::tr(
                "--export-test-speed membutuhkan <0.5|1.5|2.0> <out.mp4>",
                "--export-test-speed requires <0.5|1.5|2.0> <out.mp4>",
            )
            .to_string());
        }
    }
    if matches!(mode, "--export-test" | "--export-test-1366") && args.get(1).is_none() {
        return Err(luke_capture::config::tr(
            "--export-test membutuhkan <out.mp4>",
            "--export-test requires <out.mp4>",
        )
        .to_string());
    }
    if mode == "--hub"
        && let Some(extra) = args.get(1)
        && !matches!(extra.as_str(), "--settings" | "--record")
    {
        return Err(luke_capture::config::tr_format(
            "argumen --hub tidak dikenal: {}",
            "unknown --hub argument: {}",
            &[extra],
        ));
    }
    // RC10: aritas semua mode divalidasi.
    let required: usize = match mode {
        "--toast"
        | "--thumbnail-test"
        | "--update-helper"
        | "--portable-swap"
        | "--export-test-speed" => 2,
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
        return Err(luke_capture::config::tr_format(
            "{} membutuhkan {} argumen, diterima {}",
            "{} requires {} arguments, got {}",
            &[mode, &required.to_string(), &(args.len() - 1).to_string()],
        ));
    }
    Ok(())
}

fn run(args: &[String]) -> Result<(), String> {
    // B18-N6: mode start dicatat untuk SEMUA mode (termasuk
    // --editor/--hub dan mode tidak dikenal) sebelum validasi,
    // agar log membuktikan proses mana yang benar-benar jalan.
    luke_capture::logging::log(&format!(
        "start mode={:?}",
        args.first().map(String::as_str)
    ));
    validate_cli(args)?;
    // RC9 M4: helper pembaruan lama di %TEMP% dibersihkan pada
    // start berikutnya (helper berjalan tidak bisa menghapus
    // dirinya sendiri di Windows). Best-effort, satu stat+unlink.
    luke_capture::updater::cleanup_stale_update_helper();
    // Mode updater ditangani di sini (lintas platform) sebelum delegasi
    // ke app Windows, agar helper tidak membuka tray/hub.
    match args.first().map(String::as_str) {
        Some("--help" | "-h") => {
            print!("{}", help_text(env!("CARGO_PKG_VERSION")));
            return Ok(());
        }
        Some("--check-update") => return check_update(args.get(1).map(String::as_str)),
        Some("--update-helper") => {
            let setup = args
                .get(1)
                .map(PathBuf::from)
                .ok_or(luke_capture::config::tr(
                    "--update-helper membutuhkan path setup",
                    "--update-helper requires a setup path",
                ))?;
            let app_exe = args
                .get(2)
                .map(PathBuf::from)
                .ok_or(luke_capture::config::tr(
                    "--update-helper membutuhkan path aplikasi",
                    "--update-helper requires an application path",
                ))?;
            let expected_sha256 =
                args.get(3)
                    .map(String::as_str)
                    .ok_or(luke_capture::config::tr(
                        "--update-helper membutuhkan hash SHA-256 setup",
                        "--update-helper requires the setup SHA-256",
                    ))?;
            return luke_capture::updater::run_update_helper_with_hash(
                &setup,
                &app_exe,
                expected_sha256,
            );
        }
        Some("--portable-swap") => {
            let staged = args
                .get(1)
                .map(PathBuf::from)
                .ok_or(luke_capture::config::tr(
                    "--portable-swap membutuhkan path exe baru",
                    "--portable-swap requires a new exe path",
                ))?;
            let app_exe = args
                .get(2)
                .map(PathBuf::from)
                .ok_or(luke_capture::config::tr(
                    "--portable-swap membutuhkan path aplikasi",
                    "--portable-swap requires an application path",
                ))?;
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
            return Err(luke_capture::config::tr(
                "enumerasi jendela/monitor gagal: hanya tersedia pada build Windows (ini bukan hasil 0 jendela).",
                "window/monitor enumeration failed: only available in the Windows build (this is not a 0-window result).",
            )
            .to_string());
        }
        Err(luke_capture::config::tr(
            "Luke Capture adalah aplikasi Windows. Di Linux hanya library dan unit test yang dijalankan.",
            "Luke Capture is a Windows application. On Linux only the library and unit tests run.",
        )
        .to_string())
    }
}

/// `LukeCapture.exe --check-update [stable|pre-release]`
/// Tanpa argumen kanal memakai `update_channel` dari config.toml.
/// Hanya memeriksa; tidak mengunduh/memasang apa pun.
fn check_update(channel_arg: Option<&str>) -> Result<(), String> {
    let channel = match channel_arg {
        Some(value) => luke_capture::config::UpdateChannel::parse(value).ok_or_else(|| {
            luke_capture::config::tr_format(
                "kanal tidak dikenal: {} (stable|pre-release)",
                "unknown channel: {} (stable|pre-release)",
                &[value],
            )
        })?,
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
        // RC11: --export-test-speed aritas + nilai persis.
        for speed in ["0.5", "1.5", "2.0"] {
            assert!(validate_cli(&args(&["--export-test-speed", speed, "hasil.mp4"])).is_ok());
        }
        assert!(validate_cli(&args(&["--export-test-speed"])).is_err());
        assert!(validate_cli(&args(&["--export-test-speed", "1.5"])).is_err());
        assert!(validate_cli(&args(&["--export-test-speed", "1.0", "hasil.mp4"])).is_err());
        assert!(validate_cli(&args(&["--export-test-speed", "2", "hasil.mp4"])).is_err());
        assert!(
            validate_cli(&args(&["--export-test-speed", "1.5", "hasil.mp4", "extra"])).is_err()
        );
        assert!(validate_cli(&args(&["--review"])).is_err());
        // S173: --pin tanpa path gambar ditolak (exit 1 di main).
        let pin_error = validate_cli(&args(&["--pin"])).unwrap_err();
        assert!(
            pin_error.contains("membutuhkan path gambar")
                || pin_error.contains("requires an image path"),
            "{pin_error}"
        );
        assert!(validate_cli(&args(&["--pin", "gambar.png"])).is_ok());
    }
}

#[cfg(test)]
mod rc12_help_tests {
    use super::*;

    #[test]
    fn help_menyebut_semua_mode() {
        let text = help_text("2.0.0-rc.12");
        for mode in KNOWN_MODES {
            assert!(text.contains(mode), "mode {mode} tidak ada di --help");
        }
        assert!(text.contains("2.0.0-rc.12"));
    }

    #[test]
    fn tabel_help_tidak_memuat_mode_asing() {
        for entry in MODE_HELP {
            assert!(
                KNOWN_MODES.contains(&entry.mode),
                "tabel help memuat mode yang tidak dikenal: {}",
                entry.mode
            );
        }
    }
}
