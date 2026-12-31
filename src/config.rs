use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Folder hasil default. Default-nya path aktual dari Known Folder
    /// Pictures (FOLDERID_Pictures, mengikuti pengalihan OneDrive)
    /// + "Luke Capture", tidak pernah kosong.
    pub output_directory: String,
    /// true (default): setiap simpan menampilkan dialog Save As.
    /// false: simpan langsung ke `last_save_folder`/folder default.
    pub always_ask_save_location: bool,
    /// Folder terakhir dipakai pada dialog Save As. Default = folder
    /// default aktual, diperbarui setiap pengguna memilih lokasi.
    pub last_save_folder: String,
    /// Cek pembaruan otomatis saat aplikasi mulai. Default true,
    /// dapat dimatikan pengguna di Settings.
    pub check_updates_auto: bool,
    /// Kanal pembaruan: "stable" atau "pre-release".
    pub update_channel: UpdateChannel,
    /// Tema manual: "system" (ikuti Windows), "light", atau "dark".
    pub theme: ThemeMode,
    pub image_format: ImageFormat,
    pub delay_seconds: u32,
    pub include_cursor: bool,
    pub copy_to_clipboard: bool,
    pub open_editor_after_capture: bool,
    pub tray_left_click: String,
    /// RC6 anti-background: false (default) = tombol X / Keluar menutup
    /// Luke Capture sepenuhnya, tidak ada proses tray tersisa. true =
    /// hanya proses Win32 --tray ringan yang tetap hidup untuk hotkey
    /// global. Toggle eksplisit di Pengaturan.
    pub close_to_tray: bool,
    /// "Jalankan saat Windows menyala". Default OFF; tidak ada entri
    /// Startup/Registry Run yang dibuat sebelum pengguna mengaktifkan.
    pub run_at_startup: bool,
    /// "Simpan otomatis ke folder default" untuk screenshot. Default
    /// OFF: hasil hanya ke clipboard/editor, file ditulis saat pengguna
    /// klik Simpan / Simpan Sebagai.
    pub auto_save_screenshots: bool,
    /// Bahasa antarmuka: "id" (default) atau "en".
    pub language: Language,
    pub hotkeys: Hotkeys,
    pub recording: RecordingConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateChannel {
    Stable,
    /// Default selama seri 2.0.0 masih release candidate: kanal stable
    /// belum punya rilis, jadi pengguna RC menerima RC berikutnya.
    /// Pengguna dapat beralih ke "stable" kapan saja di Settings.
    #[default]
    #[serde(alias = "prerelease")]
    PreRelease,
}

impl UpdateChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::PreRelease => "pre-release",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "stable" => Some(Self::Stable),
            "pre-release" | "prerelease" | "pre_release" => Some(Self::PreRelease),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    /// true bila tema gelap dipakai: pilihan manual menang atas sistem.
    pub fn resolves_dark(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }
}

impl ImageFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkeys {
    pub screenshot_region: String,
    pub screenshot_fullscreen: String,
    pub toggle_recording: String,
    pub print_screen: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingConfig {
    pub preset: String,
    pub fps: u32,
    pub system_audio: bool,
    pub microphone: bool,
    pub countdown_seconds: u32,
    /// Volume mikrofon Pre-Record 0-300% RC9 (100 = normal,
    /// 150-300 = boost untuk mic internal laptop tua).
    pub microphone_volume_percent: u32,
    /// AGC/auto-boost mic ringan RC9 (default ON): mengangkat
    /// suara mic kecil otomatis, total gain dibatasi 300%.
    #[serde(default = "default_true")]
    pub microphone_agc: bool,
    /// Volume suara sistem Pre-Record 0-150%.
    pub system_volume_percent: u32,
    pub microphone_muted: bool,
    pub system_muted: bool,
    /// ID perangkat mikrofon WASAPI terpilih (kosong = default
    /// Windows). RC8: perangkat virtual (mis. Iriun Webcam) sering
    /// merebut default, jadi pengguna dapat memilih mic asli.
    #[serde(default)]
    pub microphone_device_id: String,
    /// ID perangkat render untuk loopback suara sistem (kosong =
    /// default Windows).
    #[serde(default)]
    pub loopback_device_id: String,
    /// Tampilkan kursor mouse di hasil rekaman. Default ON (RC8);
    /// terpisah dari `include_cursor` screenshot.
    #[serde(default = "default_true")]
    pub show_cursor: bool,
    /// Tulis sidecar `.lcmeta.json` di samping MP4 hasil.
    /// Default OFF (RC8): metadata internal disimpan di
    /// `%APPDATA%\LukeCapture\meta\`, folder hasil bersih.
    #[serde(default)]
    pub save_metadata_sidecar: bool,
}

fn default_true() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        let default_folder = default_pictures_directory().to_string_lossy().into_owned();
        Self {
            output_directory: default_folder.clone(),
            always_ask_save_location: true,
            last_save_folder: default_folder,
            check_updates_auto: true,
            update_channel: UpdateChannel::default(),
            theme: ThemeMode::default(),
            image_format: ImageFormat::Png,
            delay_seconds: 0,
            include_cursor: false,
            copy_to_clipboard: true,
            open_editor_after_capture: true,
            tray_left_click: "hub".to_string(),
            close_to_tray: false,
            run_at_startup: false,
            auto_save_screenshots: false,
            language: Language::default(),
            hotkeys: Hotkeys::default(),
            recording: RecordingConfig::default(),
        }
    }
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            screenshot_region: "Ctrl+Shift+S".to_string(),
            screenshot_fullscreen: "Ctrl+Shift+F".to_string(),
            toggle_recording: "Ctrl+Shift+R".to_string(),
            print_screen: false,
        }
    }
}

impl Default for RecordingConfig {
    fn default() -> Self {
        Self {
            preset: "hemat".to_string(),
            fps: 30,
            system_audio: true,
            microphone: false,
            countdown_seconds: 0,
            microphone_volume_percent: 100,
            microphone_agc: true,
            system_volume_percent: 100,
            microphone_muted: false,
            system_muted: false,
            microphone_device_id: String::new(),
            loopback_device_id: String::new(),
            show_cursor: true,
            save_metadata_sidecar: false,
        }
    }
}

/// FPS rekaman yang diizinkan (RC7 Tahap 1 audit 1.4; 90/120
/// ditambah Tahap 2 untuk layar refresh tinggi). Profil adaptif
/// perangkat menyaring daftar ini per layar (mis. laptop 60 Hz
/// hanya ditawari 24|30|60); nilai di luar daftar tidak pernah
/// dipakai apa adanya.
pub const ALLOWED_FPS: [u32; 5] = [24, 30, 60, 90, 120];

/// Clamp/snap FPS ke nilai terizinkan terdekat: 999 -> 120, 0 -> 24,
/// nilai sah tidak berubah. Seri (mis. 45) memilih yang lebih rendah
/// agar beban CPU/iGPU lama tidak naik tanpa diminta.
pub fn clamp_fps(fps: u32) -> u32 {
    let mut best = ALLOWED_FPS[0];
    for candidate in ALLOWED_FPS {
        if fps.abs_diff(candidate) < fps.abs_diff(best) {
            best = candidate;
        }
    }
    best
}

/// Kunci TOML yang dikenal Luke Capture, untuk peringatan kunci
/// asing (RC7 1.4): kunci di luar daftar ini tidak dibuang diam-diam
/// saat save, melainkan diperingatkan di log/banner non-blocking.
const KNOWN_TOP_LEVEL_KEYS: &[&str] = &[
    "output_directory",
    "always_ask_save_location",
    "last_save_folder",
    "check_updates_auto",
    "update_channel",
    "theme",
    "image_format",
    "delay_seconds",
    "include_cursor",
    "copy_to_clipboard",
    "open_editor_after_capture",
    "tray_left_click",
    "close_to_tray",
    "run_at_startup",
    "auto_save_screenshots",
    "language",
    "hotkeys",
    "recording",
];
const KNOWN_HOTKEY_KEYS: &[&str] = &[
    "screenshot_region",
    "screenshot_fullscreen",
    "toggle_recording",
    "print_screen",
];
const KNOWN_RECORDING_KEYS: &[&str] = &[
    "preset",
    "fps",
    "system_audio",
    "microphone",
    "countdown_seconds",
    "microphone_volume_percent",
    "microphone_agc",
    "system_volume_percent",
    "microphone_muted",
    "system_muted",
    "microphone_device_id",
    "loopback_device_id",
    "show_cursor",
    "save_metadata_sidecar",
];

/// Daftar kunci asing dalam teks config.toml (mis. `kunci_asing`,
/// `recording.fps_maks`), terurut agar pesan log/banner stabil.
/// Teks TOML rusak menghasilkan daftar kosong (error parse-nya
/// ditangani jalur K1, bukan di sini). Logika murni, diuji unit test.
pub fn unknown_config_keys(text: &str) -> Vec<String> {
    // A UTF-8 BOM must not hide the warning: the TOML parser used
    // here rejects a BOM, while Config::parse strips it.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Ok(table) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    fn walk(table: &toml::Table, prefix: &str, known: Option<&[&str]>, unknown: &mut Vec<String>) {
        for (key, value) in table {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            let is_known = known.is_some_and(|keys| keys.contains(&key.as_str()));
            if !is_known {
                unknown.push(path.clone());
            }
            if let Some(nested) = value.as_table() {
                // Recurse at every depth: hotkeys/recording are flat,
                // so anything nested below them (or below an unknown
                // or scalar key) is reported with its full path.
                let nested_known = if prefix.is_empty() && is_known {
                    match key.as_str() {
                        "hotkeys" => Some(KNOWN_HOTKEY_KEYS),
                        "recording" => Some(KNOWN_RECORDING_KEYS),
                        _ => None,
                    }
                } else {
                    None
                };
                walk(nested, &path, nested_known, unknown);
            }
        }
    }
    let mut unknown = Vec::new();
    walk(&table, "", Some(KNOWN_TOP_LEVEL_KEYS), &mut unknown);
    unknown.sort();
    unknown.dedup();
    unknown
}

/// Peringatan non-blocking kunci asing untuk log/banner. `None`
/// bila tidak ada kunci asing.
pub fn unknown_keys_warning(text: &str) -> Option<String> {
    let unknown = unknown_config_keys(text);
    if unknown.is_empty() {
        None
    } else {
        Some(tr_format(
            "Peringatan: kunci config asing tidak dikenal Luke Capture dan akan diabaikan/dihapus saat pengaturan disimpan: {}",
            "Warning: unknown config keys are not recognised by Luke Capture and will be ignored/removed when settings are saved: {}",
            &[&unknown.join(", ")],
        ))
    }
}

