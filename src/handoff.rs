use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Handoff {
    pub version: u32,
    pub kind: HandoffKind,
    pub media_path: PathBuf,
    pub temporary: bool,
    pub created_unix_seconds: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffKind {
    Screenshot,
    Recording,
}

impl Handoff {
    pub fn new(kind: HandoffKind, media_path: PathBuf, temporary: bool) -> Self {
        Self {
            version: 1,
            kind,
            media_path,
            temporary,
            created_unix_seconds: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or_default(),
        }
    }

    pub fn write(&self, path: &Path) -> Result<(), HandoffError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)?;
        let temp = path.with_extension("toml.tmp");
        fs::write(&temp, text)?;
        fs::rename(temp, path)?;
        Ok(())
    }

    pub fn read(path: &Path) -> Result<Self, HandoffError> {
        let text = fs::read_to_string(path)?;
        Ok(toml::from_str(&text)?)
    }
}

/// Deletes a temporary handoff state file and, when marked temporary, its
/// media file. The editor disarms the guard after taking ownership.
pub struct HandoffCleanup {
    state_path: PathBuf,
    media_path: PathBuf,
    delete_media: bool,
    armed: bool,
}

impl HandoffCleanup {
    pub fn new(state_path: PathBuf, handoff: &Handoff) -> Self {
        Self {
            state_path,
            media_path: handoff.media_path.clone(),
            delete_media: handoff.temporary,
            armed: true,
        }
    }

    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for HandoffCleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let _ = fs::remove_file(&self.state_path);
        if self.delete_media {
            let _ = fs::remove_file(&self.media_path);
        }
    }
}

pub fn temp_handoff_path() -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    std::env::temp_dir()
        .join("LukeCapture")
        .join(format!("handoff-{}-{stamp}.toml", std::process::id()))
}

#[derive(Debug)]
pub enum HandoffError {
    Io(std::io::Error),
    Parse(toml::de::Error),
    Serialize(toml::ser::Error),
}

impl std::fmt::Display for HandoffError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "Serah-terima file gagal: {error}"),
            Self::Parse(error) => write!(f, "State serah-terima tidak valid: {error}"),
            Self::Serialize(error) => write!(f, "State serah-terima tidak dapat ditulis: {error}"),
        }
    }
}

impl std::error::Error for HandoffError {}
impl From<std::io::Error> for HandoffError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
impl From<toml::de::Error> for HandoffError {
    fn from(value: toml::de::Error) -> Self {
        Self::Parse(value)
    }
}
impl From<toml::ser::Error> for HandoffError {
    fn from(value: toml::ser::Error) -> Self {
        Self::Serialize(value)
    }
}
