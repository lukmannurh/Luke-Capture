use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub output_directory: String,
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
        Self {
            output_directory: String::new(),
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
        Ok(toml::from_str(&text)?)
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
            default_pictures_directory()
        } else {
            PathBuf::from(&self.output_directory)
        }
    }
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
    fn default_config_round_trips() {
        let config = Config::default();
        let text = toml::to_string_pretty(&config).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.hotkeys.screenshot_region, "Ctrl+Shift+S");
        assert_eq!(parsed.image_format, ImageFormat::Png);
    }
}
