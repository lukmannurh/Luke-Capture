//! Application process modes. Windows implementation is isolated here so the
//! tray process does not need to initialise egui/OpenGL.
//!
//! Pure policy that must be unit-testable on every target (hotkey table,
//! zoom markers, UI preferences, countdown sequence) lives in this file;
//! the Win32/egui implementation lives in `windows` and `record`.

#[cfg(windows)]
pub mod record;
#[cfg(windows)]
pub mod windows;

/// One global hotkey registration. `id` is the `RegisterHotKey` id,
/// `key` the virtual-key letter, `label` the user-facing combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeySpec {
    pub id: i32,
    pub key: char,
    pub label: &'static str,
}

pub const HOTKEY_REGION: i32 = 1001;
pub const HOTKEY_FULLSCREEN: i32 = 1002;
pub const HOTKEY_RECORD: i32 = 1003;
pub const HOTKEY_PRINT_SCREEN: i32 = 1004;
pub const HOTKEY_ZOOM: i32 = 1005;

/// Single source of truth for Ctrl+Shift hotkeys. RC4 registered
/// HOTKEY_ZOOM/'Z'/"Ctrl+Shift+Z" twice; this table is the only place a
/// combination may be declared, and the tests below pin its uniqueness.
pub const HOTKEYS: &[HotkeySpec] = &[
    HotkeySpec {
        id: HOTKEY_REGION,
        key: 'S',
        label: "Ctrl+Shift+S",
    },
    HotkeySpec {
        id: HOTKEY_FULLSCREEN,
        key: 'F',
        label: "Ctrl+Shift+F",
    },
    HotkeySpec {
        id: HOTKEY_RECORD,
        key: 'R',
        label: "Ctrl+Shift+R",
    },
    HotkeySpec {
        id: HOTKEY_ZOOM,
        key: 'Z',
        label: "Ctrl+Shift+Z",
    },
];

/// A zoom marker recorded while recording: wall-clock milliseconds plus the
/// cursor position at that moment (physical pixels, virtual-screen space).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZoomMarker {
    pub unix_ms: u64,
    pub x: i32,
    pub y: i32,
}

impl ZoomMarker {
    /// One line in the marker exchange file: `<unix_ms> <x> <y>`.
    pub fn to_line(self) -> String {
        format!("{} {} {}", self.unix_ms, self.x, self.y)
    }

    pub fn parse_line(line: &str) -> Option<Self> {
        let mut parts = line.split_whitespace();
        let unix_ms = parts.next()?.parse().ok()?;
        let x = parts
            .next()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let y = parts
            .next()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        Some(Self { unix_ms, x, y })
    }
}

/// Converts markers from every source (tray hotkey file, toolbar button)
/// into recording-relative events: only markers inside
/// `[start_unix_ms, end_unix_ms]` survive, timestamps are sorted and made
/// strictly monotonic (a duplicate millisecond is bumped by 1 ms) so the
/// `.lcmeta.json` sidecar never goes backwards.
pub fn zoom_events_relative(
    markers: &[ZoomMarker],
    start_unix_ms: u64,
    end_unix_ms: u64,
) -> Vec<(u64, i32, i32)> {
    let mut events: Vec<(u64, i32, i32)> = markers
        .iter()
        .filter(|marker| marker.unix_ms >= start_unix_ms && marker.unix_ms <= end_unix_ms)
        .map(|marker| (marker.unix_ms - start_unix_ms, marker.x, marker.y))
        .collect();
    events.sort_by_key(|event| event.0);
    let mut previous: Option<u64> = None;
    for event in &mut events {
        if let Some(prev) = previous
            && event.0 <= prev
        {
            event.0 = prev + 1;
        }
        previous = Some(event.0);
    }
    events
}

/// Countdown numbers shown before recording, e.g. 5 -> [5, 4, 3, 2, 1].
/// Clamped to 0..=10; 0 means no countdown overlay.
pub fn countdown_sequence(seconds: u32) -> Vec<u32> {
    (1..=seconds.min(10)).rev().collect()
}

/// UI preferences mirrored with `config.rs` (RC5): `config.toml` is the
/// primary source for ask-save-location, automatic update check, theme,
/// and last Save-As folder. The small `key=value` file under the app data
/// directory remains only as the legacy fallback for installs whose
/// config predates those fields, plus the first-tray-toast flag which
/// has no config field. The Windows layer merges both on load (config
/// wins per field when the key is present) and syncs both on save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiPrefs {
    /// "Selalu tanya lokasi penyimpanan setiap kali menyimpan" (default ON).
    pub ask_save_location: bool,
    /// Automatic update check toggle (UI only; updater logic is separate).
    pub auto_update_check: bool,
    /// "system" | "light" | "dark".
    pub theme: String,
    /// Last folder chosen in a native Save-As dialog.
    pub last_save_dir: String,
    /// The "tetap aktif di system tray" toast is shown only once.
    pub hub_tray_toast_shown: bool,
    /// RC6: X closes the whole app by default. Only when this is ON does
    /// the lightweight Win32 `--tray` process stay alive for hotkeys.
    /// Mirrored to config.toml `close_to_tray` (primary) like the other
    /// prefs; ui-prefs.txt is the legacy fallback.
    pub close_to_tray: bool,
    /// RC6: screenshots are NOT written to disk by default; they go to
    /// the clipboard / editor (from temp) until the user presses Simpan.
    /// Mirrored to config.toml `auto_save_screenshots`.
    pub auto_save_screenshot: bool,
    /// RC6 UI language: "id" (default) or "en", mirrored to config.toml.
    pub language: String,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            ask_save_location: true,
            auto_update_check: true,
            theme: "system".to_string(),
            last_save_dir: String::new(),
            hub_tray_toast_shown: false,
            close_to_tray: false,
            auto_save_screenshot: false,
            language: "id".to_string(),
        }
    }
}

