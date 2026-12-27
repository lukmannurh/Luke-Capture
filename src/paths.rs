use std::path::{Path, PathBuf};

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

pub fn sanitize_file_stem(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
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
    let stem = candidate
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        format!("_{candidate}")
    } else {
        candidate
    }
}

pub fn unique_output_path(directory: &Path, stem: &str, extension: &str) -> PathBuf {
    let safe_ext = extension.trim_start_matches('.').to_ascii_lowercase();
    // R3: stem (mis. dari judul jendela panjang) dipotong agar path
    // penuh tetap di bawah batas aman MAX_PATH, termasuk sufiks "-2".
    let fixed = directory.to_string_lossy().chars().count() + 1 + 1 + safe_ext.chars().count() + 4;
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
    directory.join(format!("{safe_stem}-overflow.{safe_ext}"))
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

/// Potong judul jendela agar aman dipakai di nama file (R3): sanitasi
/// karakter ilegal lalu potong pada batas karakter (bukan byte).
pub fn truncate_title_for_filename(title: &str, max_chars: usize) -> String {
    let sanitized = sanitize_file_stem(title);
    if sanitized.chars().count() <= max_chars {
        return sanitized;
    }
    let truncated: String = sanitized.chars().take(max_chars).collect();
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
    // Anggaran judul = batas - folder - pemisah - "_" - timestamp - "." - ext.
    let fixed = directory.to_string_lossy().chars().count()
        + 1
        + 1
        + timestamp_stem.chars().count()
        + 1
        + ext.chars().count();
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
        Some(appdata) if !appdata.is_empty() => {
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
    let stem = file_name.strip_suffix(".mp4").unwrap_or(&file_name);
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
        let out = sanitize_file_stem("halo \u{1F600} \u{202E}tes");
        assert!(!out.is_empty());
        assert!(!out.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*']));
    }
    #[test]
    fn karakter_ilegal_diganti() {
        assert_eq!(sanitize_file_stem("a/b:c*d"), "a_b_c_d");
    }
}
