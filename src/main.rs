#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    // args_os, never env::args: a non-Unicode argument (a path with
    // unpaired surrogates) must not panic the process. Path-taking
    // helper modes read the raw OsString; other modes get a lossy
    // copy for validation and are rejected below if lossy changed
    // anything, instead of silently mangling a path.
    let raw_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let args: Vec<String> = raw_args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    // RC10/B18-N6: panic hook mencatat ke log beserta mode
    // start proses ini (tanpa dialog menggantung). An unknown first
    // argument may be a private path, so only known modes are logged.
    let panic_mode = args
        .first()
        .filter(|mode| KNOWN_MODES.contains(&mode.as_str()))
        .cloned();
    std::panic::set_hook(Box::new(move |info| {
        luke_capture::logging::log(&format!("PANIC mode={panic_mode:?}: {info}"));
    }));
    match run(&args, &raw_args) {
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
    "--delay",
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
    "--remove-owned-run-value",
];

/// `B12-N2`: teks `--help` dibangkitkan dari satu tabel, bukan string
/// tangan yang tertinggal saat mode baru ditambah.
struct ModeHelp {
    mode: &'static str,
    argument: Option<&'static str>,
    description_id: &'static str,
    description: &'static str,
    /// Mode uji/CI: tetap dicantumkan, ditandai `[internal]`.
    internal: bool,
}