/// Hasil memuat config yang membedakan tiga keadaan (K1). UI wajib
/// memakai ini (bukan `unwrap_or_default()`) agar config rusak tidak
/// pernah diam-diam ditimpa nilai default.
#[derive(Debug)]
pub enum ConfigLoad {
    /// File ada dan valid.
    Loaded(Config),
    /// File tidak ada: config default, belum ditulis ke disk.
    Missing(Config),
    /// File ada tetapi TOML rusak. Salinan cadangan sudah dibuat di
    /// `backup_path`; file asli TIDAK diubah. Tampilkan
    /// `dialog_message()` dan hanya tulis ulang setelah pengguna
    /// secara eksplisit memilih Reset ke Default
    /// (`Config::reset_to_default` / `save_after_explicit_reset`).
    Corrupt {
        path: PathBuf,
        backup_path: Option<PathBuf>,
        error: String,
    },
    /// File ada tetapi tidak dapat dibaca (izin/disk). Jangan timpa.
    IoError { path: PathBuf, error: String },
}

impl ConfigLoad {
    pub fn dialog_title(&self) -> &'static str {
        tr(
            "Konfigurasi Luke Capture rusak",
            "Luke Capture configuration is damaged",
        )
    }

    /// Pesan siap tampil di dialog peringatan (berisi error TOML
    /// termasuk barisnya, path cadangan, dan jaminan tidak ditimpa).
    pub fn dialog_message(&self) -> Option<String> {
        match self {
            Self::Corrupt {
                path,
                backup_path,
                error,
            } => Some(tr_format(
                // RC9 M3: sebut eksplisit berkas cadangan .bak dan
                // path lengkapnya dalam satu-satunya dialog ini.
                "Berkas konfigurasi tidak dapat dibaca:\n{}\n\nError TOML:\n{}\n\nSalinan cadangan (.bak) sudah dibuat di:\n{}\n\nPengaturan Anda BELUM diubah atau ditimpa. Perbaiki berkas itu secara manual, atau pilih Reset ke Default untuk menulis ulang konfigurasi bawaan (berkas .bak tetap disimpan).",
                "The configuration file could not be read:\n{}\n\nTOML error:\n{}\n\nA backup copy (.bak) was created at:\n{}\n\nYour settings have NOT been changed or overwritten. Fix the file manually, or choose Reset to Default to rewrite the default configuration (the .bak file is kept).",
                &[
                    &path.display().to_string(),
                    &error.to_string(),
                    &backup_path
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| {
                            tr_format(
                                "{} (gagal dibuat)",
                                "{} (could not be created)",
                                &[&config_backup_path(path).display().to_string()],
                            )
                        }),
                ],
            )),
            Self::IoError { path, error } => Some(tr_format(
                "Berkas konfigurasi tidak dapat diakses:\n{}\n\n{}\n\nPengaturan Anda belum diubah.",
                "The configuration file could not be accessed:\n{}\n\n{}\n\nYour settings have not been changed.",
                &[&path.display().to_string(), &error.to_string()],
            )),
            Self::Loaded(_) | Self::Missing(_) => None,
        }
    }

    /// Config yang aman dipakai untuk sesi ini tanpa menulis apa pun:
    /// default hanya di memori bila file hilang/rusak.
    pub fn config_or_default_in_memory(self) -> Config {
        match self {
            Self::Loaded(config) | Self::Missing(config) => config,
            Self::Corrupt { .. } | Self::IoError { .. } => Config::default(),
        }
    }

    pub fn is_corrupt(&self) -> bool {
        matches!(self, Self::Corrupt { .. })
    }
}

/// Path cadangan untuk config rusak: `config.toml` -> `config.toml.bak`.
pub fn config_backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".bak");
    PathBuf::from(name)
}

fn backup_config_file(path: &Path) -> Option<PathBuf> {
    // Reuse an existing backup with identical contents. Repeated
    // load_or_report calls on the same corrupt file must not pile up
    // a new .bak every time.
    let source = fs::read(path).ok()?;
    let plain = config_backup_path(path);
    let mut candidates = vec![plain.clone()];
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        let prefix = format!("{}.", name.to_string_lossy());
        if let Ok(entries) = fs::read_dir(parent) {
            for entry in entries.flatten() {
                let entry_name = entry.file_name().to_string_lossy().into_owned();
                if entry_name.starts_with(&prefix) && entry_name.ends_with(".bak") {
                    candidates.push(entry.path());
                }
            }
        }
    }
    for candidate in &candidates {
        if fs::read(candidate).is_ok_and(|bytes| bytes == source) {
            return Some(candidate.clone());
        }
    }
    // Create the backup with create_new under a unique name: an
    // existing .bak is never overwritten, and two processes backing
    // up in the same second cannot collide.
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    for attempt in 0..100 {
        let candidate = if attempt == 0 && !plain.exists() {
            plain.clone()
        } else {
            let stamp = crate::utils::timestamp_stem("%Y%m%d-%H%M%S");
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            PathBuf::from(format!(
                "{}.{stamp}-{}-{unique}.bak",
                path.display(),
                std::process::id()
            ))
        };
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                if file.write_all(&source).is_ok() && file.sync_all().is_ok() {
                    return Some(candidate);
                }
                let _ = fs::remove_file(&candidate);
                return None;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

/// RC10/B14-N1: deduplikasi peringatan config yang sama per
/// proses. Mengembalikan true hanya pada kemunculan pertama
/// (yang benar-benar ditulis ke log).
fn log_warning_once(message: &str) -> bool {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    // Dedupe within a window, not forever: a long-lived tray process
    // must log the same corruption again when it recurs later.
    const WINDOW: Duration = Duration::from_secs(600);
    static SEEN: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
    let mut guard = SEEN.lock().unwrap_or_else(|poison| poison.into_inner());
    let seen = guard.get_or_insert_with(HashMap::new);
    let now = Instant::now();
    if seen
        .get(message)
        .is_some_and(|last| now.duration_since(*last) < WINDOW)
    {
        return false;
    }
    if seen.len() >= 256 {
        seen.retain(|_, last| now.duration_since(*last) < WINDOW);
    }
    seen.insert(message.to_string(), now);
    crate::logging::log(message);
    true
}

/// Snap countdown ke pilihan UI 0/3/5 (seri memilih lebih kecil).
pub fn normalize_countdown(seconds: u32) -> u32 {
    let mut best = 0u32;
    for candidate in [0u32, 3, 5] {
        if seconds.abs_diff(candidate) < seconds.abs_diff(best) {
            best = candidate;
        }
    }
    best
}

/// Clamp angka negatif field numerik recording ke 0 sebelum
/// deserialisasi u32 (fps/volume/countdown).
fn sanitize_negative_numbers(text: &str) -> String {
    let Ok(mut table) = text.parse::<toml::Table>() else {
        return text.to_string();
    };
    let mut changed = false;
    if let Some(value) = table.get_mut("delay_seconds")
        && let Some(number) = value.as_integer()
        && number < 0
    {
        log_warning_once(&format!(
            "config: delay_seconds={number} negatif, di-clamp ke 0"
        ));
        *value = toml::Value::Integer(0);
        changed = true;
    }
    if let Some(recording) = table
        .get_mut("recording")
        .and_then(|value| value.as_table_mut())
    {
        for field in [
            "fps",
            "countdown_seconds",
            "microphone_volume_percent",
            "system_volume_percent",
        ] {
            if let Some(value) = recording.get_mut(field)
                && let Some(number) = value.as_integer()
                && number < 0
            {
                // B14-N1: sekali per proses, bukan tiap load.
                log_warning_once(&format!(
                    "config: recording.{field}={number} negatif, di-clamp ke 0"
                ));
                *value = toml::Value::Integer(0);
                changed = true;
            }
        }
    }
    if changed {
        toml::to_string(&table).unwrap_or_else(|_| text.to_string())
    } else {
        text.to_string()
    }
}

/// Perilaku tombol X / Keluar sesuai toggle `close_to_tray`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// Tutup total: semua proses berhenti (default RC6).
    QuitCompletely,
    /// Hanya proses --tray Win32 ringan yang tetap hidup.
    HideToTray,
}

/// Read a config file as text, decoding UTF-16 LE/BE with BOM (what
/// Windows Notepad writes) as well as UTF-8. Invalid UTF-16 is an
/// I/O error, never a silent default.
pub fn read_config_text(path: &Path) -> Result<String, std::io::Error> {
    let bytes = fs::read(path)?;
    decode_config_bytes(&bytes)
}

pub fn decode_config_bytes(bytes: &[u8]) -> Result<String, std::io::Error> {
    let invalid =
        |message: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, message.to_string());
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest, true).ok_or_else(|| invalid("config is not valid UTF-16LE"));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, false).ok_or_else(|| invalid("config is not valid UTF-16BE"));
    }
    String::from_utf8(bytes.to_vec())
        .map_err(|_| invalid("config is not valid UTF-8 or UTF-16 with BOM"))
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> Option<String> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    String::from_utf16(&units).ok()
}