impl UiPrefs {
    pub fn parse(text: &str) -> Self {
        let mut prefs = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "ask_save_location" => prefs.ask_save_location = value == "true",
                "auto_update_check" => prefs.auto_update_check = value == "true",
                "theme" if matches!(value, "system" | "light" | "dark") => {
                    prefs.theme = value.to_string();
                }
                "last_save_dir" => prefs.last_save_dir = value.to_string(),
                "hub_tray_toast_shown" => prefs.hub_tray_toast_shown = value == "true",
                "close_to_tray" => prefs.close_to_tray = value == "true",
                "auto_save_screenshot" => prefs.auto_save_screenshot = value == "true",
                "language" if matches!(value, "id" | "en") => {
                    prefs.language = value.to_string();
                }
                _ => {}
            }
        }
        prefs
    }

    /// Preferences as stored in `config.toml` (primary source), keeping
    /// only the tray-toast flag from the legacy file.
    pub fn from_config(config: &crate::config::Config, hub_tray_toast_shown: bool) -> Self {
        Self {
            ask_save_location: config.always_ask_save_location,
            auto_update_check: config.check_updates_auto,
            theme: config.theme.as_str().to_string(),
            last_save_dir: config.last_save_folder.clone(),
            hub_tray_toast_shown,
            close_to_tray: config.close_to_tray,
            auto_save_screenshot: config.auto_save_screenshots,
            language: config.language.as_str().to_string(),
        }
    }

    /// Writes the mirrored fields back into `config.toml`'s struct.
    /// An empty last-save folder never erases a recorded config folder.
    pub fn apply_to_config(&self, config: &mut crate::config::Config) {
        config.always_ask_save_location = self.ask_save_location;
        config.check_updates_auto = self.auto_update_check;
        if let Some(theme) = crate::config::ThemeMode::parse(&self.theme) {
            config.theme = theme;
        }
        if !self.last_save_dir.trim().is_empty() {
            config.last_save_folder = self.last_save_dir.clone();
        }
        config.close_to_tray = self.close_to_tray;
        config.auto_save_screenshots = self.auto_save_screenshot;
        if let Some(language) = crate::config::Language::parse(&self.language) {
            config.language = language;
        }
    }

    pub fn serialize(&self) -> String {
        format!(
            "ask_save_location={}\nauto_update_check={}\ntheme={}\nlast_save_dir={}\nhub_tray_toast_shown={}\nclose_to_tray={}\nauto_save_screenshot={}\nlanguage={}\n",
            self.ask_save_location,
            self.auto_update_check,
            self.theme,
            self.last_save_dir,
            self.hub_tray_toast_shown,
            self.close_to_tray,
            self.auto_save_screenshot,
            self.language
        )
    }
}

// ---------------------------------------------------------------------------
// RC6 pure policy: close lifecycle, auto-save, Save-As filters, hotkey
// parsing/conflicts, and the ID/EN string table for the main screens.
// ---------------------------------------------------------------------------

/// What pressing X on the Hub does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// Default: quit everything (Hub, tray, recording).
    QuitAll,
    /// Opt-in only: Hub closes, lightweight tray stays for hotkeys.
    HideToTray,
}

pub fn close_action(close_to_tray: bool) -> CloseAction {
    if close_to_tray {
        CloseAction::HideToTray
    } else {
        CloseAction::QuitAll
    }
}

/// Where a finished screenshot goes. With auto-save OFF (default) nothing
/// is written to the output folder: the editor / Quick Action Bar works
/// from a temp file and only Simpan writes a real file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureFinish {
    EditorFromTemp,
    QuickActionFromTemp,
    SavedThenEditor,
    SavedThenQuickAction,
}

pub fn capture_finish(auto_save_screenshot: bool, open_editor: bool) -> CaptureFinish {
    match (auto_save_screenshot, open_editor) {
        (false, true) => CaptureFinish::EditorFromTemp,
        (false, false) => CaptureFinish::QuickActionFromTemp,
        (true, true) => CaptureFinish::SavedThenEditor,
        (true, false) => CaptureFinish::SavedThenQuickAction,
    }
}

/// Save-As "Save as type" choices for images: three separate, clear
/// entries instead of one vague "Gambar" (RC6 section 5).
pub const IMAGE_SAVE_FILTERS: &[(&str, &str)] = &[
    ("Gambar PNG (*.png)", "*.png"),
    ("Gambar JPEG (*.jpg;*.jpeg)", "*.jpg;*.jpeg"),
    ("Gambar WebP (*.webp)", "*.webp"),
];