const MODE_HELP: &[ModeHelp] = &[
    ModeHelp {
        mode: "--help",
        argument: Some("-h"),
        description_id: "Tampilkan bantuan ini",
        description: "Show this help",
        internal: false,
    },
    ModeHelp {
        mode: "--hub",
        argument: Some("[--settings|--record]"),
        description_id: "Control Hub (default tanpa argumen)",
        description: "Control Hub (default with no arguments)",
        internal: false,
    },
    ModeHelp {
        mode: "--settings",
        argument: None,
        description_id: "Buka Pengaturan",
        description: "Open Settings",
        internal: false,
    },
    ModeHelp {
        mode: "--tray",
        argument: None,
        description_id: "Mulai langsung di tray",
        description: "Start directly in the tray",
        internal: false,
    },
    ModeHelp {
        mode: "--toast",
        argument: Some("<title> <message>"),
        description_id: "Tampilkan toast singkat",
        description: "Show a short toast",
        internal: false,
    },
    ModeHelp {
        mode: "--overlay",
        argument: None,
        description_id: "Pilih area di layar",
        description: "Select an area on screen",
        internal: false,
    },
    ModeHelp {
        mode: "--delay",
        argument: Some("<seconds> <capture-mode>"),
        description_id: "Tunggu N detik sebelum mode tangkap (awalan mode tangkap)",
        description: "Wait N seconds before capture (prefix for a capture mode)",
        internal: false,
    },
    ModeHelp {
        mode: "--fullscreen",
        argument: None,
        description_id: "Tangkap layar penuh",
        description: "Capture the full screen",
        internal: false,
    },
    ModeHelp {
        mode: "--monitor",
        argument: Some("<n>"),
        description_id: "Tangkap monitor n",
        description: "Capture monitor n",
        internal: false,
    },
    ModeHelp {
        mode: "--window",
        argument: Some("<n>"),
        description_id: "Tangkap jendela n",
        description: "Capture window n",
        internal: false,
    },
    ModeHelp {
        mode: "--editor",
        argument: Some("[file]"),
        description_id: "Editor gambar",
        description: "Image editor",
        internal: false,
    },
    ModeHelp {
        mode: "--pin",
        argument: Some("<file>"),
        description_id: "Sematkan gambar di layar",
        description: "Pin an image on screen",
        internal: false,
    },
    ModeHelp {
        mode: "--record",
        argument: Some("[x y width height] [--ask-save]"),
        description_id: "Rekam layar penuh",
        description: "Record the full screen",
        internal: false,
    },
    ModeHelp {
        mode: "--record-area",
        argument: Some("[--ask-save]"),
        description_id: "Rekam area terpilih",
        description: "Record a selected area",
        internal: false,
    },
    ModeHelp {
        mode: "--video-editor",
        argument: Some("[file] [--from-review] [--saved]"),
        description_id: "Editor video",
        description: "Video editor",
        internal: false,
    },
    ModeHelp {
        mode: "--review",
        argument: Some("<file.mp4> [--saved]"),
        description_id: "Tinjau rekaman",
        description: "Review a recording",
        internal: false,
    },
    ModeHelp {
        mode: "--list-monitors",
        argument: None,
        description_id: "Cetak daftar monitor",
        description: "Print the monitor list",
        internal: false,
    },
    ModeHelp {
        mode: "--list-windows",
        argument: None,
        description_id: "Cetak daftar jendela",
        description: "Print the window list",
        internal: false,
    },
    ModeHelp {
        mode: "--version",
        argument: None,
        description_id: "Cetak versi",
        description: "Print the version",
        internal: false,
    },
    ModeHelp {
        mode: "--self-check",
        argument: None,
        description_id: "Periksa lingkungan lokal",
        description: "Check the local environment",
        internal: false,
    },
    ModeHelp {
        mode: "--check-update",
        argument: Some("[stable|pre-release]"),
        description_id: "Periksa pembaruan",
        description: "Check for updates",
        internal: false,
    },
    ModeHelp {
        mode: "--update-helper",
        argument: Some("<setup> <app> <sha256>"),
        description_id: "Helper pembaruan",
        description: "Update helper",
        internal: true,
    },
    ModeHelp {
        mode: "--portable-swap",
        argument: Some("<staged> <app> <sha256>"),
        description_id: "Tukar biner portable",
        description: "Swap the portable binary",
        internal: true,
    },
    ModeHelp {
        mode: "--encode-test",
        argument: Some("<out.mp4>"),
        description_id: "Uji encoder video dan audio",
        description: "Test the video and audio encoder",
        internal: true,
    },
    ModeHelp {
        mode: "--encode-test-video-only",
        argument: Some("<out.mp4>"),
        description_id: "Uji encoder video saja",
        description: "Test the video-only encoder",
        internal: true,
    },
    ModeHelp {
        mode: "--encode-test-video-audio",
        argument: Some("<out.mp4>"),
        description_id: "Uji encoder video dan audio",
        description: "Test the video and audio encoder",
        internal: true,
    },
    ModeHelp {
        mode: "--encode-test-1366",
        argument: Some("<out.mp4>"),
        description_id: "Uji encoder 1366x768",
        description: "Test the encoder at 1366x768",
        internal: true,
    },
    ModeHelp {
        mode: "--thumbnail-test",
        argument: Some("<file.mp4> <out.png>"),
        description_id: "Uji pembuatan thumbnail",
        description: "Test thumbnail creation",
        internal: true,
    },
    ModeHelp {
        mode: "--trim-test",
        argument: Some("<file.mp4>"),
        description_id: "Uji pemotongan klip",
        description: "Test clip trimming",
        internal: true,
    },
    ModeHelp {
        mode: "--export-test",
        argument: Some("<out.mp4>"),
        description_id: "Uji ekspor video",
        description: "Test video export",
        internal: true,
    },
    ModeHelp {
        mode: "--export-test-1366",
        argument: Some("<out.mp4>"),
        description_id: "Uji ekspor 1366x768",
        description: "Test export at 1366x768",
        internal: true,
    },
    ModeHelp {
        mode: "--export-test-speed",
        argument: Some("<0.5|1.5|2.0> <out.mp4>"),
        description_id: "Uji ekspor dengan perubahan kecepatan",
        description: "Test export with a speed change",
        internal: true,
    },
    ModeHelp {
        mode: "--remove-owned-run-value",
        argument: Some("<app-exe>"),
        description_id: "Hapus nilai Run milik aplikasi ini (uninstall MSI)",
        description: "Remove this app's Run value (MSI uninstall)",
        internal: true,
    },
];