impl Config {
    /// Muat config. File tidak ada = default (bukan error); error parse
    /// TOML dan error I/O dibedakan lewat `ConfigError`.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match read_config_text(path) {
            Ok(text) => Self::parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(ConfigError::Io(error)),
        }
    }

    /// Muat config untuk UI (K1): bila TOML rusak, buat `.bak`, laporkan
    /// error untuk dialog, dan JANGAN mengubah file asli.
    pub fn load_or_report(path: &Path) -> ConfigLoad {
        match read_config_text(path) {
            Ok(text) => match Self::parse(&text) {
                Ok(config) => ConfigLoad::Loaded(config),
                Err(error) => ConfigLoad::Corrupt {
                    path: path.to_path_buf(),
                    backup_path: backup_config_file(path),
                    error: error.to_string(),
                },
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                ConfigLoad::Missing(Self::default())
            }
            Err(error) => ConfigLoad::IoError {
                path: path.to_path_buf(),
                error: error.to_string(),
            },
        }
    }

    pub fn close_action(&self) -> CloseAction {
        if self.close_to_tray {
            CloseAction::HideToTray
        } else {
            CloseAction::QuitCompletely
        }
    }

    /// true hanya bila pengguna mengaktifkan simpan otomatis manual.
    /// Default false: screenshot tidak ditulis ke disk tanpa klik Simpan.
    pub fn should_auto_save_capture(&self) -> bool {
        self.auto_save_screenshots
    }

    /// Parse TOML text already read by the caller (preference merging
    /// checks key presence on the same snapshot it parses).
    ///
    /// RC7 1.4: `recording.fps` langsung di-clamp ke nilai terizinkan
    /// saat load (fps = 999 tidak lagi lolos sampai halaman
    /// Pengaturan dibuka), dan kunci asing diperingatkan di log,
    /// bukan dibuang diam-diam. Keduanya non-blocking: config tetap
    /// dimuat. Volume mic di-clamp 0-300%, sistem 0-150%.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        // RC10: BOM UTF-8 ditoleransi.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        // A zero-byte file is a truncated write, not a valid empty
        // config: report it as corrupt (with .bak) instead of
        // silently loading defaults and overwriting it on save.
        if text.is_empty() {
            let error = "config file is empty (0 bytes)".to_string();
            log_warning_once(&format!("config: parse TOML gagal: {error}"));
            // Reuse the TOML error type through a synthetic parse so
            // callers keep one error shape.
            let parse_error = match "=".parse::<toml::Table>() {
                Err(error) => error,
                Ok(_) => return Ok(Self::default()),
            };
            return Err(ConfigError::Parse(parse_error));
        }
        // RC10: nilai negatif untuk field u32 di-clamp ke 0 dengan
        // peringatan, bukan menggagalkan seluruh config.
        let sanitized = sanitize_negative_numbers(text);
        // B14-N1: error parse juga sekali per proses; parse()
        // dipanggil berulang (Hub/record/save) dan dulu log
        // clamp/error yang sama muncul sampai 6x per start.
        let mut config: Self = toml::from_str(&sanitized).map_err(|error| {
            log_warning_once(&format!("config: parse TOML gagal: {error}"));
            ConfigError::Parse(error)
        })?;
        let clamped = clamp_fps(config.recording.fps);
        if clamped != config.recording.fps {
            log_warning_once(&format!(
                "config: recording.fps={} di luar nilai terizinkan 24/30/60/90/120, di-clamp ke {clamped}",
                config.recording.fps
            ));
            config.recording.fps = clamped;
        }
        // RC9 S155/S153: clamp volume dicatat di log seperti clamp
        // fps di atas, bukan diam-diam.
        for (field, value, max_percent) in [
            (
                "recording.microphone_volume_percent",
                &mut config.recording.microphone_volume_percent,
                crate::audio::MAX_MIC_VOLUME_PERCENT,
            ),
            (
                "recording.system_volume_percent",
                &mut config.recording.system_volume_percent,
                crate::audio::MAX_VOLUME_PERCENT,
            ),
        ] {
            let clamped = (*value).min(max_percent);
            if clamped != *value {
                log_warning_once(&format!(
                    "config: {field}={} di luar rentang 0-{max_percent}%, di-clamp ke {clamped}",
                    *value
                ));
                *value = clamped;
            }
        }
        // RC10: countdown seragam Hub/record: snap ke 0/3/5.
        let countdown = normalize_countdown(config.recording.countdown_seconds);
        if countdown != config.recording.countdown_seconds {
            log_warning_once(&format!(
                "config: recording.countdown_seconds={} di-snap ke {countdown} (pilihan 0/3/5)",
                config.recording.countdown_seconds
            ));
            config.recording.countdown_seconds = countdown;
        }
        config.normalize_values();
        if let Some(warning) = unknown_keys_warning(text) {
            log_warning_once(&warning);
        }
        Ok(config)
    }

    /// Clamp/normalise values that deserialisation alone cannot:
    /// delay is capped at 60 s (the CLI --delay limit), the preset
    /// and tray click strings are canonicalised, and unknown values
    /// fall back with a log warning instead of reaching the UI.
    pub fn normalize_values(&mut self) {
        if self.delay_seconds > 60 {
            log_warning_once(&format!(
                "config: delay_seconds={} di luar rentang 0-60, di-clamp ke 60",
                self.delay_seconds
            ));
            self.delay_seconds = 60;
        }
        let preset = match self.recording.preset.trim().to_ascii_lowercase().as_str() {
            "hemat" | "efficient" | "low" => "hemat",
            "seimbang" | "balanced" | "medium" => "seimbang",
            "tajam" | "sharp" | "high" | "native" => "tajam",
            other => {
                log_warning_once(&format!(
                    "config: recording.preset={other} tidak dikenal, memakai hemat"
                ));
                "hemat"
            }
        };
        self.recording.preset = preset.to_string();
        let tray = match self.tray_left_click.trim().to_ascii_lowercase().as_str() {
            "hub" => "hub",
            "snip" => "snip",
            other => {
                log_warning_once(&format!(
                    "config: tray_left_click={other} tidak dikenal, memakai hub"
                ));
                "hub"
            }
        };
        self.tray_left_click = tray.to_string();
    }

    /// Simpan config. K1: bila file yang ada di disk RUSAK (gagal parse),
    /// penyimpanan DITOLAK dan `.bak` dibuat — config pengguna tidak
    /// pernah ditimpa diam-diam. Satu-satunya jalan menimpa file rusak
    /// adalah konfirmasi eksplisit Reset ke Default
    /// (`reset_to_default` / `save_after_explicit_reset`).
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        match read_config_text(path) {
            Ok(existing) => {
                // Unknown keys, comments and key order cannot survive
                // a struct re-serialise. Warn, and keep a backup of
                // the file as it was so nothing is silently lost.
                if let Some(warning) = unknown_keys_warning(&existing) {
                    log_warning_once(&format!("config save {}: {warning}", path.display()));
                    if let Some(backup) = backup_config_file(path) {
                        log_warning_once(&format!(
                            "config save {}: salinan sebelum simpan di {}",
                            path.display(),
                            backup.display()
                        ));
                    }
                }
                if let Err(error) = Self::parse(&existing) {
                    return Err(ConfigError::CorruptExisting {
                        path: path.to_path_buf(),
                        backup_path: backup_config_file(path),
                        error: error.to_string(),
                    });
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            // An existing file we cannot read (permissions, invalid
            // encoding, a directory) is never overwritten blind.
            Err(error) => return Err(ConfigError::Io(error)),
        }
        self.write_atomic(path)
    }

    /// Tulis config ini menimpa file rusak HANYA setelah pengguna secara
    /// eksplisit mengonfirmasi Reset ke Default di dialog K1.
    pub fn save_after_explicit_reset(&self, path: &Path) -> Result<(), ConfigError> {
        if path.exists() && backup_config_file(path).is_none() {
            // The backup is the only copy of the user's old settings.
            // If it cannot be made, do not overwrite the original.
            return Err(ConfigError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                self.language.pick(
                    "tidak dapat mencadangkan config yang ada sebelum reset",
                    "could not back up the existing config before reset",
                ),
            )));
        }
        self.write_atomic(path)
    }

    /// Reset eksplisit ke default: cadangan `.bak` dibuat dulu, lalu
    /// config default ditulis. Panggil hanya dari tombol Reset dialog.
    pub fn reset_to_default(path: &Path) -> Result<Self, ConfigError> {
        let config = Self::default();
        config.save_after_explicit_reset(path)?;
        Ok(config)
    }

    fn write_atomic(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // RC7 1.4: fps tidak sah tidak pernah ikut tertulis ke disk,
        // dari jalur save mana pun.
        let mut clamped = self.clone();
        clamped.recording.fps = clamp_fps(clamped.recording.fps);
        clamped.recording.microphone_volume_percent =
            crate::audio::clamp_mic_volume_percent(clamped.recording.microphone_volume_percent);
        clamped.recording.system_volume_percent =
            crate::audio::clamp_volume_percent(clamped.recording.system_volume_percent);
        clamped.normalize_values();
        let text = toml::to_string_pretty(&clamped)?;
        // Unique temp file in the same directory, created with
        // create_new: two processes saving at once never share a
        // temp path, and a pre-planted symlink is never followed.
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let mut temp = None;
        for _ in 0..100 {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate =
                path.with_extension(format!("toml.tmp-{}-{unique}", std::process::id()));
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(mut file) => {
                    let written = file
                        .write_all(text.as_bytes())
                        .and_then(|()| file.sync_all());
                    drop(file);
                    if let Err(error) = written {
                        let _ = fs::remove_file(&candidate);
                        return Err(ConfigError::Io(error));
                    }
                    temp = Some(candidate);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(ConfigError::Io(error)),
            }
        }
        let Some(temp) = temp else {
            return Err(ConfigError::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                self.language.pick(
                    "tidak dapat membuat berkas temp config unik",
                    "could not create a unique config temp file",
                ),
            )));
        };
        // Rename over the destination. The destination is never
        // deleted first: a crash or a failed rename must leave the
        // old config in place, not no config at all.
        if let Err(error) = fs::rename(&temp, path) {
            let _ = fs::remove_file(&temp);
            return Err(ConfigError::Io(error));
        }
        #[cfg(unix)]
        if let Some(parent) = path.parent()
            && let Ok(dir) = fs::File::open(parent)
        {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    pub fn resolved_output_directory(&self) -> PathBuf {
        if self.output_directory.trim().is_empty() {
            // Config lama boleh kosong; hasil resolve tidak pernah kosong.
            default_pictures_directory()
        } else {
            PathBuf::from(&self.output_directory)
        }
    }

    /// Folder simpan terakhir; jatuh ke folder output bila belum tercatat.
    pub fn resolved_last_save_folder(&self) -> PathBuf {
        if self.last_save_folder.trim().is_empty() {
            self.resolved_output_directory()
        } else {
            PathBuf::from(&self.last_save_folder)
        }
    }

    /// Keputusan simpan sesuai toggle Save As (lihat utils::save_decision).
    pub fn save_decision(&self) -> crate::utils::SaveDecision {
        crate::utils::save_decision(
            self.always_ask_save_location,
            Some(&self.resolved_last_save_folder()),
            &self.resolved_output_directory(),
        )
    }

    /// Catat folder dari path file yang baru dipilih pengguna di Save As.
    pub fn record_last_save_folder(&mut self, chosen_file: &Path) {
        if let Some(parent) = chosen_file.parent()
            && !parent.as_os_str().is_empty()
        {
            self.last_save_folder = parent.to_string_lossy().into_owned();
        }
    }
}

/// Folder default hasil capture: path aktual, tidak pernah kosong.
pub fn default_output_directory() -> PathBuf {
    default_pictures_directory()
}

pub fn default_config_path() -> PathBuf {
    let app_data_config = app_data_directory().join("config.toml");
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let portable = dir.join("config.toml");
        if portable.exists() {
            return portable;
        }
        // An existing AppData config wins over creating a new
        // portable one: settings must not split between locations
        // just because the exe folder happens to be writable.
        if !app_data_config.exists() && directory_is_writable(dir) {
            return portable;
        }
    }
    app_data_config
}

pub fn app_data_directory() -> PathBuf {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let appdata = PathBuf::from(appdata);
        // An empty or relative APPDATA would scatter config into the
        // working directory; fall back to temp instead.
        if appdata.is_absolute() {
            return appdata.join("LukeCapture");
        }
    }
    std::env::temp_dir().join("LukeCapture")
}

fn default_pictures_directory() -> PathBuf {
    // R2: Known Folder Pictures mengikuti pengalihan folder (mis. ke
    // OneDrive); hardcode USERPROFILE\\Pictures bisa salah folder.
    if let Some(pictures) = known_folder_pictures() {
        return pictures.join("Luke Capture");
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let profile = PathBuf::from(profile);
        if profile.is_absolute() {
            return profile.join("Pictures").join("Luke Capture");
        }
    }
    std::env::temp_dir().join("Luke Capture")
}

#[cfg(windows)]
fn known_folder_pictures() -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Pictures, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    // SAFETY: SHGetKnownFolderPath mengembalikan PWSTR
    // null-terminated milik pemanggil; disalin ke String lalu
    // dibebaskan CoTaskMemFree di blok unsafe yang sama.
    let text = unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None).ok()?;
        if raw.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *raw.0.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(raw.0, len));
        CoTaskMemFree(Some(raw.0 as *const core::ffi::c_void));
        text
    };
    if text.trim().is_empty() {
        None
    } else {
        Some(PathBuf::from(text))
    }
}