pub const IMAGE_SAVE_FILTERS_EN: &[(&str, &str)] = &[
    ("PNG Image (*.png)", "*.png"),
    ("JPEG Image (*.jpg;*.jpeg)", "*.jpg;*.jpeg"),
    ("WebP Image (*.webp)", "*.webp"),
];

/// Filter Save As gambar mengikuti bahasa; selalu 3 pilihan
/// terpisah PNG/JPEG/WebP (master 3.8).
pub fn image_save_filters(language: &str) -> &'static [(&'static str, &'static str)] {
    if crate::config::Language::parse(language) == Some(crate::config::Language::En) {
        IMAGE_SAVE_FILTERS_EN
    } else {
        IMAGE_SAVE_FILTERS
    }
}

/// 1-based filter index for an extension, for the native dialog.
pub fn image_filter_index(extension: &str) -> u32 {
    match extension
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => 2,
        "webp" => 3,
        _ => 1,
    }
}

/// A parsed global hotkey such as `Ctrl+Shift+S`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
    /// Windows virtual-key code.
    pub vk: u32,
    /// Normalised label, e.g. `Ctrl+Shift+S`.
    pub label: String,
}

/// Parses `Ctrl+Shift+S`, `Alt+F9`, `PrintScreen`, `F9`, `Pause`,
/// `Numpad1`, ... Returns `None` for anything unrecognised so
/// Settings can reject it instead of silently registering nothing
/// (T3). RC8: tombol khusus tunggal (F1-F12, PrintScreen, Pause,
/// Numpad) sah tanpa modifier. Huruf/angka tunggal biasa juga
/// ter-parse (pengguna dapat mengonfirmasinya di Pengaturan
/// sesudah peringatan membajak ketikan; lihat
/// [`hotkey_capture_verdict`]), tetapi tidak pernah menjadi
/// default.
pub fn parse_hotkey(text: &str) -> Option<ParsedHotkey> {
    let mut ctrl = false;
    let mut shift = false;
    let mut alt = false;
    let mut win = false;
    let mut key: Option<(u32, String)> = None;
    for part in text.split('+') {
        let part = part.trim();
        if part.is_empty() {
            return None;
        }
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "shift" => shift = true,
            "alt" => alt = true,
            "win" | "windows" | "meta" | "super" => win = true,
            _ => {
                if key.is_some() {
                    return None;
                }
                key = Some(parse_hotkey_key(part)?);
            }
        }
    }
    let (vk, key_label) = key?;
    let mut label = String::new();
    if ctrl {
        label.push_str("Ctrl+");
    }
    if alt {
        label.push_str("Alt+");
    }
    if shift {
        label.push_str("Shift+");
    }
    if win {
        label.push_str("Win+");
    }
    label.push_str(&key_label);
    Some(ParsedHotkey {
        ctrl,
        shift,
        alt,
        win,
        vk,
        label,
    })
}

fn parse_hotkey_key(part: &str) -> Option<(u32, String)> {
    let upper = part.to_ascii_uppercase();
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
        return Some((0x70 + n - 1, upper)); // VK_F1..
    }
    let (vk, label) = match upper.as_str() {
        "PRINTSCREEN" | "PRINT SCREEN" | "PRTSC" | "SNAPSHOT" => (0x2C, "PrintScreen"),
        "SPACE" => (0x20, "Space"),
        "TAB" => (0x09, "Tab"),
        "ESC" | "ESCAPE" => (0x1B, "Esc"),
        "ENTER" | "RETURN" => (0x0D, "Enter"),
        "HOME" => (0x24, "Home"),
        "END" => (0x23, "End"),
        "PAGEUP" | "PGUP" => (0x21, "PageUp"),
        "PAGEDOWN" | "PGDN" => (0x22, "PageDown"),
        "INSERT" | "INS" => (0x2D, "Insert"),
        "DELETE" | "DEL" => (0x2E, "Delete"),
        "LEFT" => (0x25, "Left"),
        "UP" => (0x26, "Up"),
        "RIGHT" => (0x27, "Right"),
        "DOWN" => (0x28, "Down"),
        "PAUSE" => (0x13, "Pause"),
        "NUMPAD0" => (0x60, "Numpad0"),
        "NUMPAD1" => (0x61, "Numpad1"),
        "NUMPAD2" => (0x62, "Numpad2"),
        "NUMPAD3" => (0x63, "Numpad3"),
        "NUMPAD4" => (0x64, "Numpad4"),
        "NUMPAD5" => (0x65, "Numpad5"),
        "NUMPAD6" => (0x66, "Numpad6"),
        "NUMPAD7" => (0x67, "Numpad7"),
        "NUMPAD8" => (0x68, "Numpad8"),
        "NUMPAD9" => (0x69, "Numpad9"),
        "NUMPADMULTIPLY" => (0x6A, "NumpadMultiply"),
        "NUMPADADD" => (0x6B, "NumpadAdd"),
        "NUMPADSUBTRACT" => (0x6D, "NumpadSubtract"),
        "NUMPADDECIMAL" => (0x6E, "NumpadDecimal"),
        "NUMPADDIVIDE" => (0x6F, "NumpadDivide"),
        _ => return None,
    };
    Some((vk, label.to_string()))
}

