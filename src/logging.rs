use std::io::Write;
use std::path::PathBuf;

pub fn log_path() -> PathBuf {
    crate::config::app_data_directory()
        .join("logs")
        .join("luke-capture.log")
}

/// Local rotating log. Callers must never pass screen contents, clipboard
/// text, credentials, or other sensitive data.
pub fn log(message: &str) {
    let path = log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() > 1_000_000) {
        let _ = std::fs::rename(&path, path.with_extension("log.1"));
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(
            file,
            "{} {}",
            crate::utils::timestamp_stem("%Y-%m-%d_%H-%M-%S"),
            message.chars().take(500).collect::<String>()
        );
    }
}