#[cfg(not(windows))]
fn known_folder_pictures() -> Option<PathBuf> {
    None
}

/// B09-N4: hasil probe writability di-cache per proses
/// (OnceLock + peta per direktori). `default_config_path()`
/// dipanggil dari banyak jalur dan dulu tiap panggilan menulis
/// lalu menghapus `.luke-capture-write-test` (27x per start).
/// Direktori yang sama tidak di-probe ulang dalam satu proses;
/// proses mode baru mem-probe ulang, jadi perubahan izin antar
/// start tetap terlihat.
fn directory_is_writable(dir: &Path) -> bool {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    // Cached per directory, but only briefly: permission changes in
    // a long-lived tray process are picked up again.
    const TTL: Duration = Duration::from_secs(60);
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (bool, Instant)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some((writable, checked_at)) = guard.get(dir)
        && checked_at.elapsed() < TTL
    {
        return *writable;
    }
    // Unique probe name with create_new: an existing file with a
    // predictable probe name is never truncated or deleted.
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut writable = false;
    for _ in 0..100 {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let probe = dir.join(format!(
            ".luke-capture-write-test-{}-{unique}",
            std::process::id()
        ));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
        {
            Ok(file) => {
                drop(file);
                let _ = fs::remove_file(&probe);
                writable = true;
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => break,
        }
    }
    if let Ok(mut guard) = cache.lock() {
        guard.insert(dir.to_path_buf(), (writable, Instant::now()));
    }
    writable
}

#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error),
    Parse(toml::de::Error),
    Serialize(toml::ser::Error),
    /// K1: penyimpanan ditolak karena config di disk rusak; file asli
    /// tidak ditimpa dan cadangan `.bak` sudah dibuat.
    CorruptExisting {
        path: PathBuf,
        backup_path: Option<PathBuf>,
        error: String,
    },
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(
                f,
                "{}: {error}",
                tr(
                    "Konfigurasi tidak dapat diakses",
                    "Configuration cannot be accessed"
                )
            ),
            Self::Parse(error) => write!(
                f,
                "{}: {error}",
                tr("Konfigurasi TOML tidak valid", "Invalid TOML configuration")
            ),
            Self::Serialize(error) => write!(
                f,
                "{}: {error}",
                tr(
                    "Konfigurasi tidak dapat ditulis",
                    "Configuration cannot be written"
                )
            ),
            Self::CorruptExisting {
                path,
                backup_path,
                error,
            } => write!(
                f,
                "{}",
                tr_format(
                    "Konfigurasi di {} rusak dan TIDAK ditimpa ({}). Cadangan: {}. Pilih Reset ke Default secara eksplisit untuk menulis ulang.",
                    "The configuration at {} is damaged and was NOT overwritten ({}). Backup: {}. Choose Reset to Default explicitly to rewrite it.",
                    &[
                        &path.display().to_string(),
                        &error.to_string(),
                        &backup_path
                            .as_ref()
                            .map(|path| path.display().to_string())
                            .unwrap_or_else(
                                || tr("(gagal dibuat)", "(could not be created)").to_string()
                            ),
                    ],
                )
            ),
        }
    }
}

impl std::error::Error for ConfigError {}
impl From<std::io::Error> for ConfigError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
impl From<toml::de::Error> for ConfigError {
    fn from(value: toml::de::Error) -> Self {
        Self::Parse(value)
    }
}
impl From<toml::ser::Error> for ConfigError {
    fn from(value: toml::ser::Error) -> Self {
        Self::Serialize(value)
    }
}

// ------------------------------------------------------------- Bahasa

/// Bahasa antarmuka. Di config.toml: `language = "id"` / `"en"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    #[serde(alias = "indonesia", alias = "id-ID")]
    Id,
    #[serde(alias = "english", alias = "en-US")]
    En,
}

impl Language {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::En => "en",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "id" | "indonesia" | "id-id" => Some(Self::Id),
            "en" | "english" | "en-us" => Some(Self::En),
            _ => None,
        }
    }

    pub fn t(self, key: TextKey) -> &'static str {
        translate(self, key)
    }

    /// Pilih teks ID/EN di titik pakai (RC7 Tahap 4, master 1.3):
    /// untuk string berformat/kontekstual yang tidak cocok jadi
    /// kunci `TextKey` tetap. Kedua varian wajib diisi pemanggil,
    /// jadi tidak ada jalur yang diam-diam tetap Indonesia.
    pub fn pick(self, id: &'static str, en: &'static str) -> &'static str {
        match self {
            Self::En => en,
            Self::Id => id,
        }
    }
}

/// Varian `pick` untuk pemanggil yang memegang `config.language`
/// sebagai string ("id"/"en", mis. UiPrefs). Nilai asing = ID.
pub fn pick(language: &str, id: &'static str, en: &'static str) -> &'static str {
    Language::parse(language).unwrap_or_default().pick(id, en)
}

/// Bahasa antarmuka proses ini dari `config.language` di
/// config.toml, di-cache sekali per proses (OnceLock). Dipakai
/// modul backend murni (mis. `image_buffer`) yang tidak dapat
/// memakai `tr()` lapisan Windows, agar pesan galatnya tidak
/// bocor Indonesia di mode EN (S182). Proses mode baru membaca
/// ulang, jadi ganti bahasa berlaku pada mode berikutnya.
pub fn process_language() -> Language {
    static LANGUAGE: std::sync::OnceLock<Language> = std::sync::OnceLock::new();
    *LANGUAGE.get_or_init(|| {
        // Baca kunci `language` langsung dari teks config, BUKAN
        // lewat Config::parse: parse sendiri dapat memanggil
        // tr() (peringatan kunci asing) dan OnceLock yang
        // re-entrant akan deadlock.
        let Ok(text) = read_config_text(&default_config_path()) else {
            return Language::default();
        };
        language_from_config_text(&text).unwrap_or_default()
    })
}

/// Extract the top-level `language` value from config text without a
/// full parse. Tolerates a UTF-8 BOM, single-quoted TOML strings,
/// quoted keys, and trailing comments.
pub fn language_from_config_text(text: &str) -> Option<Language> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            break;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let name = name.trim().trim_matches('"').trim_matches('\'');
        if name != "language" {
            continue;
        }
        let value = value.trim();
        let value = if let Some(rest) = value.strip_prefix('"') {
            rest.split('"').next().unwrap_or(rest)
        } else if let Some(rest) = value.strip_prefix('\'') {
            rest.split('\'').next().unwrap_or(rest)
        } else {
            value.split('#').next().unwrap_or(value).trim()
        };
        return Language::parse(value);
    }
    None
}

/// Pintasan dwibahasa backend: pilih teks ID/EN mengikuti
/// [`process_language`], setara `tr()` di lapisan Windows.
pub fn tr(id: &'static str, en: &'static str) -> &'static str {
    process_language().pick(id, en)
}

/// Templat dwibahasa dengan placeholder `{}` berurutan:
/// `format!` Rust menuntut literal, jadi templatenya dipilih
/// lewat [`tr`] lalu tiap `{}` diganti argumen berikutnya
/// (argumen sudah diformat pemanggil bila perlu presisi/hex).
pub fn tr_format(id: &'static str, en: &'static str, args: &[&str]) -> String {
    format_template(tr(id, en), args)
}

/// Replace `{}` placeholders left to right in one pass. Inserted
/// arguments are never rescanned, so an argument containing `{}`
/// cannot consume the next placeholder.
pub fn format_template(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    let mut args = args.iter();
    while let Some(at) = rest.find("{}") {
        out.push_str(&rest[..at]);
        match args.next() {
            Some(arg) => out.push_str(arg),
            None => out.push_str("{}"),
        }
        rest = &rest[at + 2..];
    }
    out.push_str(rest);
    out
}

/// Kunci teks layar utama. Tabel ID/EN di `translate` bersifat
/// exhaustive: menambah kunci tanpa kedua terjemahan tidak akan
/// terkompilasi; unit test memeriksa tidak ada teks kosong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKey {
    CaptureArea,
    Fullscreen,
    RecordScreen,
    OpenEditor,
    Pin,
    OutputFolder,
    Settings,
    CheckUpdate,
    Quit,
    Back,
    MainMenu,
    FooterCloseQuits,
    FooterCloseToTray,
    CloseToTray,
    CloseToTrayHint,
    RunAtStartup,
    LanguageLabel,
    HotkeysLabel,
    HotkeyRegion,
    HotkeyFullscreen,
    HotkeyRecording,
    HotkeyPrintScreen,
    HotkeyConflict,
    AutoSaveScreenshots,
    AlwaysAskSaveLocation,
    CheckUpdatesAuto,
    UpdateChannelLabel,
    ThemeLabel,
    Save,
    SaveAs,
    Copy,
    Cancel,
    StartRecording,
    Pause,
    Resume,
    Stop,
    Discard,
    Microphone,
    SystemAudio,
    Countdown,
    QualityPreset,
    FpsLabel,
    BackToMainMenu,
    PlayVideo,
    OpenFolder,
    Edit,
    UpdateAvailable,
    UpToDate,
    CheckingUpdate,
    ConfigCorruptTitle,
    ResetToDefault,
    KeepMyConfig,
    UnsavedChanges,
    SaveAndQuit,
    DiscardAndQuit,
    DragToSelectArea,
    Recording,
    Seconds,
    ImageFormatLabel,
    OutputDirectoryLabel,
    IncludeCursor,
    CopyToClipboard,
    OpenEditorAfterCapture,
    VersionLabel,
    Tagline,
    RecordArea,
    Area,
    Window,
    Audio,
    Storage,
    AskLocation,
    AutoSaveShort,
    SaveSettings,
    NoStableRelease,
    Copied,
    Ready,
    Saved,
    Thickness,
    Undo,
    Redo,
    Close,
    OpenImage,
    ChooseFolder,
    ScreenshotDone,
    RecordingDone,
    ExportVideoAs,
    SaveRecordingAs,
    SaveScreenshotAs,
}

