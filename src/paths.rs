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
    let safe_stem = sanitize_file_stem(stem);
    let safe_ext = extension.trim_start_matches('.').to_ascii_lowercase();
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
}
