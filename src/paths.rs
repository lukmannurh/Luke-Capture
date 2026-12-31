use std::path::{Path, PathBuf};

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$", "COM0", "COM1", "COM2", "COM3",
    "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4",
    "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Panjang dalam unit UTF-16 — satuan yang dipakai Windows
/// (MAX_PATH) untuk batas path, bukan jumlah `char` Unicode.
/// 100 emoji = 100 char tetapi 200 unit UTF-16 (S144).
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Karakter bidi override/isolate (S144): dapat menyamarkan
/// ekstensi berkas asli di Explorer (mis. `foto\u{202E}gpj.exe`
/// tampil seperti `fotoexe.jpg`), jadi selalu disaring.
fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

pub fn sanitize_file_stem(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if is_bidi_control(ch) {
            // Dibuang, bukan diganti '_': tidak ada sisa penanda
            // arah yang dapat membalik tampilan nama berkas.
            continue;
        }
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim().trim_end_matches(['.', ' ']).to_string();
    let candidate = if trimmed.is_empty() {
        "capture".to_string()
    } else {
        trimmed
    };
    // Superscript digits are device-name aliases on Windows
    // (COM\u{b9} opens COM1), so normalise them before the check.
    let stem = candidate
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(['.', ' '])
        .replace('\u{b9}', "1")
        .replace('\u{b2}', "2")
        .replace('\u{b3}', "3")
        .to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        format!("_{candidate}")
    } else {
        candidate
    }
}

