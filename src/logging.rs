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
static LOG_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// RC10: potong tengah (kepala + 80 karakter ekor) agar satu
/// entri selalu satu baris. RC11 S193: segmen yang dipisah
/// \r/\n digabung dengan pemisah " | " (bukan spasi polos)
/// agar batas segmen pesan multi-baris tetap terbaca di log
/// satu baris; \r\n berurutan dihitung satu pemisah.
pub fn sanitize_log_message(message: &str) -> String {
    let mut flat = String::with_capacity(message.len());
    let mut chars = message.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' || ch == '\n' {
            // Telan pasangan \r\n / rentetan newline sebagai satu.
            while matches!(chars.peek(), Some('\r' | '\n')) {
                chars.next();
            }
            if !flat.is_empty() && chars.peek().is_some() {
                flat.push_str(" | ");
            }
        } else {
            flat.push(ch);
        }
    }
    let chars: Vec<char> = flat.chars().collect();
    if chars.len() <= 500 {
        return flat;
    }
    let head: String = chars[..400].iter().collect();
    let tail: String = chars[chars.len() - 80..].iter().collect();
    format!("{head} … {tail}")
}

pub fn log(message: &str) {
    let _guard = LOG_MUTEX
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let path = log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let oversized = std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG_BYTES);
    if oversized && !rotate_if_needed(&path, MAX_LOG_BYTES) {
        // Catat kegagalan rotasi di entri berikutnya (best-effort).
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(
                file,
                "{} rotasi log gagal",
                crate::utils::timestamp_stem("%Y-%m-%d_%H-%M-%S")
            );
        }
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
            sanitize_log_message(message)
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

#[cfg(test)]
mod rc10_log_tests {
    use super::*;
    #[test]
    fn sanitize_newline_jadi_pemisah_segmen() {
        // S193: batas segmen tidak hilang menjadi spasi polos.
        assert_eq!(sanitize_log_message("a\r\nb"), "a | b");
        assert_eq!(sanitize_log_message("a\nb\rc"), "a | b | c");
        assert_eq!(sanitize_log_message("a\n\n\nb"), "a | b");
        assert_eq!(sanitize_log_message("\na\n"), "a");
        assert_eq!(sanitize_log_message("satu baris"), "satu baris");
    }
    #[test]
    fn sanitize_potong_tengah_ekor_utuh() {
        let message = format!("{}EKOR", "x".repeat(600));
        let out = sanitize_log_message(&message);
        assert!(out.ends_with("EKOR"));
        assert!(out.chars().count() < 520);
    }
}