impl TextKey {
    pub const ALL: &'static [TextKey] = &[
        Self::CaptureArea,
        Self::Fullscreen,
        Self::RecordScreen,
        Self::OpenEditor,
        Self::Pin,
        Self::OutputFolder,
        Self::Settings,
        Self::CheckUpdate,
        Self::Quit,
        Self::Back,
        Self::MainMenu,
        Self::FooterCloseQuits,
        Self::FooterCloseToTray,
        Self::CloseToTray,
        Self::CloseToTrayHint,
        Self::RunAtStartup,
        Self::LanguageLabel,
        Self::HotkeysLabel,
        Self::HotkeyRegion,
        Self::HotkeyFullscreen,
        Self::HotkeyRecording,
        Self::HotkeyPrintScreen,
        Self::HotkeyConflict,
        Self::AutoSaveScreenshots,
        Self::AlwaysAskSaveLocation,
        Self::CheckUpdatesAuto,
        Self::UpdateChannelLabel,
        Self::ThemeLabel,
        Self::Save,
        Self::SaveAs,
        Self::Copy,
        Self::Cancel,
        Self::StartRecording,
        Self::Pause,
        Self::Resume,
        Self::Stop,
        Self::Discard,
        Self::Microphone,
        Self::SystemAudio,
        Self::Countdown,
        Self::QualityPreset,
        Self::FpsLabel,
        Self::BackToMainMenu,
        Self::PlayVideo,
        Self::OpenFolder,
        Self::Edit,
        Self::UpdateAvailable,
        Self::UpToDate,
        Self::CheckingUpdate,
        Self::ConfigCorruptTitle,
        Self::ResetToDefault,
        Self::KeepMyConfig,
        Self::UnsavedChanges,
        Self::SaveAndQuit,
        Self::DiscardAndQuit,
        Self::DragToSelectArea,
        Self::Recording,
        Self::Seconds,
        Self::ImageFormatLabel,
        Self::OutputDirectoryLabel,
        Self::IncludeCursor,
        Self::CopyToClipboard,
        Self::OpenEditorAfterCapture,
        Self::VersionLabel,
        Self::Tagline,
        Self::RecordArea,
        Self::Area,
        Self::Window,
        Self::Audio,
        Self::Storage,
        Self::AskLocation,
        Self::AutoSaveShort,
        Self::SaveSettings,
        Self::NoStableRelease,
        Self::Copied,
        Self::Ready,
        Self::Saved,
        Self::Thickness,
        Self::Undo,
        Self::Redo,
        Self::Close,
        Self::OpenImage,
        Self::ChooseFolder,
        Self::ScreenshotDone,
        Self::RecordingDone,
        Self::ExportVideoAs,
        Self::SaveRecordingAs,
        Self::SaveScreenshotAs,
    ];
}

pub fn translate(language: Language, key: TextKey) -> &'static str {
    use Language::{En, Id};
    use TextKey::*;
    match (language, key) {
        (Id, CaptureArea) => "Ambil Area",
        (En, CaptureArea) => "Capture Area",
        (Id, Fullscreen) => "Layar Penuh",
        (En, Fullscreen) => "Fullscreen",
        (Id, RecordScreen) => "Rekam Layar",
        (En, RecordScreen) => "Record Screen",
        // RC7 Tahap 3 (master 3.9): langsung dialog pilih gambar.
        (Id, OpenEditor) => "Edit Gambar (File)",
        (En, OpenEditor) => "Edit Image (File)",
        (Id, Pin) => "Sematkan",
        (En, Pin) => "Pin",
        (Id, OutputFolder) => "Folder Hasil",
        (En, OutputFolder) => "Output Folder",
        (Id, Settings) => "Pengaturan",
        (En, Settings) => "Settings",
        (Id, CheckUpdate) => "Cek Update",
        (En, CheckUpdate) => "Check for Updates",
        (Id, Quit) => "Keluar",
        (En, Quit) => "Quit",
        // RC9 5.4: label tanpa panah; ikon vektor HubIcon::Back di
        // tombol yang menggambar panahnya (dulu "← ← Kembali" ganda).
        (Id, Back) => "Kembali",
        (En, Back) => "Back",
        (Id, MainMenu) => "Menu Utama",
        (En, MainMenu) => "Main Menu",
        (Id, FooterCloseQuits) => "Menutup jendela akan menutup Luke Capture sepenuhnya.",
        (En, FooterCloseQuits) => "Closing the window quits Luke Capture completely.",
        (Id, FooterCloseToTray) => {
            "Menutup jendela menyembunyikan Luke Capture ke system tray (hotkey global tetap aktif)."
        }
        (En, FooterCloseToTray) => {
            "Closing the window hides Luke Capture to the system tray (global hotkeys stay active)."
        }
        (Id, CloseToTray) => {
            "Tetap aktif di system tray saat jendela ditutup (untuk hotkey global)"
        }
        (En, CloseToTray) => "Stay in the system tray when the window closes (for global hotkeys)",
        (Id, CloseToTrayHint) => {
            "Jika mati, hotkey global hanya aktif selama jendela terbuka dan aplikasi benar-benar berhenti saat ditutup."
        }
        (En, CloseToTrayHint) => {
            "When off, global hotkeys work only while the window is open and the app fully stops when closed."
        }
        (Id, RunAtStartup) => "Jalankan saat Windows menyala",
        (En, RunAtStartup) => "Run when Windows starts",
        (Id, LanguageLabel) => "Bahasa",
        (En, LanguageLabel) => "Language",
        (Id, HotkeysLabel) => "Hotkey global",
        (En, HotkeysLabel) => "Global hotkeys",
        (Id, HotkeyRegion) => "Ambil area",
        (En, HotkeyRegion) => "Capture area",
        (Id, HotkeyFullscreen) => "Layar penuh",
        (En, HotkeyFullscreen) => "Fullscreen",
        (Id, HotkeyRecording) => "Mulai/stop rekam",
        (En, HotkeyRecording) => "Start/stop recording",
        (Id, HotkeyPrintScreen) => "Tombol Print Screen mengambil area",
        (En, HotkeyPrintScreen) => "Print Screen key captures an area",
        (Id, HotkeyConflict) => "Hotkey bentrok dengan aksi lain; ubah salah satunya.",
        (En, HotkeyConflict) => "This hotkey conflicts with another action; change one of them.",
        (Id, AutoSaveScreenshots) => "Simpan otomatis ke folder default",
        (En, AutoSaveScreenshots) => "Automatically save to the default folder",
        (Id, AlwaysAskSaveLocation) => "Selalu tanya lokasi simpan (Save As)",
        (En, AlwaysAskSaveLocation) => "Always ask where to save (Save As)",
        (Id, CheckUpdatesAuto) => "Cek pembaruan otomatis saat dibuka",
        (En, CheckUpdatesAuto) => "Check for updates automatically on open",
        (Id, UpdateChannelLabel) => "Kanal pembaruan",
        (En, UpdateChannelLabel) => "Update channel",
        (Id, ThemeLabel) => "Tema",
        (En, ThemeLabel) => "Theme",
        (Id, Save) => "Simpan",
        (En, Save) => "Save",
        (Id, SaveAs) => "Simpan Sebagai...",
        (En, SaveAs) => "Save As...",
        (Id, Copy) => "Salin",
        (En, Copy) => "Copy",
        (Id, Cancel) => "Batal",
        (En, Cancel) => "Cancel",
        (Id, StartRecording) => "Mulai Rekam",
        (En, StartRecording) => "Start Recording",
        (Id, Pause) => "Jeda",
        (En, Pause) => "Pause",
        (Id, Resume) => "Lanjut",
        (En, Resume) => "Resume",
        (Id, Stop) => "Berhenti",
        (En, Stop) => "Stop",
        (Id, Discard) => "Buang",
        (En, Discard) => "Discard",
        (Id, Microphone) => "Mikrofon",
        (En, Microphone) => "Microphone",
        (Id, SystemAudio) => "Suara Sistem",
        (En, SystemAudio) => "System Audio",
        (Id, Countdown) => "Hitung Mundur",
        (En, Countdown) => "Countdown",
        (Id, QualityPreset) => "Preset Kualitas",
        (En, QualityPreset) => "Quality Preset",
        (Id, FpsLabel) => "FPS",
        (En, FpsLabel) => "FPS",
        (Id, BackToMainMenu) => "Kembali ke Menu Utama",
        (En, BackToMainMenu) => "Back to Main Menu",
        (Id, PlayVideo) => "Putar Video",
        (En, PlayVideo) => "Play Video",
        (Id, OpenFolder) => "Buka Folder",
        (En, OpenFolder) => "Open Folder",
        (Id, Edit) => "Edit",
        (En, Edit) => "Edit",
        (Id, UpdateAvailable) => "Pembaruan tersedia",
        (En, UpdateAvailable) => "Update available",
        (Id, UpToDate) => "Sudah versi terbaru",
        (En, UpToDate) => "Already up to date",
        (Id, CheckingUpdate) => "Memeriksa pembaruan...",
        (En, CheckingUpdate) => "Checking for updates...",
        (Id, ConfigCorruptTitle) => "Konfigurasi Luke Capture rusak",
        (En, ConfigCorruptTitle) => "Luke Capture configuration is damaged",
        (Id, ResetToDefault) => "Reset ke Default",
        (En, ResetToDefault) => "Reset to Default",
        (Id, KeepMyConfig) => "Pertahankan Konfigurasi Saya",
        (En, KeepMyConfig) => "Keep My Configuration",
        (Id, UnsavedChanges) => "Ada perubahan yang belum disimpan.",
        (En, UnsavedChanges) => "There are unsaved changes.",
        (Id, SaveAndQuit) => "Simpan & Keluar",
        (En, SaveAndQuit) => "Save & Quit",
        (Id, DiscardAndQuit) => "Buang & Keluar",
        (En, DiscardAndQuit) => "Discard & Quit",
        (Id, DragToSelectArea) => "Seret untuk memilih area",
        (En, DragToSelectArea) => "Drag to select an area",
        (Id, Recording) => "Merekam",
        (En, Recording) => "Recording",
        (Id, Seconds) => "detik",
        (En, Seconds) => "seconds",
        (Id, ImageFormatLabel) => "Format gambar",
        (En, ImageFormatLabel) => "Image format",
        (Id, OutputDirectoryLabel) => "Folder hasil",
        (En, OutputDirectoryLabel) => "Output folder",
        (Id, IncludeCursor) => "Sertakan kursor",
        (En, IncludeCursor) => "Include cursor",
        (Id, CopyToClipboard) => "Salin ke clipboard",
        (En, CopyToClipboard) => "Copy to clipboard",
        (Id, OpenEditorAfterCapture) => "Buka editor setelah screenshot",
        (En, OpenEditorAfterCapture) => "Open the editor after a screenshot",
        (Id, VersionLabel) => "Versi",
        (En, VersionLabel) => "Version",
        (Id, Tagline) => "Screenshot, rekam layar, dan editor ringan.",
        (En, Tagline) => "Lightweight screenshots, screen recording, and editor.",
        (Id, RecordArea) => "Area rekaman",
        (En, RecordArea) => "Recording area",
        (Id, Area) => "Area",
        (En, Area) => "Area",
        (Id, Window) => "Jendela",
        (En, Window) => "Window",
        (Id, Audio) => "Audio",
        (En, Audio) => "Audio",
        (Id, Storage) => "Penyimpanan",
        (En, Storage) => "Storage",
        (Id, AskLocation) => "Tanya lokasi",
        (En, AskLocation) => "Ask location",
        (Id, AutoSaveShort) => "Auto-simpan",
        (En, AutoSaveShort) => "Auto-save",
        (Id, SaveSettings) => "Simpan Pengaturan",
        (En, SaveSettings) => "Save Settings",
        (Id, NoStableRelease) => {
            "Belum ada rilis stabil. Gunakan kanal Pre-release untuk pembaruan RC."
        }
        (En, NoStableRelease) => {
            "No stable release yet. Use the Pre-release channel for RC updates."
        }
        (Id, Copied) => "✓ Tersalin!",
        (En, Copied) => "✓ Copied!",
        (Id, Ready) => "Siap",
        (En, Ready) => "Ready",
        (Id, Saved) => "Tersimpan",
        (En, Saved) => "Saved",
        (Id, Thickness) => "Tebal",
        (En, Thickness) => "Thickness",
        (Id, Undo) => "Urungkan",
        (En, Undo) => "Undo",
        (Id, Redo) => "Ulangi",
        (En, Redo) => "Redo",
        (Id, Close) => "Tutup",
        (En, Close) => "Close",
        (Id, OpenImage) => "Buka Gambar",
        (En, OpenImage) => "Open Image",
        (Id, ChooseFolder) => "Pilih Folder...",
        (En, ChooseFolder) => "Choose Folder...",
        (Id, ScreenshotDone) => "Screenshot Selesai",
        (En, ScreenshotDone) => "Screenshot Done",
        (Id, RecordingDone) => "Rekaman Selesai",
        (En, RecordingDone) => "Recording Done",
        (Id, ExportVideoAs) => "Export Video Sebagai",
        (En, ExportVideoAs) => "Export Video As",
        (Id, SaveRecordingAs) => "Simpan Rekaman Sebagai",
        (En, SaveRecordingAs) => "Save Recording As",
        (Id, SaveScreenshotAs) => "Simpan Screenshot Sebagai",
        (En, SaveScreenshotAs) => "Save Screenshot As",
    }
}

