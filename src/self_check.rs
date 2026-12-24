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
    // RC6: default anti-background + hotkey + bahasa + filter Save As.
    let config = crate::config::Config::default();
    if config.close_to_tray || config.run_at_startup || config.auto_save_screenshots {
        return Err("default RC6 harus close_to_tray/startup/auto-save OFF".to_string());
    }
    report.push("default close_to_tray=false startup=false auto-save=false ok".to_string());
    let hotkeys = config
        .hotkeys
        .parsed_all()
        .map_err(|error| error.to_string())?;
    report.push(format!("hotkey config terparse: {}", hotkeys.len()));
    for &key in crate::config::TextKey::ALL {
        if crate::config::translate(crate::config::Language::Id, key).is_empty()
            || crate::config::translate(crate::config::Language::En, key).is_empty()
        {
            return Err(format!("terjemahan kosong untuk {key:?}"));
        }
    }
    report.push(format!(
        "terjemahan ID/EN lengkap: {} kunci",
        crate::config::TextKey::ALL.len()
    ));
    if crate::paths::save_as_filters().len() != 3 {
        return Err("filter Save As harus PNG/JPEG/WebP terpisah".to_string());
    }
    report.push("filter Save As PNG/JPEG/WebP terpisah ok".to_string());
    report.push(format!(
        "updater proxy fallback: {} -> {} -> {} (User-Agent {})",
        crate::updater::ProxyMode::FALLBACK_ORDER[0].name(),
        crate::updater::ProxyMode::FALLBACK_ORDER[1].name(),
        crate::updater::ProxyMode::FALLBACK_ORDER[2].name(),
        crate::updater::USER_AGENT
    ));
    report.push("self-check ok".to_string());
    Ok(report)
}