pub fn unique_output_path(directory: &Path, stem: &str, extension: &str) -> PathBuf {
    let safe_ext = extension.trim_start_matches('.').to_ascii_lowercase();
    // R3+S144: stem (mis. dari judul jendela panjang) dipotong agar
    // path penuh tetap di bawah batas aman MAX_PATH dalam unit
    // UTF-16, termasuk reservasi sufiks unik terpanjang "-9999"
    // (5 unit) + titik ekstensi.
    let fixed = utf16_len(&directory.to_string_lossy()) + 1 + 5 + 1 + utf16_len(&safe_ext);
    let budget = MAX_SAFE_PATH_CHARS.saturating_sub(fixed).max(8);
    let safe_stem = truncate_title_for_filename(stem, budget);
    let first = directory.join(format!("{safe_stem}.{safe_ext}"));
    if !first.exists() {
        return first;
    }
    for index in 2..10_000 {
        let candidate = directory.join(format!("{safe_stem}-{index}.{safe_ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    // Overflow candidates are checked too: the first free name wins,
    // never a name that already exists.
    for index in 1..1_000 {
        let candidate = if index == 1 {
            directory.join(format!("{safe_stem}-overflow.{safe_ext}"))
        } else {
            directory.join(format!("{safe_stem}-overflow-{index}.{safe_ext}"))
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    directory.join(format!(
        "{safe_stem}-overflow-{}-{}.{safe_ext}",
        std::process::id(),
        crate::utils::timestamp_stem("%Y%m%d-%H%M%S")
    ))
}

/// Reserve a unique output path by creating the empty file with
/// create_new. Unlike `unique_output_path` (advisory, check-then-use
/// has a TOCTOU window), the returned path is owned by the caller;
/// write to it or remove it. Returns None when the directory is not
/// writable or every candidate is taken.
pub fn reserve_unique_output_path(
    directory: &Path,
    stem: &str,
    extension: &str,
) -> Option<PathBuf> {
    for _ in 0..100 {
        let candidate = unique_output_path(directory, stem, extension);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                drop(file);
                return Some(candidate);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

pub fn is_path_inside(parent: &Path, child: &Path) -> bool {
    let parent = normalize_components(parent);
    let child = normalize_components(child);
    child.starts_with(&parent)
}

fn normalize_components(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        use std::path::Component::*;
        match component {
            CurDir => {}
            ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Satu pilihan filter dialog Save As. RC6: PNG/JPEG/WebP terpisah
/// (bukan satu filter "Gambar" yang membingungkan).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaveAsFilter {
    pub label: &'static str,
    pub pattern: &'static str,
    pub extension: &'static str,
}

pub const SAVE_AS_FILTERS: [SaveAsFilter; 3] = [
    SaveAsFilter {
        label: "Gambar PNG (*.png)",
        pattern: "*.png",
        extension: "png",
    },
    SaveAsFilter {
        label: "Gambar JPEG (*.jpg;*.jpeg)",
        pattern: "*.jpg;*.jpeg",
        extension: "jpg",
    },
    SaveAsFilter {
        label: "Gambar WebP (*.webp)",
        pattern: "*.webp",
        extension: "webp",
    },
];

pub fn save_as_filters() -> &'static [SaveAsFilter] {
    &SAVE_AS_FILTERS
}

/// Pasangan (label, pola) siap pakai dialog native.
pub fn save_as_filter_pairs() -> Vec<(&'static str, &'static str)> {
    SAVE_AS_FILTERS
        .iter()
        .map(|filter| (filter.label, filter.pattern))
        .collect()
}

/// Filter format OPENFILENAMEW: pasangan label/pola UTF-16, masing-masing
/// null-terminated, diakhiri null ganda.
pub fn save_as_filter_wide() -> Vec<u16> {
    let mut wide = Vec::new();
    for filter in &SAVE_AS_FILTERS {
        wide.extend(filter.label.encode_utf16());
        wide.push(0);
        wide.extend(filter.pattern.encode_utf16());
        wide.push(0);
    }
    wide.push(0);
    wide
}

/// Batas aman panjang path penuh: di bawah MAX_PATH (260) dengan margin
/// untuk sufiks unik "-2" dan perbedaan penghitungan Windows.
pub const MAX_SAFE_PATH_CHARS: usize = 240;

/// Potong judul jendela agar aman dipakai di nama file (R3):
/// sanitasi karakter ilegal/bidi lalu potong pada batas karakter
/// dengan anggaran `max_utf16_units` unit UTF-16 (S144) — emoji
/// dihitung 2 unit, sesuai batas MAX_PATH Windows.
pub fn truncate_title_for_filename(title: &str, max_utf16_units: usize) -> String {
    let sanitized = sanitize_file_stem(title);
    if utf16_len(&sanitized) <= max_utf16_units {
        return sanitized;
    }
    let mut truncated = String::new();
    let mut used = 0usize;
    for ch in sanitized.chars() {
        let width = ch.len_utf16();
        if used + width > max_utf16_units {
            break;
        }
        truncated.push(ch);
        used += width;
    }
    let truncated = truncated.trim_end_matches(['.', ' ', '-']).to_string();
    if truncated.is_empty() {
        "capture".to_string()
    } else {
        truncated
    }
}

/// Nama file default seragam RC6: `LukeCapture_YYYY-MM-DD_HH-mm-ss.ext`.
/// `timestamp` adalah stem waktu lokal dari pemanggil.
pub fn capture_filename(timestamp_stem: &str, extension: &str) -> String {
    let ext = extension.trim_start_matches('.').to_ascii_lowercase();
    format!("LukeCapture_{timestamp_stem}.{ext}")
}

/// Nama file dari judul jendela + timestamp, dipotong agar path penuh di
/// `directory` tidak melewati batas aman MAX_PATH (R3).
pub fn filename_with_title(
    directory: &Path,
    title: &str,
    timestamp_stem: &str,
    extension: &str,
) -> String {
    let ext = extension.trim_start_matches('.').to_ascii_lowercase();
    // Anggaran judul (unit UTF-16, S144) = batas - folder -
    // pemisah - "_" - timestamp - "." - ext - reservasi sufiks
    // unik "-9999" (5 unit) bila nama bentrok.
    let fixed = utf16_len(&directory.to_string_lossy())
        + 1
        + 1
        + utf16_len(timestamp_stem)
        + 1
        + utf16_len(&ext)
        + 5;
    let budget = MAX_SAFE_PATH_CHARS.saturating_sub(fixed).max(8);
    let title = truncate_title_for_filename(title, budget);
    format!("{title}_{timestamp_stem}.{ext}")
}

/// Folder temp rekaman yang menunggu Review pasca-Stop (RC7 Tahap 2):
/// rekaman TIDAK disimpan permanen ke folder hasil sebelum pengguna
/// menekan Simpan/Simpan Sebagai di layar Review. Di bawah temp OS
/// agar tidak mengotori folder hasil; berkas 0 byte di sini
/// dibersihkan agresif, berkas berisi tidak pernah disentuh otomatis.
pub fn review_temp_dir() -> PathBuf {
    std::env::temp_dir().join("LukeCapture").join("review")
}

/// Folder metadata internal RC8: `%APPDATA%\LukeCapture\meta\`
/// (fallback temp bila APPDATA tidak ada). Sidecar `.lcmeta.json`
/// tidak lagi mengotori folder hasil pengguna secara default.
pub fn internal_meta_dir() -> PathBuf {
    match std::env::var_os("APPDATA") {
        Some(appdata) if PathBuf::from(&appdata).is_absolute() => {
            PathBuf::from(appdata).join("LukeCapture").join("meta")
        }
        _ => std::env::temp_dir().join("LukeCapture").join("meta"),
    }
}

/// Path sidecar metadata untuk satu video (RC8): di samping MP4
/// hanya bila pengguna mengaktifkan `save_metadata_sidecar`;
/// default di folder meta internal dengan nama berkas yang sama.
/// Mengembalikan `None` bila nama berkas video tidak dikenal.
pub fn metadata_sidecar_path(video_path: &Path, save_beside_video: bool) -> Option<PathBuf> {
    let file_name = video_path.file_name()?.to_string_lossy().into_owned();
    let stem = if file_name.len() > 4
        && file_name[file_name.len() - 4..].eq_ignore_ascii_case(".mp4")
    {
        &file_name[..file_name.len() - 4]
    } else {
        &file_name
    };
    let sidecar_name = format!("{stem}.lcmeta.json");
    if save_beside_video {
        Some(video_path.with_file_name(sidecar_name))
    } else {
        Some(internal_meta_dir().join(sidecar_name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_windows_illegal_characters() {
        assert_eq!(sanitize_file_stem("a/b:c*d?e"), "a_b_c_d_e");
        assert_eq!(sanitize_file_stem("..."), "capture");
        assert_eq!(sanitize_file_stem("CON"), "_CON");
        assert_eq!(sanitize_file_stem("report. "), "report");
    }

    #[test]
    fn path_traversal_is_detected() {
        assert!(is_path_inside(
            Path::new("/tmp/out"),
            Path::new("/tmp/out/a.png")
        ));
        assert!(!is_path_inside(
            Path::new("/tmp/out"),
            Path::new("/tmp/out/../secret.png")
        ));
    }

    #[test]
    fn save_as_filters_are_separate_png_jpeg_webp() {
        let filters = save_as_filters();
        assert_eq!(filters.len(), 3);
        assert_eq!(filters[0].label, "Gambar PNG (*.png)");
        assert_eq!(filters[0].pattern, "*.png");
        assert_eq!(filters[1].label, "Gambar JPEG (*.jpg;*.jpeg)");
        assert_eq!(filters[1].pattern, "*.jpg;*.jpeg");
        assert_eq!(filters[2].label, "Gambar WebP (*.webp)");
        assert_eq!(filters[2].pattern, "*.webp");
        let wide = save_as_filter_wide();
        assert_eq!(&wide[wide.len() - 2..], &[0, 0], "null ganda di akhir");
        assert_eq!(wide.iter().filter(|&&unit| unit == 0).count(), 7);
    }

    #[test]
    fn metadata_sidecar_default_tidak_di_folder_hasil() {
        let video = Path::new("C:/Users/Lukman/Pictures/Luke Capture/recording-1.mp4");
        let internal = metadata_sidecar_path(video, false).unwrap();
        assert!(
            !internal.starts_with(video.parent().unwrap()),
            "default .lcmeta.json tidak boleh di folder hasil: {}",
            internal.display()
        );
        assert!(internal.ends_with("recording-1.lcmeta.json"));
        assert!(internal.to_string_lossy().contains("meta"));
        let beside = metadata_sidecar_path(video, true).unwrap();
        assert_eq!(
            beside,
            Path::new("C:/Users/Lukman/Pictures/Luke Capture/recording-1.lcmeta.json")
        );
    }

    #[test]
    fn long_window_title_is_truncated_below_max_path() {
        let directory = Path::new("C:/Users/Lukman/Pictures/Luke Capture");
        let title = "Judul Jendela Sangat Panjang ".repeat(30);
        let name = filename_with_title(directory, &title, "2026-12-24_12-00-00", "png");
        let full = directory.join(&name);
        assert!(
            full.to_string_lossy().chars().count() <= MAX_SAFE_PATH_CHARS,
            "{}",
            full.display()
        );
        assert!(name.ends_with("_2026-12-24_12-00-00.png"));
        // Potong pada batas karakter Unicode, bukan byte.
        let unicode = truncate_title_for_filename(&"é".repeat(100), 10);
        assert_eq!(unicode.chars().count(), 10);
        assert_eq!(
            capture_filename("2026-12-24_12-00-00", ".PNG"),
            "LukeCapture_2026-12-24_12-00-00.png"
        );
        let unique = unique_output_path(directory, &title, "png");
        assert!(unique.to_string_lossy().chars().count() <= MAX_SAFE_PATH_CHARS);
    }
}

#[cfg(test)]
mod rc10_path_tests {
    use super::*;
    #[test]
    fn reserved_names_diamankan() {
        assert_eq!(sanitize_file_stem("CON"), "_CON");
        assert_eq!(sanitize_file_stem("aux.txt"), "_aux.txt");
        assert_eq!(sanitize_file_stem("COM1"), "_COM1");
    }
    #[test]
    fn emoji_dan_bidi_aman() {
        // S144: bidi override/isolate wajib hilang seluruhnya —
        // test lama hanya memeriksa tidak kosong (false pass).
        let out = sanitize_file_stem("halo \u{1F600} \u{202E}tes");
        assert!(!out.contains('\u{202E}'), "{out:?}");
        for bidi in [
            '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{2066}', '\u{2067}', '\u{2068}',
            '\u{2069}',
        ] {
            let cleaned = sanitize_file_stem(&format!("a{bidi}b"));
            assert!(!cleaned.contains(bidi), "{cleaned:?}");
            assert_eq!(cleaned, "ab");
        }
        assert!(!out.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*']));
    }

    #[test]
    fn seratus_emoji_dihitung_utf16_bukan_char() {
        // S144: 100 emoji = 200 unit UTF-16; anggaran 240 unit
        // path penuh tidak boleh dilampaui walau char hanya 100.
        let title = "\u{1F600}".repeat(100);
        assert_eq!(utf16_len(&title), 200);
        let directory = Path::new("C:/Users/Lukman/Pictures/Luke Capture");
        let name = filename_with_title(directory, &title, "2026-12-24_12-00-00", "png");
        let full = directory.join(&name);
        assert!(
            utf16_len(&full.to_string_lossy()) + 5 <= MAX_SAFE_PATH_CHARS,
            "{} unit: {}",
            utf16_len(&full.to_string_lossy()),
            full.display()
        );
        let unique = unique_output_path(directory, &title, "png");
        assert!(
            utf16_len(&unique.to_string_lossy()) + 5 <= MAX_SAFE_PATH_CHARS,
            "{} unit: {}",
            utf16_len(&unique.to_string_lossy()),
            unique.display()
        );
        // Potong pada anggaran unit: 10 unit = tepat 5 emoji.
        let cut = truncate_title_for_filename(&title, 10);
        assert_eq!(utf16_len(&cut), 10);
        assert_eq!(cut.chars().count(), 5);
    }
    #[test]
    fn reserved_baru_dan_bidi_lengkap_diamankan() {
        assert_eq!(sanitize_file_stem("CONIN$"), "_CONIN$");
        assert_eq!(sanitize_file_stem("conout$.txt"), "_conout$.txt");
        assert_eq!(sanitize_file_stem("COM0"), "_COM0");
        assert_eq!(sanitize_file_stem("COM\u{b9}"), "_COM\u{b9}");
        assert_eq!(sanitize_file_stem("LPT\u{b3}.png"), "_LPT\u{b3}.png");
        for hidden in ['\u{061c}', '\u{200b}', '\u{200f}', '\u{feff}'] {
            assert_eq!(sanitize_file_stem(&format!("a{hidden}b")), "ab");
        }
    }
    #[test]
    fn reserve_unique_path_membuat_berkas_dan_tidak_bentrok() {
        let dir = std::env::temp_dir().join(format!(
            "luke-capture-reserve-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = reserve_unique_output_path(&dir, "capture", "png").unwrap();
        let second = reserve_unique_output_path(&dir, "capture", "png").unwrap();
        assert_ne!(first, second);
        assert!(first.exists() && second.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn karakter_ilegal_diganti() {
        assert_eq!(sanitize_file_stem("a/b:c*d"), "a_b_c_d");
    }
}
