use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Folder hasil default. Default-nya path aktual
    /// (%USERPROFILE%\Pictures\Luke Capture), tidak pernah kosong.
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
    pub filename_pattern: String,
    pub delay_seconds: u32,
    pub include_cursor: bool,
    pub copy_to_clipboard: bool,
    pub open_editor_after_capture: bool,
    pub cleanup_temp_files: bool,
    pub tray_left_click: String,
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
            filename_pattern: "capture-%Y-%m-%d_%H-%M-%S".to_string(),
            delay_seconds: 0,
            include_cursor: false,
            copy_to_clipboard: true,
            open_editor_after_capture: true,
            cleanup_temp_files: true,
            tray_left_click: "hub".to_string(),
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
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path)?;
        Self::parse(&text)
    }

    /// Parse TOML text already read by the caller (preference merging
    /// checks key presence on the same snapshot it parses).
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        Ok(toml::from_str(text)?)
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)?;
        let temp = path.with_extension("toml.tmp");
        fs::write(&temp, text)?;
        fs::rename(temp, path)?;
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
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let portable = dir.join("config.toml");
        if portable.exists() || directory_is_writable(dir) {
            return portable;
        }
    }
    app_data_directory().join("config.toml")
}

pub fn app_data_directory() -> PathBuf {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("LukeCapture");
    }
    std::env::temp_dir().join("LukeCapture")
}

fn default_pictures_directory() -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join("Pictures").join("Luke Capture");
    }
    std::env::temp_dir().join("Luke Capture")
}

fn directory_is_writable(dir: &Path) -> bool {
    let probe = dir.join(".luke-capture-write-test");
    match fs::write(&probe, b"") {
        Ok(()) => {
            let _ = fs::remove_file(probe);
            true
        }
        Err(_) => false,
    }
}

#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error),
    Parse(toml::de::Error),
    Serialize(toml::ser::Error),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "Konfigurasi tidak dapat diakses: {error}"),
            Self::Parse(error) => write!(f, "Konfigurasi TOML tidak valid: {error}"),
            Self::Serialize(error) => write!(f, "Konfigurasi tidak dapat ditulis: {error}"),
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
}
