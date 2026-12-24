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
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            ask_save_location: true,
            auto_update_check: true,
            theme: "system".to_string(),
            last_save_dir: String::new(),
            hub_tray_toast_shown: false,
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
    }

    pub fn serialize(&self) -> String {
        format!(
            "ask_save_location={}\nauto_update_check={}\ntheme={}\nlast_save_dir={}\nhub_tray_toast_shown={}\n",
            self.ask_save_location,
            self.auto_update_check,
            self.theme,
            self.last_save_dir,
            self.hub_tray_toast_shown
        )
    }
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
        };
        edited.apply_to_config(&mut config);
        assert!(config.always_ask_save_location);
        assert!(config.check_updates_auto);
        assert_eq!(config.theme, crate::config::ThemeMode::Light);
        assert_eq!(config.last_save_folder, "D:/Hasil");
    }
}