/// Teks bantuan. Setiap mode di `KNOWN_MODES` wajib muncul di sini;
/// tes `help_menyebut_semua_mode` menjaga hal itu.
pub fn help_text(version: &str) -> String {
    help_text_in(version, luke_capture::config::process_language())
}

pub fn help_text_in(version: &str, language: luke_capture::config::Language) -> String {
    let indonesian = language == luke_capture::config::Language::Id;
    let mut text = format!(
        "Luke Capture {version}\n\n{}: LukeCapture.exe [mode]\n\nMode:",
        if indonesian { "Penggunaan" } else { "Usage" }
    );
    for entry in MODE_HELP {
        let argument = entry.argument.map(|a| format!(" {a}")).unwrap_or_default();
        let tag = if entry.internal { " [internal]" } else { "" };
        let description = if indonesian {
            entry.description_id
        } else {
            entry.description
        };
        text.push_str(&format!(
            "\n  {}{}{}\n      {}",
            entry.mode, argument, tag, description
        ));
    }
    text.push_str(if indonesian {
        "\n\nTanpa argumen: Control Hub."
    } else {
        "\n\nWith no arguments: Control Hub."
    });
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
    // Wine hardware test, 31 Dec 2026: an invalid delay was
    // silently treated as zero. Reject it here. A valid delay is a
    // finite number from 0 to 60 seconds, followed by a capture mode.
    if mode == "--delay" {
        let value = args.get(1).map(String::as_str);
        let seconds = value.and_then(|v| v.trim().parse::<f32>().ok());
        let valid = matches!(seconds, Some(v) if v.is_finite() && (0.0..=60.0).contains(&v))
            && args.get(2).is_some();
        if !valid {
            return Err(luke_capture::config::tr_format(
                "--delay membutuhkan detik 0 sampai 60 lalu mode tangkap, diterima: {}",
                "--delay requires seconds from 0 to 60, then a capture mode, got: {}",
                &[value.unwrap_or("")],
            ));
        }
        // The delay is a capture prefix only. --delay 3 --help and
        // friends are rejected, not silently slept through.
        if !matches!(
            args.get(2).map(String::as_str),
            Some(
                "--overlay"
                    | "--fullscreen"
                    | "--monitor"
                    | "--window"
                    | "--record"
                    | "--record-area"
            )
        ) {
            return Err(luke_capture::config::tr_format(
                "--delay harus diikuti mode tangkap (--overlay, --fullscreen, --monitor, --window, --record, --record-area), diterima: {}",
                "--delay must be followed by a capture mode (--overlay, --fullscreen, --monitor, --window, --record, --record-area), got: {}",
                &[args.get(2).map(String::as_str).unwrap_or("")],
            ));
        }
        return validate_cli(&args[2..]);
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
    // Exact arity for every mode: extra arguments are rejected, not
    // ignored. Modes with optional/flag arguments are handled first.
    let extra = |mode: &str| -> String {
        luke_capture::config::tr_format(
            "argumen berlebih untuk {}: {}",
            "unexpected extra argument for {}: {}",
            &[mode, args.get(1).map(String::as_str).unwrap_or("")],
        )
    };
    match mode {
        "--record" => {
            // --record [x y width height] [--ask-save]
            let rest = &args[1..];
            let (coords, ask_save) = match rest.last().map(String::as_str) {
                Some("--ask-save") => (&rest[..rest.len() - 1], true),
                _ => (rest, false),
            };
            let _ = ask_save;
            let valid = coords.is_empty()
                || (coords.len() == 4
                    && coords.iter().all(|value| value.parse::<i32>().is_ok())
                    && coords[2].parse::<i32>().is_ok_and(|width| width >= 2)
                    && coords[3].parse::<i32>().is_ok_and(|height| height >= 2));
            if !valid {
                return Err(luke_capture::config::tr(
                    "--record membutuhkan [x y lebar tinggi] [--ask-save]",
                    "--record requires [x y width height] [--ask-save]",
                )
                .to_string());
            }
            return Ok(());
        }
        "--record-area" => {
            if args.len() > 2 || (args.len() == 2 && args[1] != "--ask-save") {
                return Err(extra(mode));
            }
            return Ok(());
        }
        "--video-editor" => {
            // [file] [--from-review] [--saved], each flag at most once,
            // at most one file argument.
            let mut files = 0;
            let mut seen: Vec<&str> = Vec::new();
            for arg in &args[1..] {
                if matches!(arg.as_str(), "--from-review" | "--saved") {
                    if seen.contains(&arg.as_str()) {
                        return Err(extra(mode));
                    }
                    seen.push(arg.as_str());
                } else if arg.starts_with("--") {
                    return Err(extra(mode));
                } else {
                    files += 1;
                }
            }
            if files > 1 {
                return Err(extra(mode));
            }
            return Ok(());
        }
        "--review" => {
            if args.len() > 3 || (args.len() == 3 && args[2] != "--saved") {
                return Err(extra(mode));
            }
            return Ok(());
        }
        "--check-update" => {
            if args.len() > 2 {
                return Err(extra(mode));
            }
            if let Some(channel) = args.get(1)
                && luke_capture::config::UpdateChannel::parse(channel).is_none()
            {
                return Err(luke_capture::config::tr_format(
                    "kanal tidak dikenal: {} (stable|pre-release)",
                    "unknown channel: {} (stable|pre-release)",
                    &[channel],
                ));
            }
            return Ok(());
        }
        "--update-helper" | "--portable-swap" => {
            if args.len() != 4 {
                return Err(luke_capture::config::tr_format(
                    "{} membutuhkan 3 argumen, diterima {}",
                    "{} requires 3 arguments, got {}",
                    &[mode, &(args.len() - 1).to_string()],
                ));
            }
            if !luke_capture::updater::is_sha256_hex(&args[3]) {
                return Err(luke_capture::config::tr_format(
                    "{} membutuhkan hash SHA-256 yang valid sebagai argumen ketiga",
                    "{} requires a valid SHA-256 as its third argument",
                    &[mode],
                ));
            }
            return Ok(());
        }
        _ => {}
    }
    let (minimum, maximum): (usize, usize) = match mode {
        "--toast" | "--thumbnail-test" | "--export-test-speed" => (2, 2),
        "--monitor"
        | "--window"
        | "--pin"
        | "--trim-test"
        | "--export-test"
        | "--export-test-1366"
        | "--encode-test"
        | "--encode-test-video-only"
        | "--encode-test-video-audio"
        | "--encode-test-1366"
        | "--remove-owned-run-value" => (1, 1),
        "--editor" | "--hub" => (0, 1),
        _ => (0, 0),
    };
    let given = args.len() - 1;
    if given < minimum {
        return Err(luke_capture::config::tr_format(
            "{} membutuhkan {} argumen, diterima {}",
            "{} requires {} arguments, got {}",
            &[mode, &minimum.to_string(), &given.to_string()],
        ));
    }
    if given > maximum {
        return Err(luke_capture::config::tr_format(
            "argumen berlebih untuk {}: {}",
            "unexpected extra argument for {}: {}",
            &[mode, &args[maximum + 1]],
        ));
    }
    Ok(())
}

fn run(args: &[String], raw_args: &[std::ffi::OsString]) -> Result<(), String> {
    // B18-N6: mode start dicatat untuk SEMUA mode (termasuk
    // --editor/--hub dan mode tidak dikenal) sebelum validasi,
    // agar log membuktikan proses mana yang benar-benar jalan.
    // Only a known mode name is logged. An unknown first argument
    // may be a private file path and stays out of the log.
    let logged_mode = match args.first().map(String::as_str) {
        Some(mode) if KNOWN_MODES.contains(&mode) => mode,
        Some(_) => "<unknown>",
        None => "<none>",
    };
    luke_capture::logging::log(&format!("start mode={logged_mode}"));
    validate_cli(args)?;
    // Non-Unicode arguments are preserved only for the helper modes
    // that take raw paths. Everywhere else they are rejected rather
    // than lossy-mangled into a different path.
    if !matches!(
        args.first().map(String::as_str),
        Some("--update-helper" | "--portable-swap")
    ) && raw_args.iter().any(|arg| arg.to_str().is_none())
    {
        return Err(luke_capture::config::tr(
            "argumen bukan Unicode yang valid",
            "argument is not valid Unicode",
        )
        .to_string());
    }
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
            let setup = raw_args
                .get(1)
                .map(PathBuf::from)
                .ok_or(luke_capture::config::tr(
                    "--update-helper membutuhkan path setup",
                    "--update-helper requires a setup path",
                ))?;
            let app_exe = raw_args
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
            let staged = raw_args
                .get(1)
                .map(PathBuf::from)
                .ok_or(luke_capture::config::tr(
                    "--portable-swap membutuhkan path exe baru",
                    "--portable-swap requires a new exe path",
                ))?;
            let app_exe = raw_args
                .get(2)
                .map(PathBuf::from)
                .ok_or(luke_capture::config::tr(
                    "--portable-swap membutuhkan path aplikasi",
                    "--portable-swap requires an application path",
                ))?;
            let expected_sha256 =
                args.get(3)
                    .map(String::as_str)
                    .ok_or(luke_capture::config::tr(
                        "--portable-swap membutuhkan hash SHA-256 exe baru",
                        "--portable-swap requires the new exe SHA-256",
                    ))?;
            return luke_capture::updater::run_portable_swap(&staged, &app_exe, expected_sha256);
        }
        _ => {}
    }
    if let Some("--remove-owned-run-value") = args.first().map(String::as_str) {
        let app_exe = args
            .get(1)
            .map(PathBuf::from)
            .ok_or(luke_capture::config::tr(
                "--remove-owned-run-value membutuhkan path aplikasi",
                "--remove-owned-run-value requires an application path",
            ))?;
        return luke_capture::updater::remove_owned_run_value(&app_exe);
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
            println!("{}", luke_capture::updater::no_stable_release_message());
            Ok(())
        }
        Ok(luke_capture::updater::UpdateCheck::Available(release)) => {
            println!(
                "{}",
                luke_capture::config::tr_format(
                    "Pembaruan tersedia: {} (saat ini {}, kanal {})",
                    "Update available: {} (current {}, channel {})",
                    &[&release.tag, &current.to_string(), channel.as_str(),],
                )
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
                "{}",
                luke_capture::config::tr_format(
                    "Sudah versi terbaru: {} (kanal {})",
                    "Already on the latest version: {} (channel {})",
                    &[&current.to_string(), channel.as_str()],
                )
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
        // Wine hardware test: invalid delay values are rejected.
        for bad in ["abc", "-5", "99", "NaN", "inf"] {
            assert!(
                validate_cli(&args(&["--delay", bad, "--fullscreen"])).is_err(),
                "--delay {bad} must be rejected"
            );
        }
        assert!(validate_cli(&args(&["--delay", "3"])).is_err());
        assert!(validate_cli(&args(&["--delay", "3", "--fullscreen"])).is_ok());
        assert!(validate_cli(&args(&["--delay", "0", "--overlay"])).is_ok());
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
        assert!(
            validate_cli(&args(&["--export-test", "--export-test-1366", "hasil.mp4"])).is_err()
        );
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

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn help_menyebut_semua_mode() {
        let text = help_text("2.0.0-rc.14");
        for mode in KNOWN_MODES {
            assert!(text.contains(mode), "mode {mode} tidak ada di --help");
        }
        assert!(text.contains("2.0.0-rc.14"));
    }

    #[test]
    fn extra_arguments_are_rejected_for_every_mode() {
        for bad in [
            vec!["--version", "junk"],
            vec!["--help", "junk"],
            vec!["-h", "junk"],
            vec!["--fullscreen", "junk"],
            vec!["--settings", "junk"],
            vec!["--tray", "junk"],
            vec!["--overlay", "junk"],
            vec!["--monitor", "0", "junk"],
            vec!["--editor", "a.png", "b.png"],
            vec!["--pin", "a.png", "b.png"],
            vec!["--toast", "only-title"],
            vec!["--toast", "title", "message", "junk"],
            vec!["--check-update", "stable", "junk"],
            vec!["--check-update", "nightly"],
            vec!["--review", "a.mp4", "--bogus"],
            vec!["--review", "a.mp4", "--saved", "junk"],
            vec!["--video-editor", "a.mp4", "b.mp4"],
            vec!["--video-editor", "a.mp4", "--saved", "--saved"],
            vec!["--record", "0", "0", "640"],
            vec!["--record", "0", "0", "1", "360"],
            vec!["--record-area", "--bogus"],
            vec!["--encode-test"],
            vec!["--encode-test", "out.mp4", "junk"],
            vec!["--portable-swap", "new.exe", "app.exe"],
            vec!["--update-helper", "setup.exe", "app.exe"],
            vec!["--update-helper", "setup.exe", "app.exe", "not-a-hash"],
        ] {
            assert!(
                validate_cli(&args(&bad)).is_err(),
                "{bad:?} must be rejected"
            );
        }
        let hash = "a".repeat(64);
        assert!(validate_cli(&args(&["--toast", "title", "message"])).is_ok());
        assert!(
            validate_cli(&args(&[
                "--video-editor",
                "a.mp4",
                "--from-review",
                "--saved"
            ]))
            .is_ok()
        );
        assert!(validate_cli(&args(&["--review", "a.mp4", "--saved"])).is_ok());
        assert!(validate_cli(&args(&["--record", "0", "0", "640", "360", "--ask-save"])).is_ok());
        assert!(validate_cli(&args(&["--record", "--ask-save"])).is_ok());
        assert!(validate_cli(&args(&["--portable-swap", "new.exe", "app.exe", &hash])).is_ok());
        assert!(validate_cli(&args(&["--update-helper", "setup.exe", "app.exe", &hash])).is_ok());
    }

    #[test]
    fn delay_requires_a_capture_mode() {
        for bad in [
            "--help",
            "--version",
            "--hub",
            "--settings",
            "--toast",
            "--editor",
        ] {
            assert!(
                validate_cli(&args(&["--delay", "3", bad])).is_err(),
                "--delay 3 {bad} must be rejected"
            );
        }
        for good in ["--overlay", "--fullscreen", "--record", "--record-area"] {
            assert!(validate_cli(&args(&["--delay", "3", good])).is_ok());
        }
        assert!(validate_cli(&args(&["--delay", "3", "--monitor", "0"])).is_ok());
        assert!(validate_cli(&args(&["--delay", "3", "--fullscreen", "junk"])).is_err());
    }

    #[test]
    fn help_shows_required_arguments_and_both_languages() {
        let en = help_text_in("2.0.0-rc.15", luke_capture::config::Language::En);
        assert!(en.contains("--toast <title> <message>"), "{en}");
        assert!(en.contains("--encode-test <out.mp4>"), "{en}");
        assert!(
            en.contains("--portable-swap <staged> <app> <sha256>"),
            "{en}"
        );
        assert!(en.contains("--check-update [stable|pre-release]"), "{en}");
        assert!(en.contains("--review <file.mp4> [--saved]"), "{en}");
        assert!(
            en.contains("--video-editor [file] [--from-review] [--saved]"),
            "{en}"
        );
        let id = help_text_in("2.0.0-rc.15", luke_capture::config::Language::Id);
        assert!(id.contains("Tampilkan bantuan ini"), "{id}");
        assert!(id.contains("Tanpa argumen: Control Hub."), "{id}");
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