/// Tombol khusus yang aman berdiri sendiri tanpa modifier:
/// F1-F12, PrintScreen, Pause, dan tombol Numpad. Huruf/angka
/// biasa, Space, Tab, Enter, dan panah TIDAK termasuk: mereka
/// membajak ketikan/navigasi di aplikasi lain.
pub fn is_special_single_key(vk: u32) -> bool {
    // VK_F1..VK_F12, VK_SNAPSHOT, VK_PAUSE, VK_NUMPAD0..VK_DIVIDE
    (0x70..=0x7B).contains(&vk) || vk == 0x2C || vk == 0x13 || (0x60..=0x6F).contains(&vk)
}

/// Putusan key-capture Pengaturan (RC8) untuk satu kombinasi yang
/// baru ditekan pengguna.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyCaptureVerdict {
    /// Kombinasi modifier apa pun, atau tombol khusus tunggal:
    /// langsung dapat dipakai.
    Accepted(String),
    /// Huruf/angka/tombol ketik tunggal tanpa modifier: hanya
    /// dipakai bila pengguna mengonfirmasi peringatan.
    NeedsPlainKeyConfirmation(String),
    /// Tidak dikenal / belum ada tombol utama.
    Rejected,
}

/// Nilai hasil key-capture: `key_label` adalah label tombol utama
/// (mis. "S", "F9", "PrintScreen", "Numpad1").
pub fn hotkey_capture_verdict(
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
    key_label: &str,
) -> HotkeyCaptureVerdict {
    let mut text = String::new();
    if ctrl {
        text.push_str("Ctrl+");
    }
    if alt {
        text.push_str("Alt+");
    }
    if shift {
        text.push_str("Shift+");
    }
    if win {
        text.push_str("Win+");
    }
    text.push_str(key_label);
    let Some(parsed) = parse_hotkey(&text) else {
        return HotkeyCaptureVerdict::Rejected;
    };
    if ctrl || alt || shift || win || is_special_single_key(parsed.vk) {
        HotkeyCaptureVerdict::Accepted(parsed.label)
    } else {
        HotkeyCaptureVerdict::NeedsPlainKeyConfirmation(parsed.label)
    }
}

/// Human-readable problems for a set of named hotkeys: unparseable
/// entries and duplicates. Empty result = safe to save/register.
/// RC8: penanda zoom Ctrl+Shift+Z tidak lagi didaftarkan (tombol
/// Zoom disembunyikan sampai live zoom nyata ada), jadi kombinasi
/// itu bebas dipakai pengguna.
pub fn hotkey_problems(named: &[(&str, &str)]) -> Vec<String> {
    hotkey_problems_lang(named, "id")
}

pub fn hotkey_problems_lang(named: &[(&str, &str)], language: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen: Vec<(String, String)> = Vec::new();
    for (name, text) in named {
        match parse_hotkey(text) {
            None => problems.push(format!(
                "{name}: \"{text}\" {}",
                pick(language, "tidak dikenal", "unknown")
            )),
            Some(parsed) => {
                if let Some((other, _)) = seen.iter().find(|(_, label)| *label == parsed.label) {
                    problems.push(format!(
                        "{name} ({}) {} {other}",
                        parsed.label,
                        pick(language, "bentrok dengan", "conflicts with")
                    ));
                } else {
                    seen.push((name.to_string(), parsed.label));
                }
            }
        }
    }
    problems
}

/// ID/EN lookup for the main screens. Single source of truth is
/// `config::translate` (exhaustive `TextKey` table); this maps the
/// stable string keys used by the egui screens onto it, so the two
/// tables can never drift apart again. Unknown keys return the key
/// itself so a missing translation is visible instead of blank.
pub fn text<'a>(language: &str, key: &'a str) -> &'a str {
    use crate::config::TextKey::*;
    let text_key = match key {
        "tagline" => Tagline,
        "capture_area" => CaptureArea,
        "fullscreen" => Fullscreen,
        "record_screen" => RecordScreen,
        "open_editor" => OpenEditor,
        "pin" => Pin,
        "output_folder" => OutputFolder,
        "settings" => Settings,
        "check_update" => CheckUpdate,
        "checking_update" => CheckingUpdate,
        "quit" => Quit,
        "back" => Back,
        "main_menu" => MainMenu,
        "close_quits" => FooterCloseQuits,
        "close_to_tray_note" => FooterCloseToTray,
        "start_record" => StartRecording,
        "record_area" => RecordArea,
        "area" => Area,
        "window" => Window,
        "quality_preset" => QualityPreset,
        "audio" => Audio,
        "microphone" => Microphone,
        "system_audio" => SystemAudio,
        "countdown" => Countdown,
        "storage" => Storage,
        "ask_location" => AskLocation,
        "auto_save" => AutoSaveShort,
        "save_settings" => SaveSettings,
        "language" => LanguageLabel,
        "copy" => Copy,
        "save" => Save,
        "save_as" => SaveAs,
        "version" => VersionLabel,
        "up_to_date" => UpToDate,
        "update_available" => UpdateAvailable,
        "no_stable_release" => NoStableRelease,
        "copied" => Copied,
        "ready" => Ready,
        "saved" => Saved,
        "thickness" => Thickness,
        "undo" => Undo,
        "redo" => Redo,
        "close" => Close,
        "cancel" => Cancel,
        "pause" => Pause,
        "resume" => Resume,
        "stop" => Stop,
        "discard" => Discard,
        "play" => PlayVideo,
        "open_folder" => OpenFolder,
        "edit" => Edit,
        "drag_select" => DragToSelectArea,
        "recording" => Recording,
        "open_image" => OpenImage,
        "choose_folder" => ChooseFolder,
        "screenshot_done" => ScreenshotDone,
        "recording_done" => RecordingDone,
        "export_video_as" => ExportVideoAs,
        "save_recording_as" => SaveRecordingAs,
        "save_screenshot_as" => SaveScreenshotAs,
        _ => return key,
    };
    let language = crate::config::Language::parse(language).unwrap_or_default();
    crate::config::translate(language, text_key)
}

