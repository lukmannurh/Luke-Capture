use std::io::Write;
use std::path::{Path, PathBuf};

pub const MAX_LOG_BYTES: u64 = 1_000_000;

/// Rotasi log (T2): hapus target `.log.1` lama SEBELUM rename, karena
/// rename di Windows gagal bila tujuan sudah ada — tanpa ini rotasi
/// tidak pernah bekerja dan log membengkak selamanya.
/// Mengembalikan true bila rotasi terjadi.
pub fn rotate_if_needed(path: &Path, max_bytes: u64) -> bool {
    // Interprocess lock: the in-process mutex cannot stop two app
    // processes (Hub + tray + helper) rotating at the same time.
    let _lock = LogFileLock::acquire(path);
    rotate_locked(path, max_bytes)
}

fn rotate_locked(path: &Path, max_bytes: u64) -> bool {
    let oversized = std::fs::metadata(path).is_ok_and(|metadata| metadata.len() > max_bytes);
    if !oversized {
        return false;
    }
    let rotated = path.with_extension("log.1");
    // Never rename over a symlink: remove the link itself first.
    let _ = std::fs::remove_file(&rotated);
    std::fs::rename(path, &rotated).is_ok()
}

/// Best-effort interprocess lock next to the log file. The lock file
/// holds a unique token; it is removed on drop only when the token
/// is still ours, and a lock older than five seconds is treated as
/// stale (its owner crashed) and taken over.
struct LogFileLock {
    path: PathBuf,
    token: String,
}

impl LogFileLock {
    fn acquire(log_path: &Path) -> Option<Self> {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let lock_path = log_path.with_extension("log.lock");
        if let Some(parent) = lock_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let token = format!(
            "{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        for _ in 0..50 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut file) => {
                    let _ = file.write_all(token.as_bytes());
                    return Some(Self {
                        path: lock_path,
                        token,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(&lock_path)
                        .and_then(|metadata| metadata.modified())
                        .ok()
                        .and_then(|modified| modified.elapsed().ok())
                        .is_some_and(|age| age > std::time::Duration::from_secs(5));
                    if stale {
                        let _ = std::fs::remove_file(&lock_path);
                        continue;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => return None,
            }
        }
        // Logging must never block the app: proceed unlocked after
        // the wait rather than dropping the entry.
        None
    }
}

impl Drop for LogFileLock {
    fn drop(&mut self) {
        if std::fs::read_to_string(&self.path).is_ok_and(|token| token == self.token) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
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
        } else if ch == '\t' {
            flat.push(' ');
        } else if ch.is_control()
            || matches!(
                ch,
                '\u{061c}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2060}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{feff}'
            )
        {
            // ESC sequences, bidi overrides and zero-width marks are
            // dropped: a log line must not be able to repaint a
            // terminal or disguise its own text.
            continue;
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
    // Hold the interprocess lock across rotation and append so two
    // processes cannot interleave a rotate with a write.
    let _lock = LogFileLock::acquire(&path);
    // A symlinked log file is replaced, never followed.
    if std::fs::symlink_metadata(&path)
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        let _ = std::fs::remove_file(&path);
    }
    let oversized = std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG_BYTES);
    if oversized && !rotate_locked(&path, MAX_LOG_BYTES) {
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
    fn sanitize_membuang_esc_bidi_dan_kontrol() {
        assert_eq!(
            sanitize_log_message("a\u{1b}[31mmerah\u{1b}[0m"),
            "a[31mmerah[0m"
        );
        assert_eq!(sanitize_log_message("a\u{202e}b\u{061c}c\u{200b}d"), "abcd");
        assert_eq!(sanitize_log_message("a\tb\u{7f}c"), "a bc");
    }
    #[test]
    fn sanitize_potong_tengah_ekor_utuh() {
        let message = format!("{}EKOR", "x".repeat(600));
        let out = sanitize_log_message(&message);
        assert!(out.ends_with("EKOR"));
        assert!(out.chars().count() < 520);
    }
}