// ------------------------------------------------------------- Hotkey

/// Nilai modifier `RegisterHotKey` (Win32 MOD_*), tanpa MOD_NOREPEAT;
/// pemanggil boleh menambahkan 0x4000 sendiri.
pub mod hotkey_modifiers {
    pub const ALT: u32 = 0x0001;
    pub const CONTROL: u32 = 0x0002;
    pub const SHIFT: u32 = 0x0004;
    pub const WIN: u32 = 0x0008;
    pub const NOREPEAT: u32 = 0x4000;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub modifiers: u32,
    /// Virtual-key code Win32 (VK_*).
    pub vk: u32,
    /// Bentuk kanonik, mis. "Ctrl+Shift+S".
    pub canonical: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ScreenshotRegion,
    ScreenshotFullscreen,
    ToggleRecording,
    PrintScreen,
}

impl HotkeyAction {
    /// ID unik untuk RegisterHotKey; jangan diubah antar-rilis.
    pub fn id(self) -> i32 {
        match self {
            Self::ScreenshotRegion => 1,
            Self::ScreenshotFullscreen => 2,
            Self::ToggleRecording => 3,
            Self::PrintScreen => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ScreenshotRegion => "screenshot_region",
            Self::ScreenshotFullscreen => "screenshot_fullscreen",
            Self::ToggleRecording => "toggle_recording",
            Self::PrintScreen => "print_screen",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredHotkey {
    pub action: HotkeyAction,
    pub id: i32,
    pub parsed: ParsedHotkey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyError {
    Empty,
    UnknownKey(String),
    DuplicateModifier(String),
    MultipleKeys(String),
    /// Tombol huruf/angka tanpa modifier akan membajak pengetikan.
    ModifierRequired(String),
    Conflict {
        first: &'static str,
        second: &'static str,
        canonical: String,
    },
}

impl std::fmt::Display for HotkeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "hotkey kosong"),
            Self::UnknownKey(key) => write!(f, "tombol hotkey tidak dikenal: {key}"),
            Self::DuplicateModifier(part) => write!(f, "modifier hotkey ganda: {part}"),
            Self::MultipleKeys(text) => write!(f, "hotkey hanya boleh satu tombol utama: {text}"),
            Self::ModifierRequired(text) => {
                write!(f, "hotkey {text} membutuhkan Ctrl/Alt/Shift/Win")
            }
            Self::Conflict {
                first,
                second,
                canonical,
            } => write!(f, "hotkey {canonical} bentrok: {first} dan {second}"),
        }
    }
}

impl std::error::Error for HotkeyError {}

fn vk_for_key(key: &str) -> Option<(u32, String)> {
    let upper = key.trim().to_ascii_uppercase();
    let single = |vk: u32, name: &str| Some((vk, name.to_string()));
    match upper.as_str() {
        "PRINTSCREEN" | "PRINT SCREEN" | "PRTSC" | "SNAPSHOT" => single(0x2C, "PrintScreen"),
        "SPACE" => single(0x20, "Space"),
        "ESC" | "ESCAPE" => single(0x1B, "Esc"),
        "TAB" => single(0x09, "Tab"),
        "ENTER" | "RETURN" => single(0x0D, "Enter"),
        "BACKSPACE" => single(0x08, "Backspace"),
        "DELETE" | "DEL" => single(0x2E, "Delete"),
        "INSERT" | "INS" => single(0x2D, "Insert"),
        "HOME" => single(0x24, "Home"),
        "END" => single(0x23, "End"),
        "PAGEUP" | "PGUP" => single(0x21, "PageUp"),
        "PAGEDOWN" | "PGDN" => single(0x22, "PageDown"),
        "LEFT" => single(0x25, "Left"),
        "UP" => single(0x26, "Up"),
        "RIGHT" => single(0x27, "Right"),
        "DOWN" => single(0x28, "Down"),
        ";" => single(0xBA, ";"),
        "=" => single(0xBB, "="),
        "," => single(0xBC, ","),
        "-" => single(0xBD, "-"),
        "." => single(0xBE, "."),
        "/" => single(0xBF, "/"),
        "`" => single(0xC0, "`"),
        "[" => single(0xDB, "["),
        "\\" => single(0xDC, "\\"),
        "]" => single(0xDD, "]"),
        "'" => single(0xDE, "'"),
        _ => {
            if upper.len() == 1 {
                let ch = upper.chars().next()?;
                if ch.is_ascii_alphanumeric() {
                    return Some((ch as u32, upper));
                }
                return None;
            }
            if let Some(number) = upper.strip_prefix('F')
                && let Ok(n) = number.parse::<u32>()
                && (1..=24).contains(&n)
            {
                return Some((0x70 + n - 1, format!("F{n}")));
            }
            None
        }
    }
}

/// Parse hotkey config seperti "Ctrl+Shift+S", "Alt+F9", "PrintScreen".
/// String kosong = hotkey dinonaktifkan (ditangani `Hotkeys::parsed_all`).
pub fn parse_hotkey(text: &str) -> Result<ParsedHotkey, HotkeyError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(HotkeyError::Empty);
    }
    let mut modifiers = 0u32;
    let mut key: Option<(u32, String)> = None;
    for part in text.split('+') {
        let part = part.trim();
        if part.is_empty() {
            return Err(HotkeyError::UnknownKey(text.to_string()));
        }
        let modifier = match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => Some(hotkey_modifiers::CONTROL),
            "alt" => Some(hotkey_modifiers::ALT),
            "shift" => Some(hotkey_modifiers::SHIFT),
            "win" | "windows" | "super" | "meta" => Some(hotkey_modifiers::WIN),
            _ => None,
        };
        if let Some(modifier) = modifier {
            if modifiers & modifier != 0 {
                return Err(HotkeyError::DuplicateModifier(part.to_string()));
            }
            modifiers |= modifier;
            continue;
        }
        if key.is_some() {
            return Err(HotkeyError::MultipleKeys(text.to_string()));
        }
        key = Some(vk_for_key(part).ok_or_else(|| HotkeyError::UnknownKey(part.to_string()))?);
    }
    let (vk, key_name) = key.ok_or_else(|| HotkeyError::UnknownKey(text.to_string()))?;
    let bare_allowed = (0x70..=0x87).contains(&vk) || vk == 0x2C; // F1-F24 / PrintScreen
    if modifiers == 0 && !bare_allowed {
        return Err(HotkeyError::ModifierRequired(text.to_string()));
    }
    let mut canonical = String::new();
    for (flag, name) in [
        (hotkey_modifiers::CONTROL, "Ctrl"),
        (hotkey_modifiers::ALT, "Alt"),
        (hotkey_modifiers::SHIFT, "Shift"),
        (hotkey_modifiers::WIN, "Win"),
    ] {
        if modifiers & flag != 0 {
            canonical.push_str(name);
            canonical.push('+');
        }
    }
    canonical.push_str(&key_name);
    Ok(ParsedHotkey {
        modifiers,
        vk,
        canonical,
    })
}

impl Hotkeys {
    /// T3: parse SELURUH hotkey config (bukan hanya print_screen) dan
    /// deteksi konflik antar-aksi. String kosong menonaktifkan aksi itu.
    /// `print_screen = true` setara hotkey PrintScreen tanpa modifier
    /// untuk aksi ambil area, dan ikut dicek konfliknya.
    pub fn parsed_all(&self) -> Result<Vec<RegisteredHotkey>, HotkeyError> {
        let mut out: Vec<RegisteredHotkey> = Vec::new();
        for (action, text) in [
            (HotkeyAction::ScreenshotRegion, &self.screenshot_region),
            (
                HotkeyAction::ScreenshotFullscreen,
                &self.screenshot_fullscreen,
            ),
            (HotkeyAction::ToggleRecording, &self.toggle_recording),
        ] {
            if text.trim().is_empty() {
                continue;
            }
            out.push(RegisteredHotkey {
                action,
                id: action.id(),
                parsed: parse_hotkey(text)?,
            });
        }
        if self.print_screen {
            out.push(RegisteredHotkey {
                action: HotkeyAction::PrintScreen,
                id: HotkeyAction::PrintScreen.id(),
                parsed: parse_hotkey("PrintScreen")?,
            });
        }
        for (index, left) in out.iter().enumerate() {
            for right in &out[index + 1..] {
                if left.parsed.modifiers == right.parsed.modifiers
                    && left.parsed.vk == right.parsed.vk
                {
                    return Err(HotkeyError::Conflict {
                        first: left.action.label(),
                        second: right.action.label(),
                        canonical: left.parsed.canonical.clone(),
                    });
                }
                debug_assert_ne!(left.id, right.id);
            }
        }
        Ok(out)
    }