/// Keputusan jalur simpan akhir layar Review pasca-Stop (RC7
/// Tahap 2, master 3.2 + 3.8). Rekaman berada di temp sampai
/// pengguna memutuskan; tidak ada simpan permanen otomatis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewSaveDecision {
    /// Buka native Save As; batal = tetap di Review, bukan
    /// diam-diam simpan ke lokasi default.
    AskLocation,
    /// Simpan langsung ke path default (opsi selalu-tanya OFF).
    SaveToDefault,
}

/// Tombol "Simpan" di Review menghormati opsi "Selalu tanya lokasi
/// penyimpanan" (default ON): ON -> native Save As, OFF -> langsung
/// ke folder hasil. Tombol "Simpan Sebagai..." selalu AskLocation.
pub fn review_save_decision(ask_save_location: bool) -> ReviewSaveDecision {
    if ask_save_location {
        ReviewSaveDecision::AskLocation
    } else {
        ReviewSaveDecision::SaveToDefault
    }
}

/// Durasi umpan balik "✓ Tersalin!" (RC7 Tahap 3, master 3.3):
/// 1,8 detik, di tengah rentang 1,5-2 detik yang diminta.
pub const COPIED_FEEDBACK_MS: u64 = 1_800;

/// Label tombol saat umpan balik salin aktif.
pub const COPIED_LABEL: &str = "✓ Tersalin!";

/// Label "✓ Tersalin!"/"✓ Copied!" mengikuti bahasa antarmuka
/// (RC7 Tahap 4). `COPIED_LABEL` tetap untuk jalur ID lama.
pub fn copied_label(language: &str) -> &'static str {
    text(language, "copied")
}

/// Pintasan `config::pick` untuk layar egui/Win32 (master 1.3).
pub fn pick(language: &str, id: &'static str, en: &'static str) -> &'static str {
    crate::config::pick(language, id, en)
}

/// Mesin state umpan balik tombol Salin, murni dan dapat diuji:
/// diam -> aktif (salin berhasil) -> diam lagi setelah
/// [`COPIED_FEEDBACK_MS`]. Salin ulang saat aktif memperpanjang
/// tenggat dari klik terakhir; kegagalan salin membersihkan state
/// agar label hijau tidak pernah tampil untuk salinan yang gagal.
/// Waktu memakai milidetik monoton dari pemanggil (egui `input.time`
/// atau `unix_ms_now`), bukan jam dinding di dalam state ini.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CopiedFeedback {
    active_until_ms: Option<u64>,
}

impl CopiedFeedback {
    pub const fn new() -> Self {
        Self {
            active_until_ms: None,
        }
    }

    /// Salin berhasil pada `now_ms`: label hijau tampil sampai
    /// `now_ms + COPIED_FEEDBACK_MS` (eksklusif).
    pub fn trigger(&mut self, now_ms: u64) {
        self.active_until_ms = Some(now_ms.saturating_add(COPIED_FEEDBACK_MS));
    }

    /// Salin gagal: tidak ada umpan balik hijau.
    pub fn clear(&mut self) {
        self.active_until_ms = None;
    }

    pub fn is_active(&self, now_ms: u64) -> bool {
        self.active_until_ms.is_some_and(|until| now_ms < until)
    }

    /// Sisa tampil dalam milidetik (0 bila tidak aktif); pemanggil
    /// memakainya untuk menjadwalkan repaint tepat saat label
    /// kembali normal.
    pub fn remaining_ms(&self, now_ms: u64) -> u64 {
        self.active_until_ms
            .map(|until| until.saturating_sub(now_ms))
            .unwrap_or(0)
    }

    /// Label yang harus digambar tombol pada `now_ms`.
    pub fn label<'a>(&self, now_ms: u64, normal: &'a str) -> &'a str {
        self.label_lang(now_ms, normal, "id")
    }

    /// Varian mengikuti bahasa antarmuka (master 1.3).
    pub fn label_lang<'a>(&self, now_ms: u64, normal: &'a str, language: &str) -> &'a str {
        if self.is_active(now_ms) {
            copied_label(language)
        } else {
            normal
        }
    }
}

