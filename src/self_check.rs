use crate::config::ImageFormat;
use crate::encode::{ffmpeg_candidates, first_existing_candidate, rgba_to_nv12};
use crate::image_buffer::ImageBuffer;

pub fn run() -> Result<Vec<String>, String> {
    let mut report = vec![format!("Luke Capture {}", env!("CARGO_PKG_VERSION"))];
    let image = ImageBuffer::new(
        64,
        64,
        (0..64 * 64)
            .flat_map(|i| [(i % 256) as u8, 128, 64, 255])
            .collect(),
    )
    .map_err(|error| error.to_string())?;
    for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Webp] {
        let bytes = image
            .encode_to_vec(format, 92, true)
            .map_err(|error| error.to_string())?;
        let decoded = image::load_from_memory(&bytes).map_err(|error| error.to_string())?;
        if decoded.width() != 64 || decoded.height() != 64 {
            return Err(format!(
                "Round-trip {} mengubah dimensi",
                format.extension()
            ));
        }
        report.push(format!(
            "round-trip {} ok ({} byte)",
            format.extension(),
            bytes.len()
        ));
    }
    let nv12 = rgba_to_nv12(&image.rgba, 64, 64);
    if nv12.len() != 64 * 64 * 3 / 2 {
        return Err("Konversi NV12 tidak valid".to_string());
    }
    report.push("NV12 ok".to_string());
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.to_path_buf()));
    let candidates = ffmpeg_candidates(exe_dir.as_deref(), std::env::var_os("PATH").as_deref());
    match first_existing_candidate(&candidates, |path| path.is_file()) {
        Some(candidate) => report.push(format!("FFmpeg ditemukan: {}", candidate.path.display())),
        None => report.push("FFmpeg tidak ditemukan (opsional)".to_string()),
    }
    #[cfg(windows)]
    {
        let monitors = crate::app::windows::list_monitors()?;
        report.push(format!("monitor terdeteksi: {}", monitors.len()));
    }
    report.push("self-check ok".to_string());
    Ok(report)
}