    pub fn validate(&self) -> Result<Vec<RegisteredHotkey>, HotkeyError> {
        self.parsed_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rc5_defaults_save_as_updates_theme_and_actual_folder() {
        let config = Config::default();
        assert!(config.always_ask_save_location);
        assert!(config.check_updates_auto);
        assert_eq!(config.update_channel, UpdateChannel::PreRelease);
        assert_eq!(config.theme, ThemeMode::System);
        // Folder default adalah path aktual, bukan string kosong.
        assert!(!config.output_directory.trim().is_empty());
        assert!(config.output_directory.contains("Luke Capture"));
        assert_eq!(config.last_save_folder, config.output_directory);
        assert_eq!(
            config.resolved_output_directory(),
            PathBuf::from(&config.output_directory)
        );
        assert_eq!(
            config.save_decision(),
            crate::utils::SaveDecision::PromptSaveAs {
                initial_directory: PathBuf::from(&config.output_directory)
            }
        );
    }

    #[test]
    fn old_config_without_rc5_fields_keeps_safe_defaults() {
        let parsed: Config =
            toml::from_str("output_directory = \"\"\nimage_format = \"png\"\n").unwrap();
        assert!(parsed.always_ask_save_location);
        assert!(parsed.check_updates_auto);
        // Path lama yang kosong tetap ter-resolve ke folder aktual.
        assert!(!parsed.resolved_output_directory().as_os_str().is_empty());
        assert!(!parsed.resolved_last_save_folder().as_os_str().is_empty());
    }

    #[test]
    fn save_as_toggle_off_and_last_folder_recorded() {
        let mut config = Config {
            always_ask_save_location: false,
            ..Config::default()
        };
        config.record_last_save_folder(Path::new("D:/Hasil/capture-1.png"));
        assert_eq!(
            config.save_decision(),
            crate::utils::SaveDecision::SaveDirectly {
                directory: PathBuf::from("D:/Hasil")
            }
        );
        // check_updates_auto dapat dimatikan dan bertahan di TOML.
        config.check_updates_auto = false;
        config.update_channel = UpdateChannel::Stable;
        config.theme = ThemeMode::Dark;
        let text = toml::to_string_pretty(&config).unwrap();
        assert!(text.contains("check_updates_auto = false"));
        assert!(text.contains("update_channel = \"stable\""));
        assert!(text.contains("theme = \"dark\""));
        let parsed: Config = toml::from_str(&text).unwrap();
        assert!(!parsed.check_updates_auto);
        assert_eq!(parsed.update_channel, UpdateChannel::Stable);
        assert!(parsed.theme.resolves_dark(false));
        assert!(!ThemeMode::Light.resolves_dark(true));
        assert!(ThemeMode::System.resolves_dark(true));
    }

    #[test]
    fn example_config_parses_with_rc5_fields() {
        let parsed: Config = toml::from_str(include_str!("../config.example.toml")).unwrap();
        assert!(parsed.always_ask_save_location);
        assert!(parsed.last_save_folder.is_empty());
        assert!(parsed.check_updates_auto);
        assert_eq!(parsed.update_channel, UpdateChannel::PreRelease);
        assert_eq!(parsed.theme, ThemeMode::System);
    }

    #[test]
    fn default_config_round_trips() {
        let config = Config::default();
        let text = toml::to_string_pretty(&config).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.hotkeys.screenshot_region, "Ctrl+Shift+S");
        assert_eq!(parsed.image_format, ImageFormat::Png);
    }