/// Lebar konten terpusat untuk jendela yang di-maximize/fullscreen
/// (RC7 Tahap 3, master 3.1): konten tidak pernah lebih lebar dari
/// `max_width` sehingga tombol tidak melar memenuhi layar 1366/1920,
/// dan tidak pernah negatif/melebihi ruang yang tersedia.
pub fn centered_content_width(available: f32, max_width: f32) -> f32 {
    available.max(0.0).min(max_width.max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn hotkey_ids_are_unique() {
        let mut seen = HashSet::new();
        for hotkey in HOTKEYS {
            assert!(seen.insert(hotkey.id), "duplicate hotkey id {}", hotkey.id);
        }
        assert!(seen.insert(HOTKEY_PRINT_SCREEN));
    }

    #[test]
    fn hotkey_combinations_are_unique() {
        let mut keys = HashSet::new();
        let mut labels = HashSet::new();
        for hotkey in HOTKEYS {
            assert!(
                keys.insert(hotkey.key),
                "duplicate hotkey key {}",
                hotkey.key
            );
            assert!(
                labels.insert(hotkey.label),
                "duplicate hotkey label {}",
                hotkey.label
            );
            assert_eq!(hotkey.label, format!("Ctrl+Shift+{}", hotkey.key));
        }
        // The RC4 duplication must not come back.
        assert_eq!(HOTKEYS.iter().filter(|h| h.id == HOTKEY_ZOOM).count(), 1);
        assert_eq!(HOTKEYS.iter().filter(|h| h.key == 'Z').count(), 1);
    }

    #[test]
    fn zoom_events_are_relative_sorted_and_monotonic() {
        let markers = [
            ZoomMarker {
                unix_ms: 1_500,
                x: 10,
                y: 20,
            },
            ZoomMarker {
                unix_ms: 500,
                x: 0,
                y: 0,
            },
            ZoomMarker {
                unix_ms: 1_500,
                x: 11,
                y: 21,
            },
            ZoomMarker {
                unix_ms: 9_999,
                x: 0,
                y: 0,
            },
            ZoomMarker {
                unix_ms: 1_200,
                x: 5,
                y: 6,
            },
        ];
        let events = zoom_events_relative(&markers, 1_000, 2_000);
        assert_eq!(events, vec![(200, 5, 6), (500, 10, 20), (501, 11, 21)]);
    }

    #[test]
    fn zoom_marker_line_round_trips() {
        let marker = ZoomMarker {
            unix_ms: 123_456,
            x: -7,
            y: 42,
        };
        assert_eq!(ZoomMarker::parse_line(&marker.to_line()), Some(marker));
        assert_eq!(ZoomMarker::parse_line("bukan angka"), None);
    }

    #[test]
    fn countdown_counts_down_from_five() {
        assert_eq!(countdown_sequence(5), vec![5, 4, 3, 2, 1]);
        assert_eq!(countdown_sequence(0), Vec::<u32>::new());
        assert_eq!(countdown_sequence(99).len(), 10);
    }

    #[test]
    fn ui_prefs_default_ask_save_on_and_round_trip() {
        let prefs = UiPrefs::default();
        assert!(prefs.ask_save_location);
        let parsed = UiPrefs::parse(&prefs.serialize());
        assert_eq!(parsed, prefs);
        let changed = UiPrefs::parse("ask_save_location=false\ntheme=dark\nasing=1\n");
        assert!(!changed.ask_save_location);
        assert_eq!(changed.theme, "dark");
        assert!(changed.auto_update_check);
    }

    #[test]
    fn ui_prefs_and_config_sync_both_ways() {
        let mut config = crate::config::Config {
            always_ask_save_location: false,
            check_updates_auto: false,
            theme: crate::config::ThemeMode::Dark,
            last_save_folder: "D:/Hasil".to_string(),
            ..crate::config::Config::default()
        };
        let prefs = UiPrefs::from_config(&config, true);
        assert!(!prefs.ask_save_location);
        assert!(!prefs.auto_update_check);
        assert_eq!(prefs.theme, "dark");
        assert_eq!(prefs.last_save_dir, "D:/Hasil");
        assert!(prefs.hub_tray_toast_shown);

        // Balik: preferensi UI menimpa field config yang sama, dan folder
        // kosong tidak menghapus folder config yang sudah tercatat.
        let edited = UiPrefs {
            ask_save_location: true,
            auto_update_check: true,
            theme: "light".to_string(),
            last_save_dir: String::new(),
            hub_tray_toast_shown: false,
            ..UiPrefs::default()
        };
        edited.apply_to_config(&mut config);
        assert!(config.always_ask_save_location);
        assert!(config.check_updates_auto);
        assert_eq!(config.theme, crate::config::ThemeMode::Light);
        assert_eq!(config.last_save_folder, "D:/Hasil");
    }

    #[test]
    fn rc6_defaults_close_total_no_auto_save_indonesian() {
        let prefs = UiPrefs::default();
        assert!(!prefs.close_to_tray, "default X = keluar total");
        assert!(!prefs.auto_save_screenshot, "default tanpa auto-save");
        assert_eq!(prefs.language, "id");
        assert_eq!(close_action(prefs.close_to_tray), CloseAction::QuitAll);
        assert_eq!(close_action(true), CloseAction::HideToTray);
        // Round-trip through ui-prefs.txt format.
        let parsed = UiPrefs::parse(&prefs.serialize());
        assert_eq!(parsed, prefs);
        let changed =
            UiPrefs::parse("close_to_tray=true\nauto_save_screenshot=true\nlanguage=en\n");
        assert!(changed.close_to_tray && changed.auto_save_screenshot);
        assert_eq!(changed.language, "en");
        // Garbage language falls back to Indonesian, never blank UI.
        assert_eq!(UiPrefs::parse("language=xx\n").language, "id");
    }

    #[test]
    fn capture_finish_without_auto_save_never_writes_output() {
        assert_eq!(capture_finish(false, true), CaptureFinish::EditorFromTemp);
        assert_eq!(
            capture_finish(false, false),
            CaptureFinish::QuickActionFromTemp
        );
        assert_eq!(capture_finish(true, true), CaptureFinish::SavedThenEditor);
        assert_eq!(
            capture_finish(true, false),
            CaptureFinish::SavedThenQuickAction
        );
    }

    #[test]
    fn save_as_filters_are_three_separate_choices() {
        assert_eq!(IMAGE_SAVE_FILTERS.len(), 3);
        assert_eq!(IMAGE_SAVE_FILTERS[0].0, "Gambar PNG (*.png)");
        assert_eq!(IMAGE_SAVE_FILTERS[1].0, "Gambar JPEG (*.jpg;*.jpeg)");
        assert_eq!(IMAGE_SAVE_FILTERS[2].0, "Gambar WebP (*.webp)");
        assert_eq!(image_filter_index("png"), 1);
        assert_eq!(image_filter_index(".jpg"), 2);
        assert_eq!(image_filter_index("jpeg"), 2);
        assert_eq!(image_filter_index("webp"), 3);
        assert_eq!(image_save_filters("en").len(), 3);
        assert_eq!(image_save_filters("en")[0].0, "PNG Image (*.png)");
        assert_eq!(image_save_filters("id"), IMAGE_SAVE_FILTERS);
    }

    #[test]
    fn hotkey_parser_and_conflict_detection() {
        let parsed = parse_hotkey("Ctrl+Shift+S").unwrap();
        assert!(parsed.ctrl && parsed.shift && !parsed.alt);
        assert_eq!(parsed.vk, 'S' as u32);
        assert_eq!(parsed.label, "Ctrl+Shift+S");
        assert_eq!(parse_hotkey("alt+f9").unwrap().label, "Alt+F9");
        assert_eq!(parse_hotkey("PrintScreen").unwrap().vk, 0x2C);
        // Bare typing keys and junk are rejected.
        // RC8: huruf tunggal ter-parse (konfirmasi di UI), tombol
        // khusus tunggal sah tanpa modifier.
        assert_eq!(parse_hotkey("S").unwrap().label, "S");
        assert_eq!(parse_hotkey("F9").unwrap().vk, 0x78);
        assert_eq!(parse_hotkey("Pause").unwrap().vk, 0x13);
        assert_eq!(parse_hotkey("Numpad1").unwrap().vk, 0x61);
        assert!(parse_hotkey("Ctrl+").is_none());
        assert!(parse_hotkey("Ctrl+Banana").is_none());
        assert!(parse_hotkey("Ctrl+S+F").is_none());
        let ok = hotkey_problems(&[
            ("Area", "Ctrl+Shift+S"),
            ("Layar penuh", "Ctrl+Shift+F"),
            ("Rekam", "Ctrl+Shift+R"),
        ]);
        assert!(ok.is_empty(), "{ok:?}");
        let dup = hotkey_problems(&[("Area", "Ctrl+Shift+S"), ("Rekam", "shift+ctrl+s")]);
        assert_eq!(dup.len(), 1);
        // RC8: Ctrl+Shift+Z bebas (penanda zoom tidak didaftarkan).
        assert!(hotkey_problems(&[("Area", "Ctrl+Shift+Z")]).is_empty());
        assert_eq!(
            hotkey_capture_verdict(true, false, true, false, "S"),
            HotkeyCaptureVerdict::Accepted("Ctrl+Shift+S".to_string())
        );
        assert_eq!(
            hotkey_capture_verdict(false, false, false, false, "F9"),
            HotkeyCaptureVerdict::Accepted("F9".to_string())
        );
        assert_eq!(
            hotkey_capture_verdict(false, false, false, false, "PrintScreen"),
            HotkeyCaptureVerdict::Accepted("PrintScreen".to_string())
        );
        assert_eq!(
            hotkey_capture_verdict(false, false, false, false, "Numpad1"),
            HotkeyCaptureVerdict::Accepted("Numpad1".to_string())
        );
        assert_eq!(
            hotkey_capture_verdict(false, false, false, true, "R"),
            HotkeyCaptureVerdict::Accepted("Win+R".to_string())
        );
        assert_eq!(
            hotkey_capture_verdict(false, false, false, false, "R"),
            HotkeyCaptureVerdict::NeedsPlainKeyConfirmation("R".to_string())
        );
        assert_eq!(
            hotkey_capture_verdict(false, false, false, false, "5"),
            HotkeyCaptureVerdict::NeedsPlainKeyConfirmation("5".to_string())
        );
        assert_eq!(
            hotkey_capture_verdict(true, false, false, false, "Banana"),
            HotkeyCaptureVerdict::Rejected
        );
        let junk = hotkey_problems(&[("Area", "Ctrl+Banana")]);
        assert_eq!(junk.len(), 1);
    }

    #[test]
    fn id_en_table_is_complete() {
        // Every string key the screens use resolves in both languages
        // through the single config::translate table.
        for key in [
            "tagline",
            "capture_area",
            "fullscreen",
            "record_screen",
            "open_editor",
            "pin",
            "output_folder",
            "settings",
            "check_update",
            "checking_update",
            "quit",
            "back",
            "main_menu",
            "close_quits",
            "close_to_tray_note",
            "start_record",
            "record_area",
            "area",
            "window",
            "quality_preset",
            "audio",
            "microphone",
            "system_audio",
            "countdown",
            "storage",
            "ask_location",
            "auto_save",
            "save_settings",
            "language",
            "copy",
            "save",
            "save_as",
            "version",
            "up_to_date",
            "update_available",
            "no_stable_release",
            "copied",
            "ready",
            "saved",
            "thickness",
            "undo",
            "redo",
            "close",
            "cancel",
            "pause",
            "resume",
            "stop",
            "discard",
            "play",
            "open_folder",
            "edit",
            "drag_select",
            "recording",
            "open_image",
            "choose_folder",
            "screenshot_done",
            "recording_done",
            "export_video_as",
            "save_recording_as",
            "save_screenshot_as",
        ] {
            assert_ne!(text("id", key), key, "ID belum diterjemahkan: {key}");
            assert_ne!(text("en", key), key, "EN belum diterjemahkan: {key}");
            assert!(!text("id", key).trim().is_empty());
            assert!(!text("en", key).trim().is_empty());
        }
        assert_eq!(text("en", "capture_area"), "Capture Area");
        assert_eq!(text("en", "up_to_date"), "Already up to date");
        assert_eq!(copied_label("en"), "✓ Copied!");
        assert_eq!(pick("en", "Tebal", "Thickness"), "Thickness");
        assert_eq!(text("id", "kunci-asing"), "kunci-asing");
    }

    #[test]
    fn review_save_honours_ask_location_default_on() {
        // Default ON: Simpan membuka native Save As.
        assert_eq!(review_save_decision(true), ReviewSaveDecision::AskLocation);
        // OFF eksplisit: Simpan langsung ke folder hasil.
        assert_eq!(
            review_save_decision(false),
            ReviewSaveDecision::SaveToDefault
        );
        // Default preferensi memang ON.
        assert!(UiPrefs::default().ask_save_location);
    }

    #[test]
    fn copied_feedback_transitions_idle_active_idle() {
        let mut feedback = CopiedFeedback::new();
        // Diam: label normal, tidak aktif di waktu berapa pun.
        assert!(!feedback.is_active(0));
        assert!(!feedback.is_active(10_000));
        assert_eq!(feedback.label(10_000, "Salin"), "Salin");
        assert_eq!(feedback.remaining_ms(10_000), 0);

        // Salin berhasil pada t=1000: hijau 1,8 detik.
        feedback.trigger(1_000);
        assert!(feedback.is_active(1_000));
        assert!(feedback.is_active(1_000 + COPIED_FEEDBACK_MS - 1));
        assert_eq!(feedback.label(1_500, "Salin"), "✓ Tersalin!");
        assert_eq!(feedback.remaining_ms(1_500), COPIED_FEEDBACK_MS - 500);

        // Tepat di tenggat: kembali normal (eksklusif).
        assert!(!feedback.is_active(1_000 + COPIED_FEEDBACK_MS));
        assert_eq!(feedback.label(1_000 + COPIED_FEEDBACK_MS, "Salin"), "Salin");
        assert_eq!(feedback.remaining_ms(1_000 + COPIED_FEEDBACK_MS), 0);
    }

    #[test]
    fn copied_feedback_retrigger_extends_and_failure_clears() {
        let mut feedback = CopiedFeedback::new();
        feedback.trigger(0);
        // Klik ulang saat masih hijau: tenggat dari klik terakhir.
        feedback.trigger(1_500);
        assert!(feedback.is_active(1_500 + COPIED_FEEDBACK_MS - 1));
        assert!(!feedback.is_active(1_500 + COPIED_FEEDBACK_MS));

        // Kegagalan salin tidak boleh menyisakan label hijau.
        feedback.trigger(5_000);
        feedback.clear();
        assert!(!feedback.is_active(5_100));
        assert_eq!(feedback.label(5_100, "Salin Path"), "Salin Path");
    }

    #[test]
    fn centered_content_width_caps_at_max_and_available() {
        // Layar maximize 1366/1920: konten berhenti di max-width.
        assert_eq!(centered_content_width(1366.0, 860.0), 860.0);
        assert_eq!(centered_content_width(1920.0, 640.0), 640.0);
        // Jendela kecil: pakai semua ruang yang ada.
        assert_eq!(centered_content_width(488.0, 640.0), 488.0);
        // Input degenerate tidak menghasilkan lebar negatif.
        assert_eq!(centered_content_width(-10.0, 640.0), 0.0);
        assert_eq!(centered_content_width(800.0, 0.0), 0.0);
    }
}
