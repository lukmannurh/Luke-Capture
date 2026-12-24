use std::io::Write;
use std::path::{Path, PathBuf};

pub const MAX_LOG_BYTES: u64 = 1_000_000;

/// Rotasi log (T2): hapus target `.log.1` lama SEBELUM rename, karena
/// rename di Windows gagal bila tujuan sudah ada — tanpa ini rotasi
/// tidak pernah bekerja dan log membengkak selamanya.
/// Mengembalikan true bila rotasi terjadi.
pub fn rotate_if_needed(path: &Path, max_bytes: u64) -> bool {
    let oversized = std::fs::metadata(path).is_ok_and(|metadata| metadata.len() > max_bytes);
    if !oversized {
        return false;
    }
    let rotated = path.with_extension("log.1");
    let _ = std::fs::remove_file(&rotated);
    std::fs::rename(path, &rotated).is_ok()
}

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
    rotate_if_needed(&path, MAX_LOG_BYTES);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_rotation_overwrites_previous_rotated_file() {
        let dir =
            std::env::temp_dir().join(format!("luke-capture-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("luke-capture.log");
        let rotated = dir.join("luke-capture.log.1");
        // Di bawah batas: tidak rotasi.
        std::fs::write(&path, b"kecil").unwrap();
        assert!(!rotate_if_needed(&path, MAX_LOG_BYTES));
        // Lewat batas dengan .1 lama yang sudah ada: .1 ditimpa hasil
        // rotasi terbaru (perilaku yang gagal di Windows tanpa remove).
        std::fs::write(&rotated, b"rotasi lama").unwrap();
        std::fs::write(&path, vec![b'x'; (MAX_LOG_BYTES + 1) as usize]).unwrap();
        assert!(rotate_if_needed(&path, MAX_LOG_BYTES));
        assert!(!path.exists());
        assert_eq!(
            std::fs::metadata(&rotated).unwrap().len(),
            MAX_LOG_BYTES + 1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