    fn temp_config_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "luke-capture-config-test-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("config.toml")
    }

    #[test]
    fn rc6_defaults_close_total_no_startup_no_auto_save() {
        let config = Config::default();
        assert!(!config.close_to_tray, "default X = keluar total");
        assert_eq!(config.close_action(), CloseAction::QuitCompletely);
        assert!(!config.run_at_startup, "startup default OFF");
        assert!(!config.auto_save_screenshots, "auto-save default OFF");
        assert!(!config.should_auto_save_capture());
        assert_eq!(config.language, Language::Id);
        // Dead keys filename_pattern/cleanup_temp_files were removed;
        // old files carrying them now get the unknown-key warning.
        assert!(
            unknown_config_keys("filename_pattern = \"x\"\ncleanup_temp_files = true\n").len() == 2
        );
        // Config lama tanpa field RC6 tetap aman (serde default).
        let old: Config = toml::from_str("image_format = \"png\"\n").unwrap();
        assert!(!old.close_to_tray && !old.run_at_startup && !old.auto_save_screenshots);
        // Toggle ON bertahan di TOML.
        let on: Config = toml::from_str(
            "close_to_tray = true\nrun_at_startup = true\nauto_save_screenshots = true\nlanguage = \"en\"\n",
        )
        .unwrap();
        assert_eq!(on.close_action(), CloseAction::HideToTray);
        assert!(on.run_at_startup && on.should_auto_save_capture());
        assert_eq!(on.language, Language::En);
    }

    #[test]
    fn corrupt_config_creates_bak_and_is_never_overwritten() {
        let path = temp_config_path("corrupt");
        let broken = "[recording]\ncountdown_seconds = \"lima\"\n";
        fs::write(&path, broken).unwrap();
        // load_or_report: .bak dibuat, file asli utuh, pesan dialog jelas.
        let load = Config::load_or_report(&path);
        assert!(load.is_corrupt());
        let message = load.dialog_message().unwrap();
        assert!(message.contains("BELUM diubah"), "{message}");
        assert!(message.contains("config.toml.bak"), "{message}");
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);
        assert_eq!(
            fs::read_to_string(config_backup_path(&path)).unwrap(),
            broken
        );
        // save() biasa (jalur Simpan Pengaturan) DITOLAK, tidak menimpa.
        let error = Config::default().save(&path).unwrap_err();
        assert!(matches!(error, ConfigError::CorruptExisting { .. }));
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);
        // Hanya Reset eksplisit yang boleh menulis ulang; .bak tetap ada.
        let reset = Config::reset_to_default(&path).unwrap();
        assert!(!reset.close_to_tray);
        assert!(Config::load(&path).is_ok());
        assert_eq!(
            fs::read_to_string(config_backup_path(&path)).unwrap(),
            broken
        );
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn missing_config_is_default_not_corrupt() {
        let path = temp_config_path("missing");
        assert!(matches!(
            Config::load_or_report(&path),
            ConfigLoad::Missing(_)
        ));
        assert!(!path.exists(), "load tidak menulis file");
        Config::default().save(&path).unwrap();
        assert!(matches!(
            Config::load_or_report(&path),
            ConfigLoad::Loaded(_)
        ));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn hotkey_parser_all_actions_unique_ids_and_conflicts() {
        let hotkeys = Hotkeys {
            screenshot_region: "ctrl+shift+s".to_string(),
            screenshot_fullscreen: "Alt+F9".to_string(),
            toggle_recording: "Win+Shift+R".to_string(),
            print_screen: true,
        };
        let parsed = hotkeys.parsed_all().unwrap();
        assert_eq!(parsed.len(), 4);
        let mut ids: Vec<i32> = parsed.iter().map(|h| h.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 4, "ID hotkey harus unik");
        assert_eq!(parsed[0].parsed.canonical, "Ctrl+Shift+S");
        assert_eq!(parsed[0].parsed.vk, 'S' as u32);
        assert_eq!(
            parsed[0].parsed.modifiers,
            hotkey_modifiers::CONTROL | hotkey_modifiers::SHIFT
        );
        assert_eq!(parsed[3].parsed.vk, 0x2C);
        // Konflik antar-aksi terdeteksi, termasuk melawan PrintScreen.
        let conflict = Hotkeys {
            screenshot_fullscreen: "Ctrl+Shift+S".to_string(),
            ..hotkeys.clone()
        };
        assert!(matches!(
            conflict.parsed_all(),
            Err(HotkeyError::Conflict { .. })
        ));
        let conflict_ps = Hotkeys {
            screenshot_region: "PrintScreen".to_string(),
            ..hotkeys.clone()
        };
        assert!(matches!(
            conflict_ps.parsed_all(),
            Err(HotkeyError::Conflict { .. })
        ));
        // Kosong = nonaktif; huruf tanpa modifier ditolak; tombol asing ditolak.
        let disabled = Hotkeys {
            screenshot_region: String::new(),
            print_screen: false,
            ..hotkeys
        };
        assert_eq!(disabled.parsed_all().unwrap().len(), 2);
        assert!(matches!(
            parse_hotkey("S"),
            Err(HotkeyError::ModifierRequired(_))
        ));
        assert!(matches!(
            parse_hotkey("Ctrl+Banana"),
            Err(HotkeyError::UnknownKey(_))
        ));
        assert_eq!(parse_hotkey("F9").unwrap().vk, 0x78);
    }

    #[test]
    fn fps_clamped_to_allowed_values_on_load_and_save() {
        // RC7 1.4: fps = 999 di-clamp langsung saat load, bukan
        // menunggu halaman Pengaturan dibuka.
        assert_eq!(clamp_fps(999), 120);
        assert_eq!(clamp_fps(90), 90);
        assert_eq!(clamp_fps(120), 120);
        assert_eq!(clamp_fps(75), 60, "seri 60/90 memilih beban lebih rendah");
        assert_eq!(clamp_fps(0), 24);
        assert_eq!(clamp_fps(1), 24);
        assert_eq!(clamp_fps(24), 24);
        assert_eq!(clamp_fps(30), 30);
        assert_eq!(clamp_fps(60), 60);
        assert_eq!(clamp_fps(45), 30, "seri memilih beban lebih rendah");
        assert_eq!(clamp_fps(59), 60);
        let parsed = Config::parse("[recording]\nfps = 999\n").unwrap();
        assert_eq!(parsed.recording.fps, 120);
        let parsed = Config::parse("[recording]\nfps = 24\n").unwrap();
        assert_eq!(parsed.recording.fps, 24);
        // Jalur save pun tidak menulis fps tidak sah ke disk.
        let path = temp_config_path("fps-clamp");
        let mut config = Config::default();
        config.recording.fps = 999;
        config.save(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("fps = 120"), "{text}");
        assert_eq!(Config::load(&path).unwrap().recording.fps, 120);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn volume_percent_clamped_and_old_config_defaults_100() {
        // Config lama tanpa field volume: default 100%, tidak mute.
        let parsed = Config::parse("[recording]\nfps = 30\n").unwrap();
        assert_eq!(parsed.recording.microphone_volume_percent, 100);
        assert_eq!(parsed.recording.system_volume_percent, 100);
        assert!(!parsed.recording.microphone_muted);
        assert!(!parsed.recording.system_muted);
        // Di luar batas (mic 300%, sistem 150%) di-clamp saat load.
        let parsed = Config::parse(
            "[recording]\nmicrophone_volume_percent = 999\nsystem_volume_percent = 150\nmicrophone_muted = true\n",
        )
        .unwrap();
        assert_eq!(parsed.recording.microphone_volume_percent, 300);
        assert_eq!(parsed.recording.system_volume_percent, 150);
        assert!(parsed.recording.microphone_muted);
        // Kunci volume dikenal, bukan kunci asing.
        assert!(
            unknown_keys_warning(
                "[recording]\nmicrophone_volume_percent = 80\nsystem_muted = true\n"
            )
            .is_none()
        );
    }

    #[test]
    fn recording_rc8_defaults_cursor_on_sidecar_off_device_kosong() {
        let config = Config::default();
        assert!(config.recording.show_cursor, "kursor rekaman default ON");
        assert!(
            !config.recording.save_metadata_sidecar,
            ".lcmeta.json default OFF di folder hasil"
        );
        assert!(config.recording.microphone_device_id.is_empty());
        assert!(config.recording.loopback_device_id.is_empty());
        // Config lama tanpa field RC8 tetap terbaca dengan default sama.
        let parsed: Config = toml::from_str("[recording]\nfps = 30\n").unwrap();
        assert!(parsed.recording.show_cursor);
        assert!(!parsed.recording.save_metadata_sidecar);
        // Pilihan pengguna dipertahankan round-trip.
        let parsed: Config = toml::from_str(
            "[recording]\nshow_cursor = false\nsave_metadata_sidecar = true\nmicrophone_device_id = \"mic-1\"\nloopback_device_id = \"spk-1\"\n",
        )
        .unwrap();
        assert!(!parsed.recording.show_cursor);
        assert!(parsed.recording.save_metadata_sidecar);
        assert_eq!(parsed.recording.microphone_device_id, "mic-1");
        assert_eq!(parsed.recording.loopback_device_id, "spk-1");
        assert!(unknown_keys_warning(
            "[recording]\nshow_cursor = true\nsave_metadata_sidecar = false\nmicrophone_device_id = \"\"\nloopback_device_id = \"\"\n"
        )
        .is_none());
    }

    #[test]
    fn unknown_config_keys_warned_not_silently_dropped() {
        // RC7 1.4: kunci asing terdeteksi (termasuk bersarang) untuk
        // peringatan log/banner non-blocking; kunci sah tidak ditandai.
        let text = "language = \"id\"\nkunci_asing = 1\n[recording]\nfps = 30\nfps_maks = 999\n[hotkeys]\nscreenshot_region = \"Ctrl+Shift+S\"\nterbang = \"F9\"\n";
        assert_eq!(
            unknown_config_keys(text),
            vec![
                "hotkeys.terbang".to_string(),
                "kunci_asing".to_string(),
                "recording.fps_maks".to_string(),
            ]
        );
        let warning = unknown_keys_warning(text).unwrap();
        assert!(warning.contains("kunci_asing"), "{warning}");
        assert!(warning.contains("recording.fps_maks"), "{warning}");
        // Config sah + contoh bawaan: tanpa peringatan.
        assert!(unknown_keys_warning("language = \"en\"\n[recording]\nfps = 60\n").is_none());
        assert!(unknown_keys_warning(include_str!("../config.example.toml")).is_none());
        // TOML rusak: bukan urusan peringatan kunci asing (jalur K1).
        assert!(unknown_config_keys("[recording\nfps =").is_empty());
        // Kunci asing tidak memblokir load.
        let parsed = Config::parse(text).unwrap();
        assert_eq!(parsed.recording.fps, 30);
    }

    #[test]
    fn translations_id_en_complete_and_nonempty() {
        assert!(TextKey::ALL.len() >= 80, "tabel kunci menyusut?");
        // Tidak ada kunci ganda di ALL (kunci ganda = kunci lain
        // hilang dari uji kelengkapan tanpa ketahuan).
        let mut seen = std::collections::HashSet::new();
        for &key in TextKey::ALL {
            assert!(seen.insert(format!("{key:?}")), "kunci ganda {key:?}");
        }
        // ID dan EN wajib berbeda, kecuali istilah yang memang sama
        // di kedua bahasa; ini menangkap EN yang lupa diterjemahkan
        // (disalin dari ID) yang lolos uji non-kosong saja.
        let same_in_both = ["FPS", "Area", "Audio", "Edit"];
        for &key in TextKey::ALL {
            let id = translate(Language::Id, key);
            let en = translate(Language::En, key);
            assert!(!id.trim().is_empty(), "ID kosong untuk {key:?}");
            assert!(!en.trim().is_empty(), "EN kosong untuk {key:?}");
            if !same_in_both.contains(&id) {
                assert_ne!(id, en, "EN sama dengan ID untuk {key:?}: {id:?}");
            }
        }
        // pick() mengikuti bahasa, nilai asing jatuh ke ID.
        assert_eq!(pick("en", "Simpan", "Save"), "Save");
        assert_eq!(pick("id", "Simpan", "Save"), "Simpan");
        assert_eq!(pick("xx", "Simpan", "Save"), "Simpan");
        assert_eq!(Language::En.pick("Tebal", "Thickness"), "Thickness");
        assert_eq!(Language::Id.t(TextKey::CaptureArea), "Ambil Area");
        assert_eq!(Language::En.t(TextKey::CaptureArea), "Capture Area");
        assert_eq!(Language::parse("english"), Some(Language::En));
        assert_eq!(Language::parse("id"), Some(Language::Id));
        assert_eq!(Language::parse("fr"), None);
        // Footer jujur mengikuti toggle close_to_tray.
        assert!(
            Language::Id
                .t(TextKey::FooterCloseQuits)
                .contains("sepenuhnya")
        );
    }
}

#[cfg(test)]
mod rc10_config_tests {
    use super::*;
    #[test]
    fn bom_ditoleransi() {
        let config = Config::parse("\u{feff}language = \"en\"\n").unwrap();
        assert_eq!(format!("{:?}", config.language), "En");
    }
    #[test]
    fn fps_negatif_di_clamp_bukan_gagal() {
        let config = Config::parse("[recording]\nfps = -30\n").unwrap();
        assert_eq!(config.recording.fps, 24);
    }
    #[test]
    fn volume_negatif_di_clamp() {
        let config = Config::parse("[recording]\nmicrophone_volume_percent = -5\n").unwrap();
        assert_eq!(config.recording.microphone_volume_percent, 0);
    }
    #[test]
    fn countdown_snap_035() {
        assert_eq!(normalize_countdown(0), 0);
        assert_eq!(normalize_countdown(1), 0);
        assert_eq!(normalize_countdown(2), 3);
        assert_eq!(normalize_countdown(4), 3);
        assert_eq!(normalize_countdown(10), 5);
        let config = Config::parse("[recording]\ncountdown_seconds = 4\n").unwrap();
        assert_eq!(config.recording.countdown_seconds, 3);
    }
    #[test]
    fn tipe_salah_tetap_error() {
        assert!(Config::parse("[recording]\nfps = \"cepat\"\n").is_err());
    }
    #[test]
    fn log_warning_once_hanya_pertama_yang_ditulis() {
        // B14-N1: pesan clamp/parse yang sama tidak berulang 6x.
        let message = format!("config: uji log_warning_once rc11 {}", std::process::id());
        assert!(log_warning_once(&message));
        assert!(!log_warning_once(&message));
        assert!(!log_warning_once(&message));
    }
    #[test]
    fn directory_is_writable_di_cache_per_proses() {
        // B09-N4: panggilan kedua memakai cache, bukan probe
        // tulis-hapus lagi — terbukti dari direktori yang sudah
        // dihapus tetap dilaporkan sesuai hasil probe pertama.
        let dir = std::env::temp_dir().join(format!(
            "luke-capture-writable-cache-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(directory_is_writable(&dir));
        assert!(!dir.join(".luke-capture-write-test").exists());
        fs::remove_dir_all(&dir).unwrap();
        assert!(
            directory_is_writable(&dir),
            "hasil cache harus dipakai, bukan probe ulang"
        );
    }

    fn temp_config_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "luke-capture-config-test-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("config.toml")
    }

    #[test]
    fn utf16_bom_config_decodes() {
        let text = "language = \"en\"\n";
        let mut le = vec![0xFF, 0xFE];
        le.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode_config_bytes(&le).unwrap(), text);
        let mut be = vec![0xFE, 0xFF];
        be.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(decode_config_bytes(&be).unwrap(), text);
        assert!(decode_config_bytes(&[0xFF, 0xFE, 0x61]).is_err());
        assert!(decode_config_bytes(&[0xFF, 0xFE, 0x00, 0xD8]).is_err());
    }

    #[test]
    fn zero_byte_config_is_corrupt_not_default() {
        assert!(Config::parse("").is_err());
        let path = temp_config_path("zero-byte");
        fs::write(&path, b"").unwrap();
        assert!(Config::load_or_report(&path).is_corrupt());
        assert!(Config::default().save(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn bom_unknown_keys_still_warn_and_nested_paths_reported() {
        assert_eq!(
            unknown_config_keys("\u{feff}kunci_asing = 1\n"),
            vec!["kunci_asing".to_string()]
        );
        let keys = unknown_config_keys("[recording.extra]\ndeep = 1\n[asing]\nchild = 2\n");
        assert!(keys.contains(&"recording.extra".to_string()), "{keys:?}");
        assert!(
            keys.contains(&"recording.extra.deep".to_string()),
            "{keys:?}"
        );
        assert!(keys.contains(&"asing.child".to_string()), "{keys:?}");
    }

    #[test]
    fn delay_and_string_values_normalised() {
        let config = Config::parse(
            "delay_seconds = -5\ntray_left_click = \"SNIP\"\n[recording]\npreset = \"sharp\"\n",
        )
        .unwrap();
        assert_eq!(config.delay_seconds, 0);
        assert_eq!(config.tray_left_click, "snip");
        assert_eq!(config.recording.preset, "tajam");
        let config = Config::parse(
            "delay_seconds = 99999\ntray_left_click = \"terbang\"\n[recording]\npreset = \"aneh\"\n",
        )
        .unwrap();
        assert_eq!(config.delay_seconds, 60);
        assert_eq!(config.tray_left_click, "hub");
        assert_eq!(config.recording.preset, "hemat");
    }

    #[test]
    fn language_text_bom_and_single_quotes() {
        assert_eq!(
            language_from_config_text("\u{feff}language = 'en' # english\n"),
            Some(Language::En)
        );
        assert_eq!(
            language_from_config_text("language = \"en\"\n[hotkeys]\nlanguage = \"id\"\n"),
            Some(Language::En)
        );
        assert_eq!(language_from_config_text("[hotkeys]\n"), None);
    }

    #[test]
    fn tr_format_arguments_with_braces_are_not_rescanned() {
        assert_eq!(
            format_template("{} lalu {}", &["{}", "kedua"]),
            "{} lalu kedua"
        );
        assert_eq!(format_template("{} {}", &["satu"]), "satu {}");
    }

    #[test]
    fn backup_reuses_identical_and_never_overwrites() {
        let path = temp_config_path("backup-reuse");
        fs::write(&path, "rusak satu").unwrap();
        let first = backup_config_file(&path).unwrap();
        let second = backup_config_file(&path).unwrap();
        assert_eq!(first, second, "identical backup must be reused");
        fs::write(&path, "rusak dua").unwrap();
        let third = backup_config_file(&path).unwrap();
        assert_ne!(third, first);
        assert_eq!(fs::read_to_string(&first).unwrap(), "rusak satu");
        assert_eq!(fs::read_to_string(&third).unwrap(), "rusak dua");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn save_with_unknown_keys_keeps_a_backup() {
        let path = temp_config_path("unknown-backup");
        fs::write(&path, "language = \"id\"\nkunci_asing = 1 # komentar\n").unwrap();
        Config::default().save(&path).unwrap();
        let backup = config_backup_path(&path);
        assert!(backup.exists(), "pre-save backup must exist");
        assert!(
            fs::read_to_string(&backup).unwrap().contains("kunci_asing"),
            "unknown key must survive in the backup"
        );
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
