//! Image editor UI (egui/eframe, Windows only).
//!
//! Layout is three zones plus a contextual sub-bar:
//! - Top bar (52 px): vector-icon tools with tooltip + shortcut, Undo/Redo,
//!   and on the right big Salin (outline) / Simpan Sebagai (outline) /
//!   Simpan (primary teal) buttons.
//! - Sub-bar (44 px): only the active tool's controls (text input + Latar
//!   only for Teks, crop presets only in crop mode, quality only for
//!   JPEG/WebP), one Padding toggle, format, "Tanya lokasi" toggle.
//! - Canvas: auto-fit checkerboard, objects as a vector overlay over a
//!   base-only texture, crop overlay with dark outside + 8 handles.
//! - Status bar (36 px): left dimensions + zoom, centre format/quality/size
//!   estimate, right status and short path as separate labels.
//!
//! Save uses the native Windows dialog (`GetSaveFileNameW`, comdlg32 FFI —
//! the `windows` crate feature for it is not enabled in Cargo.toml, which
//! this worker may not edit). Cancelling is not an error and never closes
//! the editor.

use crate::config::{Config, ImageFormat, ThemeMode, default_config_path};
use crate::editor_image::{
    Color as EditorColor, CropHandle, CropPreset, CropSession, EditorDocument, EditorTool,
    EditorTopBarLayout, FontFamily, Padding, Point, RectF, SaveDecision, Shape, StampKind,
    TextAlign, TextMask, TextRasterRequest, ToolSettings, TopBarLabelWidths, canvas_press_is_pan,
    clamp_pan, decide_save, format_bytes_id, hsv_to_rgb, parse_hex_color, preview_uses_nearest,
    resize_factors, rgb_to_hsv, rotate_point_around, screenshot_filename_wib, slider_fill_color,
};
use crate::image_buffer::ImageBuffer;
use eframe::egui;
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// Palette (spec) + type scale: body 14, primary 15 semibold, caption >= 12.
// ---------------------------------------------------------------------------

const TEAL: egui::Color32 = egui::Color32::from_rgb(0x0F, 0x76, 0x6E);
const TEAL_ACCENT: egui::Color32 = egui::Color32::from_rgb(0x14, 0xB8, 0xA6);

/// 16 swatch preset popup warna (tetap 16, teruji unit test).
const COLOR_PRESETS: [(u8, u8, u8); 16] = [
    (0x11, 0x18, 0x27),
    (0xFF, 0xFF, 0xFF),
    (0x6B, 0x72, 0x80),
    (0xDC, 0x26, 0x26),
    (0xEA, 0x58, 0x0C),
    (0xF5, 0x9E, 0x0B),
    (0xFA, 0xCC, 0x15),
    (0x16, 0xA3, 0x4A),
    (0x0F, 0x76, 0x6E),
    (0x14, 0xB8, 0xA6),
    (0x02, 0x84, 0xC7),
    (0x1D, 0x4E, 0xD8),
    (0x7C, 0x3A, 0xED),
    (0xDB, 0x27, 0x77),
    (0x92, 0x4D, 0x00),
    (0xFE, 0xF0, 0x8A),
];

#[derive(Clone, Copy)]
struct Palette {
    dark: bool,
    bg: egui::Color32,
    surface: egui::Color32,
    border: egui::Color32,
    text: egui::Color32,
    muted: egui::Color32,
    canvas: egui::Color32,
    checker_a: egui::Color32,
    checker_b: egui::Color32,
}

fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            dark: true,
            bg: egui::Color32::from_rgb(0x11, 0x13, 0x17),
            surface: egui::Color32::from_rgb(0x1B, 0x1F, 0x26),
            border: egui::Color32::from_rgb(0x30, 0x36, 0x3D),
            text: egui::Color32::from_rgb(0xF3, 0xF4, 0xF6),
            muted: egui::Color32::from_rgb(0xCB, 0xD5, 0xE1),
            canvas: egui::Color32::from_rgb(0x0B, 0x0D, 0x10),
            checker_a: egui::Color32::from_rgb(0x1B, 0x1F, 0x26),
            checker_b: egui::Color32::from_rgb(0x30, 0x36, 0x3D),
        }
    } else {
        Palette {
            dark: false,
            bg: egui::Color32::from_rgb(0xF5, 0xF6, 0xF8),
            surface: egui::Color32::from_rgb(0xFF, 0xFF, 0xFF),
            border: egui::Color32::from_rgb(0xD0, 0xD7, 0xDE),
            text: egui::Color32::from_rgb(0x11, 0x18, 0x27),
            muted: egui::Color32::from_rgb(0x37, 0x41, 0x51),
            canvas: egui::Color32::from_rgb(0xE6, 0xE9, 0xED),
            checker_a: egui::Color32::from_rgb(0xFF, 0xFF, 0xFF),
            checker_b: egui::Color32::from_rgb(0xD0, 0xD7, 0xDE),
        }
    }
}

fn editor_to_egui(color: EditorColor) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(color.r, color.g, color.b, color.a)
}

/// Keluarga egui untuk objek teks: nama font sistem yang sama
/// dengan ekspor GDI, terdaftar di FontDefinitions oleh
/// `register_editor_fonts` (bukan Name tanpa registrasi).
/// Registered family name for one weight/style variant. Export
/// (GDI) renders bold at weight 700 and synthesises italic; the
/// preview must use the matching system font files or italic
/// text previewed upright and bold was faked with a 1 px offset.
fn editor_font_variant_name(family: FontFamily, bold: bool, italic: bool) -> String {
    match (bold, italic) {
        (false, false) => family.label().to_string(),
        (true, false) => format!("{} Bold", family.label()),
        (false, true) => format!("{} Italic", family.label()),
        (true, true) => format!("{} Bold Italic", family.label()),
    }
}

fn editor_font_family(family: FontFamily, bold: bool, italic: bool) -> egui::FontFamily {
    egui::FontFamily::Name(editor_font_variant_name(family, bold, italic).into())
}

/// Daftarkan Segoe UI / Georgia / Consolas dari folder Fonts
/// Windows ke FontDefinitions egui agar preview teks objek
/// memakai font yang sama dengan ekspor GDI (WYSIWYG).
/// Berkas yang tidak ada (LTSC ramping) jatuh ke rantai
/// Proportional/Monospace bawaan, jadi keluarga bernama selalu
/// terdaftar dan egui tidak pernah panik mencari keluarga.
fn register_editor_fonts(ctx: &egui::Context) {
    let mut definitions = ctx.fonts(|fonts| fonts.definitions().clone());
    let fonts_dir = std::env::var_os("WINDIR")
        .map(|windir| PathBuf::from(windir).join("Fonts"))
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows\Fonts"));
    // Regular + bold + italic + bold-italic files per family, so
    // preview matches the GDI export weight/style. A missing
    // variant file falls back to the regular family chain below.
    for (name, file, fallback) in [
        ("Segoe UI", "segoeui.ttf", egui::FontFamily::Proportional),
        (
            "Segoe UI Bold",
            "segoeuib.ttf",
            egui::FontFamily::Proportional,
        ),
        (
            "Segoe UI Italic",
            "segoeuii.ttf",
            egui::FontFamily::Proportional,
        ),
        (
            "Segoe UI Bold Italic",
            "segoeuiz.ttf",
            egui::FontFamily::Proportional,
        ),
        ("Georgia", "georgia.ttf", egui::FontFamily::Proportional),
        (
            "Georgia Bold",
            "georgiab.ttf",
            egui::FontFamily::Proportional,
        ),
        (
            "Georgia Italic",
            "georgiai.ttf",
            egui::FontFamily::Proportional,
        ),
        (
            "Georgia Bold Italic",
            "georgiaz.ttf",
            egui::FontFamily::Proportional,
        ),
        ("Consolas", "consola.ttf", egui::FontFamily::Monospace),
        ("Consolas Bold", "consolab.ttf", egui::FontFamily::Monospace),
        (
            "Consolas Italic",
            "consolai.ttf",
            egui::FontFamily::Monospace,
        ),
        (
            "Consolas Bold Italic",
            "consolaz.ttf",
            egui::FontFamily::Monospace,
        ),
    ] {
        if !definitions.font_data.contains_key(name)
            && let Ok(bytes) = std::fs::read(fonts_dir.join(file))
            && !bytes.is_empty()
        {
            definitions.font_data.insert(
                name.to_string(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
        }
        let mut fallback_chain = definitions
            .families
            .get(&fallback)
            .cloned()
            .unwrap_or_default();
        // Variant families fall back to their regular family first
        // (e.g. "Segoe UI Italic" -> "Segoe UI"), not straight to
        // the generic proportional chain.
        if let Some(base) = name
            .strip_suffix(" Bold Italic")
            .or_else(|| name.strip_suffix(" Bold"))
            .or_else(|| name.strip_suffix(" Italic"))
            && definitions.font_data.contains_key(base)
        {
            fallback_chain.insert(0, base.to_string());
        }
        let chain = definitions
            .families
            .entry(egui::FontFamily::Name(name.into()))
            .or_default();
        if definitions.font_data.contains_key(name) && !chain.iter().any(|entry| entry == name) {
            chain.insert(0, name.to_string());
        }
        if chain.is_empty() {
            *chain = fallback_chain;
        } else if !definitions.font_data.contains_key(name) {
            // Variant file absent on this Windows install: use the
            // regular family chain instead of an empty one.
            *chain = fallback_chain;
        }
    }
    ctx.set_fonts(definitions);
}

/// Opsi filter tekstur preview mengikuti zoom (master 3.1).
fn preview_texture_options(nearest: bool) -> egui::TextureOptions {
    if nearest {
        egui::TextureOptions::NEAREST
    } else {
        egui::TextureOptions::LINEAR
    }
}

/// Render ekspor/preview-rotasi lewat font sistem Windows
/// (GDI) agar teks sama rupa dengan preview egui; kegagalan
/// GDI jatuh ke rasterizer vektor anti-alias di mod.rs.
fn render_export(
    document: &EditorDocument,
    base: &ImageBuffer,
) -> Result<ImageBuffer, crate::editor_image::EditorError> {
    document.render_with_text_rasterizer(base, gdi_text_rasterizer)
}

/// Rasterizer teks font sistem Windows lewat GDI (B05-N3).
///
/// Akar masalah lama: ekspor memakai glyph bitmap 3x5 sedangkan
/// preview memakai font asli, jadi rupa berbeda dan rotasi
/// bergerigi. Di sini keluarga yang sama dengan preview
/// (Segoe UI / Georgia / Consolas) digambar putih di atas hitam
/// pada DIB 32-bpp dengan supersample 2x dan kualitas
/// ANTIALIASED (bukan ClearType, agar tidak ada fringing warna
/// saat mask diputar), lalu diturunkan menjadi mask coverage.
/// Komposit + rotasi supersampled ada di mod.rs. Kegagalan
/// apa pun mengembalikan `None` dan mod.rs memakai fallback
/// vektor anti-alias, jadi ekspor tidak pernah gagal karena font.
fn gdi_text_rasterizer(request: &TextRasterRequest<'_>) -> Option<TextMask> {
    use windows::Win32::Foundation::{COLORREF, SIZE};
    use windows::Win32::Graphics::Gdi::*;
    use windows::core::PCWSTR;

    const SS: i32 = 2;
    let font_size = request.font_size.clamp(1.0, 400.0);
    let font_height = ((font_size * SS as f32).round() as i32).max(1);
    let family_wide: Vec<u16> = request
        .family
        .label()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let text_wide: Vec<u16> = request.text.encode_utf16().collect();
    if text_wide.is_empty() {
        return Some(TextMask {
            width: 0,
            height: 0,
            coverage: Vec::new(),
            origin: Point::default(),
            advance: 0.0,
        });
    }
    // SAFETY: semua handle GDI dibuat di sini, dipakai sinkron,
    // dan dihapus berpasangan sebelum kembali di setiap jalur;
    // pointer bit DIB hanya dibaca selama bitmap masih hidup
    // dan ukurannya persis bmp_w*bmp_h*4 byte yang diminta.
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let font = CreateFontW(
            -font_height,
            0,
            0,
            0,
            if request.bold { 700 } else { 400 },
            u32::from(request.italic),
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(family_wide.as_ptr()),
        );
        if font.is_invalid() {
            let _ = DeleteDC(dc);
            return None;
        }
        let old_font = SelectObject(dc, font.into());
        let mut extent = SIZE::default();
        let measured = GetTextExtentPoint32W(dc, &text_wide, &mut extent).as_bool();
        let pad_ss = ((font_size * 0.20 * SS as f32).ceil() as i32 + 4).max(4);
        let bmp_w = extent.cx + pad_ss * 2;
        let bmp_h = (font_size * 1.30 * SS as f32).ceil() as i32 + pad_ss * 2;
        if !measured || extent.cx <= 0 || bmp_w > 40000 || bmp_h > 4000 {
            SelectObject(dc, old_font);
            let _ = DeleteObject(font.into());
            let _ = DeleteDC(dc);
            return None;
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = bmp_w;
        info.bmiHeader.biHeight = -bmp_h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB.0;
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) if !bitmap.is_invalid() && !bits.is_null() => bitmap,
            _ => {
                SelectObject(dc, old_font);
                let _ = DeleteObject(font.into());
                let _ = DeleteDC(dc);
                return None;
            }
        };
        let byte_len = bmp_w as usize * bmp_h as usize * 4;
        std::ptr::write_bytes(bits as *mut u8, 0, byte_len);
        let old_bitmap = SelectObject(dc, bitmap.into());
        let _ = SetBkMode(dc, TRANSPARENT);
        let _ = SetTextColor(dc, COLORREF(0x00FF_FFFF));
        let drawn = TextOutW(dc, pad_ss, pad_ss, &text_wide).as_bool();
        let _ = GdiFlush();
        // Turunkan supersample 2x2 menjadi coverage abu-abu.
        let out_w = (bmp_w as u32).div_ceil(SS as u32);
        let out_h = (bmp_h as u32).div_ceil(SS as u32);
        let mut coverage = vec![0u8; out_w as usize * out_h as usize];
        if drawn {
            let pixels = std::slice::from_raw_parts(bits as *const u8, byte_len);
            for out_y in 0..out_h as i32 {
                for out_x in 0..out_w as i32 {
                    let mut sum = 0u32;
                    for sub_y in 0..SS {
                        for sub_x in 0..SS {
                            let sx = (out_x * SS + sub_x).min(bmp_w - 1);
                            let sy = (out_y * SS + sub_y).min(bmp_h - 1);
                            let index = (sy as usize * bmp_w as usize + sx as usize) * 4;
                            // BGRA putih di atas hitam: kanal
                            // terbesar = coverage anti-alias.
                            sum += u32::from(
                                pixels[index].max(pixels[index + 1]).max(pixels[index + 2]),
                            );
                        }
                    }
                    coverage[out_y as usize * out_w as usize + out_x as usize] =
                        (sum / (SS * SS) as u32) as u8;
                }
            }
        }
        SelectObject(dc, old_bitmap);
        SelectObject(dc, old_font);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
        if !drawn {
            return None;
        }
        Some(TextMask {
            width: out_w,
            height: out_h,
            coverage,
            origin: Point::new(pad_ss as f32 / SS as f32, pad_ss as f32 / SS as f32),
            advance: extent.cx as f32 / SS as f32,
        })
    }
}

/// Canvas geometry: where the image sits on screen and how document-space
/// points map to screen points (through padding + output scale).
#[derive(Clone, Copy)]
struct View {
    origin: egui::Pos2,
    /// Screen pixels per output-image pixel.
    px: f32,
    image_rect: egui::Rect,
    doc_scale: f32,
    pad_left: f32,
    pad_top: f32,
}

impl View {
    fn doc_to_screen(&self, point: Point) -> egui::Pos2 {
        self.origin
            + egui::vec2(
                (self.pad_left + point.x * self.doc_scale) * self.px,
                (self.pad_top + point.y * self.doc_scale) * self.px,
            )
    }

    fn screen_to_doc(&self, pos: egui::Pos2) -> Point {
        Point::new(
            ((pos.x - self.origin.x) / self.px - self.pad_left) / self.doc_scale,
            ((pos.y - self.origin.y) / self.px - self.pad_top) / self.doc_scale,
        )
    }

    /// Base-image pixels (crop mode) map 1:1 through `px`.
    fn base_to_screen(&self, point: Point) -> egui::Pos2 {
        self.origin + egui::vec2(point.x * self.px, point.y * self.px)
    }

    fn screen_to_base(&self, pos: egui::Pos2) -> Point {
        Point::new(
            (pos.x - self.origin.x) / self.px,
            (pos.y - self.origin.y) / self.px,
        )
    }
}

enum CropDrag {
    Move { last: Point },
    Handle(CropHandle),
    New { anchor: Point },
}

struct DragState {
    start: Point,
    current: Point,
    pen_points: Vec<Point>,
    /// Dragging the selected object (Select tool, or a just-placed text).
    moving_object: bool,
    history_taken: bool,
    panning: bool,
    last_screen: egui::Pos2,
    /// Press dimulai di atas teks lama dengan alat Teks: lepas
    /// tanpa geser = edit inline, geser = pindah (master 3.10).
    text_click_candidate: bool,
    start_screen: egui::Pos2,
    /// RC12 RE: Ctrl ditahan selama seret = kunci geometri draf.
    ctrl_down: bool,
    /// RC10: seret handle rotasi objek terpilih.
    rotating_object: bool,
    rotate_start_angle: f32,
    rotate_start_deg: f32,
    shift_down: bool,
    /// RC10: seret 8 handle resize: (jangkar lawan, bounds awal,
    /// bentuk awal, indeks handle 0..8 searah jarum jam dari kiri-atas).
    /// (unrotated anchor, unrotated bounds, start shape, handle
    /// index, object rotation, object centre)
    resizing: Option<(Point, super::RectF, super::Shape, usize, f32, Point)>,
}

/// Sesi edit teks inline di kanvas (master 3.10): kotak editor
/// berkursor kedip tepat di titik klik, bukan kotak di sub-bar.
struct InlineTextEdit {
    draft: String,
    /// Baru ditempatkan (klik kosong) vs edit ulang teks lama.
    is_new: bool,
    /// RC9 1.1: kebijakan fokus/klik-luar murni (suppress 3
    /// frame, lost_focus tidak menutup sesi).
    policy: super::InlineTextPolicy,
}

enum IoOutcome {
    Saved {
        path: PathBuf,
        bytes: u64,
        revision: u64,
        notice: Option<String>,
    },
    Copied,
    Pinned,
    Failed(String),
}

pub struct ImageEditorApp {
    base: std::sync::Arc<ImageBuffer>,
    document: EditorDocument,
    /// Crop/flip/rotate/scale/padding only; objects are a vector overlay.
    texture: Option<egui::TextureHandle>,
    texture_dirty: bool,
    /// Full uncropped base, shown in crop mode.
    base_texture: Option<egui::TextureHandle>,
    /// Checkerboard only needs drawing when the image has transparency.
    base_has_alpha: bool,
    tool: EditorTool,
    last_blur_tool: EditorTool,
    settings: ToolSettings,
    crop: Option<CropSession>,
    crop_drag: Option<CropDrag>,
    drag: Option<DragState>,
    /// `None` = Fit (auto-fit); `Some(scale)` = manual zoom.
    zoom: Option<f32>,
    pan: egui::Vec2,
    last_effective_scale: f32,
    format: ImageFormat,
    jpeg_quality: u8,
    webp_lossless: bool,
    /// "Selalu tanya lokasi" — config `always_ask_save_location`, default ON.
    always_ask_location: bool,
    saved_path: Option<PathBuf>,
    last_dir: Option<PathBuf>,
    status: String,
    status_is_error: bool,
    estimate_bytes: Option<u64>,
    estimate_due: Option<f64>,
    /// S6: size estimate runs on a background thread; result arrives here
    /// tagged with the document revision it was computed for.
    estimate_rx: Option<std::sync::mpsc::Receiver<(u64, Option<u64>)>>,
    /// S7/Tahap 4: preview Blur/Pixelate dihitung worker latar
    /// (separable + downscale di `blur_region`), hasil ditandai
    /// revisi dokumen; thread UI tidak pernah membeku oleh blur
    /// area besar. Selama worker berjalan, kotak sensor abu-abu
    /// lama tetap tampil sebagai placeholder jujur.
    censor_rx: Option<std::sync::mpsc::Receiver<(u64, Option<ImageBuffer>)>>,
    censor_texture: Option<egui::TextureHandle>,
    censor_revision: Option<u64>,
    /// Revision at last successful save; != document revision = unsaved.
    saved_revision: u64,
    /// True when the source is a temp screenshot not yet saved to disk.
    source_is_temp: bool,
    language: String,
    /// Unsaved-changes confirmation (Simpan / Buang & Keluar / Batal).
    confirm_close: bool,
    close_after_save: bool,
    back_to_hub_after_close: bool,
    property_snapshot_taken: bool,
    style_applied: bool,
    /// Umpan balik hijau "✓ Tersalin!" tombol Salin (master 3.3).
    copied: crate::app::CopiedFeedback,
    frame_now_ms: u64,
    inline_text: Option<InlineTextEdit>,
    /// Rect kotak edit inline frame terakhir (RC8 2.1): klik di
    /// dalamnya tidak boleh diteruskan ke kanvas.
    inline_rect: Option<egui::Rect>,
    text_snapshot_taken: bool,
    /// RC9 1.3: mode pipet warna aktif (klik kanvas mengambil
    /// piksel asli); preview warna di bawah kursor.
    eyedropper_active: bool,
    eyedropper_preview: Option<EditorColor>,
    /// Popup warna menampilkan picker kustom "Warna Lain...".
    show_custom_color: bool,
    /// RC10: warna terakhir dipakai (maks 8) untuk picker.
    recent_colors: Vec<EditorColor>,
    /// RC10: draft input #HEX picker.
    hex_input: String,
    /// RC10: alpha picker 0..=255.
    picker_alpha: f32,
    /// RC10 S067: hijau status bar hanya dari status salin,
    /// terpisah dari timer tombol Tersalin.
    status_is_copied: bool,
    /// RC10: nama berkas sumber untuk title bar.
    source_name: String,
    last_title: String,
    /// RC10: hasil worker simpan/salin/pin.
    io_rx: Option<std::sync::mpsc::Receiver<IoOutcome>>,
    /// RC10 M-2: TextEdit sub-bar benar-benar fokus.
    subbar_text_focused: bool,
    /// RC12: satu snapshot undo per rentetan dorongan panah.
    nudge_burst: bool,
    color_before_custom: Option<EditorColor>,
    show_text_style: bool,
    /// Last HEX input was invalid: show the error and keep the
    /// typed text instead of silently resetting it.
    hex_error: bool,
    /// Remembered picker hue: grey/black have no hue of their own,
    /// so the SV box keeps the last chosen hue instead of snapping
    /// to red (hue 0).
    picker_hue: f32,
    /// (revision, format, quality) the current/last estimate was
    /// computed for; identical requests do not respawn the worker.
    estimate_key: Option<(u64, u8, u8)>,
    /// Filter tekstur preview aktif: true = NEAREST (zoom >=100%).
    preview_nearest: bool,
    /// Scene screenshot CI dari env LUKE_CAPTURE_EDITOR_CI_SCENE
    /// (select | inline-text | color-picker), diterapkan sekali.
    ci_scene: Option<String>,
    ci_scene_applied: bool,
    pub cleanup: Option<crate::handoff::HandoffCleanup>,
    copy_callback: fn(&ImageBuffer) -> Result<(), String>,
}

impl ImageEditorApp {
    pub fn new(
        base: ImageBuffer,
        source_path: Option<PathBuf>,
        cleanup: Option<crate::handoff::HandoffCleanup>,
        copy_callback: fn(&ImageBuffer) -> Result<(), String>,
        source_is_temp: bool,
    ) -> Self {
        let config = Config::load(&default_config_path()).unwrap_or_default();
        // Dialog opens in the last save folder (config), falling back to the
        // source folder only when config somehow resolves empty.
        let resolved = config.resolved_last_save_folder();
        let last_dir = if resolved.as_os_str().is_empty() {
            source_path
                .as_ref()
                .and_then(|path| path.parent().map(|parent| parent.to_path_buf()))
        } else {
            Some(resolved)
        };
        let always_ask_location = config.always_ask_save_location;
        let document = EditorDocument::new(base.width, base.height);
        let base_has_alpha = base.rgba.iter().skip(3).step_by(4).any(|&a| a < 255);
        Self {
            base: std::sync::Arc::new(base),
            base_has_alpha,
            document,
            texture: None,
            texture_dirty: true,
            base_texture: None,
            tool: EditorTool::Arrow,
            last_blur_tool: EditorTool::Blur,
            settings: ToolSettings::default(),
            crop: None,
            crop_drag: None,
            drag: None,
            zoom: None,
            pan: egui::Vec2::ZERO,
            last_effective_scale: 1.0,
            format: config.image_format,
            jpeg_quality: 95,
            webp_lossless: true,
            always_ask_location,
            saved_path: None,
            last_dir,
            status: crate::app::text(&crate::app::windows::load_ui_prefs().language, "ready")
                .to_string(),
            status_is_error: false,
            estimate_bytes: None,
            estimate_due: Some(0.0),
            estimate_rx: None,
            censor_rx: None,
            censor_texture: None,
            censor_revision: None,
            saved_revision: 0,
            source_is_temp,
            language: crate::app::windows::load_ui_prefs().language,
            confirm_close: false,
            close_after_save: false,
            back_to_hub_after_close: false,
            property_snapshot_taken: false,
            style_applied: false,
            copied: crate::app::CopiedFeedback::new(),
            frame_now_ms: 0,
            inline_text: None,
            inline_rect: None,
            text_snapshot_taken: false,
            eyedropper_active: false,
            eyedropper_preview: None,
            show_custom_color: false,
            recent_colors: Vec::new(),
            hex_input: String::new(),
            picker_alpha: 255.0,
            status_is_copied: false,
            source_name: source_path
                .as_ref()
                .and_then(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            last_title: String::new(),
            io_rx: None,
            subbar_text_focused: false,
            nudge_burst: false,
            color_before_custom: None,
            show_text_style: false,
            hex_error: false,
            picker_hue: 0.0,
            estimate_key: None,
            preview_nearest: false,
            ci_scene: std::env::var("LUKE_CAPTURE_EDITOR_CI_SCENE")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            ci_scene_applied: false,
            cleanup,
            copy_callback,
        }
    }

    /// Teks ID/EN mengikuti `config.language` (master 1.3).
    fn t(&self, id: &'static str, en: &'static str) -> &'static str {
        crate::app::pick(&self.language, id, en)
    }

    fn set_status(&mut self, status: impl Into<String>, is_error: bool) {
        self.status = status.into();
        self.status_is_error = is_error;
        self.status_is_copied = false;
    }

    fn poll_io(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.io_rx else { return };
        match rx.try_recv() {
            Ok(outcome) => {
                self.io_rx = None;
                match outcome {
                    IoOutcome::Saved {
                        path,
                        bytes,
                        revision,
                        notice,
                    } => {
                        self.estimate_bytes = Some(bytes);
                        self.last_dir = path.parent().map(|parent| parent.to_path_buf());
                        self.persist_save_prefs(Some(&path));
                        self.saved_path = Some(path);
                        self.saved_revision = revision;
                        self.source_is_temp = false;
                        let base = crate::app::text(&self.language, "saved").to_string();
                        self.set_status(
                            match notice {
                                Some(notice) => format!("{base} — {notice}"),
                                None => base,
                            },
                            false,
                        );
                        if self.close_after_save {
                            self.close_after_save = false;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                    IoOutcome::Copied => {
                        self.copied.trigger(self.frame_now_ms);
                        self.set_status(
                            self.t("✓ Tersalin ke clipboard", "✓ Copied to clipboard"),
                            false,
                        );
                        self.status_is_copied = true;
                    }
                    IoOutcome::Pinned => self.set_status(
                        self.t(
                            "Gambar disematkan di atas jendela lain",
                            "Image pinned on top of other windows",
                        ),
                        false,
                    ),
                    IoOutcome::Failed(error) => self.set_status(error, true),
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(60));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.io_rx = None,
        }
    }

    fn schedule_estimate(&mut self, ctx: &egui::Context) {
        // S6 debounce 350 ms; the encode itself runs on a background
        // thread (see poll_estimate), never per frame on the UI thread.
        let now = ctx.input(|input| input.time);
        self.estimate_due = Some(now + 0.35);
        ctx.request_repaint_after(std::time::Duration::from_millis(360));
    }

    /// Geometry mutation (crop/rotate/flip/padding/undo): the base
    /// texture must re-render. The document mutation itself already
    /// bumped the revision, so this helper must not bump it again
    /// (double revision churn made every estimate look stale).
    fn mark_dirty(&mut self, ctx: &egui::Context) {
        self.texture_dirty = true;
        self.schedule_estimate(ctx);
    }

    /// Object-only mutation (add/move/recolour/thickness/delete/
    /// text): objects are a vector overlay, so the large base
    /// texture is NOT re-rendered; only the estimate is rescheduled.
    fn mark_objects_dirty(&mut self, ctx: &egui::Context) {
        self.schedule_estimate(ctx);
    }

    fn has_unsaved_changes(&self) -> bool {
        self.source_is_temp || self.document.revision() != self.saved_revision
    }

    /// S6: when the debounce expires, render+encode on a background
    /// thread; poll for the result each frame and drop stale revisions.
    fn poll_estimate(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.estimate_rx {
            match rx.try_recv() {
                Ok((revision, bytes)) => {
                    if revision == self.document.revision() {
                        self.estimate_bytes = bytes;
                    }
                    self.estimate_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(60));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.estimate_rx = None;
                }
            }
        }
        if let Some(due) = self.estimate_due {
            let now = ctx.input(|input| input.time);
            if now >= due {
                // Single-flight: never spawn a second encode while
                // one is running (concurrent full renders on the
                // target i3); retry shortly after it finishes.
                if self.estimate_rx.is_some() {
                    self.estimate_due = Some(now + 0.2);
                    ctx.request_repaint_after(std::time::Duration::from_millis(210));
                    return;
                }
                self.estimate_due = None;
                let revision = self.document.revision();
                let format_key = match self.format {
                    ImageFormat::Png => 0u8,
                    ImageFormat::Jpeg => 1,
                    ImageFormat::Webp => 2,
                };
                let key = (revision, format_key, self.jpeg_quality);
                if self.estimate_key == Some(key) && self.estimate_bytes.is_some() {
                    return;
                }
                self.estimate_key = Some(key);
                let document = self.document.clone();
                let base = self.base.clone();
                let (format, quality, lossless) =
                    (self.format, self.jpeg_quality, self.webp_lossless);
                let (tx, rx) = std::sync::mpsc::channel();
                self.estimate_rx = Some(rx);
                std::thread::spawn(move || {
                    let bytes = render_export(&document, &base)
                        .ok()
                        .and_then(|image| image.encode_to_vec(format, quality, lossless).ok())
                        .map(|encoded| encoded.len() as u64);
                    let _ = tx.send((revision, bytes));
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(60));
            }
        }
    }

    /// Jadwalkan + ambil hasil worker preview Blur/Pixelate.
    /// Satu worker sekaligus; hasil revisi basi dibuang.
    fn poll_censor_preview(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.censor_rx {
            match rx.try_recv() {
                Ok((revision, image)) => {
                    if revision == self.document.revision()
                        && let Some(image) = image
                    {
                        let color_image = egui::ColorImage::from_rgba_unmultiplied(
                            [image.width as usize, image.height as usize],
                            &image.rgba,
                        );
                        match &mut self.censor_texture {
                            Some(texture) => texture
                                .set(color_image, preview_texture_options(self.preview_nearest)),
                            None => {
                                self.censor_texture = Some(ctx.load_texture(
                                    "luke-capture-editor-censor",
                                    color_image,
                                    preview_texture_options(self.preview_nearest),
                                ));
                            }
                        }
                        self.censor_revision = Some(revision);
                    }
                    self.censor_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(60));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.censor_rx = None;
                }
            }
        }
        let revision = self.document.revision();
        if self.censor_rx.is_none()
            && self.document.has_censor_objects()
            && self.censor_revision != Some(revision)
        {
            let document = self.document.clone();
            let base = self.base.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            self.censor_rx = Some(rx);
            std::thread::spawn(move || {
                let image = document.render_censor_only(&base).ok();
                let _ = tx.send((revision, image));
            });
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
        }
        if !self.document.has_censor_objects() {
            self.censor_revision = None;
        }
    }

    // -- Style ---------------------------------------------------------------

    fn apply_style(&mut self, ctx: &egui::Context) {
        if self.style_applied {
            return;
        }
        self.style_applied = true;
        register_editor_fonts(ctx);
        // Follow the theme chosen in Settings (system / light / dark).
        let theme = Config::load(&default_config_path())
            .map(|config| config.theme)
            .unwrap_or_default();
        ctx.set_theme(match theme {
            ThemeMode::System => egui::ThemePreference::System,
            ThemeMode::Light => egui::ThemePreference::Light,
            ThemeMode::Dark => egui::ThemePreference::Dark,
        });
        ctx.all_styles_mut(|style| {
            use egui::{FontFamily, FontId, TextStyle};
            // Type scale: body 14, buttons 14.5, caption floor 12. Nothing
            // in this UI renders below 12.
            style.text_styles.insert(
                TextStyle::Small,
                FontId::new(12.0, FontFamily::Proportional),
            );
            style
                .text_styles
                .insert(TextStyle::Body, FontId::new(14.0, FontFamily::Proportional));
            style.text_styles.insert(
                TextStyle::Button,
                FontId::new(14.5, FontFamily::Proportional),
            );
            style.text_styles.insert(
                TextStyle::Monospace,
                FontId::new(14.0, FontFamily::Monospace),
            );
            style.text_styles.insert(
                TextStyle::Heading,
                FontId::new(16.0, FontFamily::Proportional),
            );
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            style.spacing.button_padding = egui::vec2(10.0, 6.0);
            style.spacing.interact_size = egui::vec2(40.0, 32.0);
            style.spacing.slider_width = 80.0;
        });
        for (theme, dark) in [(egui::Theme::Light, false), (egui::Theme::Dark, true)] {
            let pal = palette(dark);
            let mut visuals = if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            };
            visuals.panel_fill = pal.bg;
            visuals.window_fill = pal.surface;
            visuals.window_stroke = egui::Stroke::new(1.0, pal.border);
            visuals.override_text_color = Some(pal.text);
            visuals.weak_text_color = Some(pal.muted);
            visuals.extreme_bg_color = pal.surface;
            visuals.faint_bg_color = pal.bg;
            visuals.hyperlink_color = TEAL_ACCENT;
            visuals.selection.bg_fill = TEAL;
            visuals.selection.stroke = egui::Stroke::new(1.0, egui::Color32::WHITE);
            for (widget, fill) in [
                (&mut visuals.widgets.noninteractive, pal.bg),
                (&mut visuals.widgets.inactive, pal.surface),
                (&mut visuals.widgets.hovered, pal.bg),
                (&mut visuals.widgets.active, pal.bg),
                (&mut visuals.widgets.open, pal.surface),
            ] {
                widget.bg_fill = fill;
                widget.weak_bg_fill = fill;
                widget.bg_stroke = egui::Stroke::new(1.0, pal.border);
                widget.fg_stroke = egui::Stroke::new(1.5, pal.text);
                widget.corner_radius = egui::CornerRadius::same(7);
            }
            // RC7 Tahap 3 (master 3.4) 4-state kontrol bawaan
            // (checkbox/slider/combo/tab): hover tint + border
            // aksen, pressed/focus keyboard tint kuat + border
            // 2 px, disabled redup tegas alpha 0,38.
            visuals.disabled_alpha = 0.38;
            visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.5, TEAL_ACCENT);
            let active_tint = if dark {
                egui::Color32::from_rgb(0x14, 0x3A, 0x36)
            } else {
                egui::Color32::from_rgb(0xD7, 0xEE, 0xEA)
            };
            visuals.widgets.active.bg_fill = active_tint;
            visuals.widgets.active.weak_bg_fill = active_tint;
            visuals.widgets.active.bg_stroke = egui::Stroke::new(2.0, TEAL);
            visuals.widgets.open.bg_fill = active_tint;
            visuals.widgets.open.weak_bg_fill = active_tint;
            visuals.widgets.open.bg_stroke = egui::Stroke::new(2.0, TEAL);
            ctx.set_visuals_of(theme, visuals);
        }
    }
}

// ---------------------------------------------------------------------------
// Save / copy (native Save-As dialog)
// ---------------------------------------------------------------------------

enum SaveDialogResult {
    Picked(PathBuf),
    Cancelled,
    Failed(String),
}

impl ImageEditorApp {
    fn copy_to_clipboard(&mut self) {
        self.finish_inline_text();
        if self.io_rx.is_some() {
            return;
        }
        let document = self.document.clone();
        let base = self.base.clone();
        let callback = self.copy_callback;
        let (tx, rx) = std::sync::mpsc::channel();
        self.io_rx = Some(rx);
        std::thread::spawn(move || {
            let outcome = match render_export(&document, &base)
                .map_err(|e| e.to_string())
                .and_then(|image| callback(&image))
            {
                Ok(()) => IoOutcome::Copied,
                Err(error) => IoOutcome::Failed(error),
            };
            let _ = tx.send(outcome);
        });
    }

    /// RC9 5.4: Sematkan dari toolbar Editor (bukan lagi Hub).
    /// Gambar hasil render saat ini ditulis PNG temp lalu dibuka
    /// sebagai jendela pin always-on-top (`--pin <path>`, proses
    /// yang sama seperti sebelumnya).
    fn pin_current_image(&mut self) {
        self.finish_inline_text();
        if self.io_rx.is_some() {
            return;
        }
        let document = self.document.clone();
        let base = self.base.clone();
        let fail = self.t("Sematkan gagal", "Pin failed").to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        self.io_rx = Some(rx);
        std::thread::spawn(move || {
            let result = render_export(&document, &base)
                .map_err(|e| e.to_string())
                .and_then(|image| {
                    let dir = std::env::temp_dir().join("LukeCapture");
                    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                    sweep_old_pin_files(&dir);
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0);
                    let path = dir.join(format!("pin-{}-{stamp}.png", std::process::id()));
                    image
                        .save(&path, crate::config::ImageFormat::Png)
                        .map_err(|e| e.to_string())?;
                    // Orphan guard: if the pin window cannot start,
                    // remove the temp image instead of leaving it
                    // behind until some later sweep.
                    let spawned = std::env::current_exe()
                        .and_then(|exe| {
                            std::process::Command::new(exe)
                                .arg("--pin")
                                .arg(&path)
                                .spawn()
                        })
                        .map(|_| ());
                    if let Err(error) = spawned {
                        let _ = std::fs::remove_file(&path);
                        return Err(error.to_string());
                    }
                    Ok(())
                });
            let _ = tx.send(match result {
                Ok(()) => IoOutcome::Pinned,
                Err(error) => IoOutcome::Failed(format!("{fail}: {error}")),
            });
        });
    }

    /// Simpan (Ctrl+S) / Simpan Sebagai (Ctrl+Shift+S). With "Selalu tanya
    /// lokasi" ON (default) both open the native dialog; OFF writes straight
    /// to the known path. Cancel keeps the editor open and is not an error.
    fn save(&mut self, save_as: bool) {
        self.finish_inline_text();
        let has_destination = self.saved_path.is_some() || self.last_dir.is_some();
        match decide_save(self.always_ask_location, has_destination, save_as) {
            SaveDecision::WriteDirect => {
                // Toggle OFF: straight to the known path, or a fresh
                // timestamp name in the remembered folder.
                let path = match &self.saved_path {
                    Some(path) => Some(path.clone()),
                    None => self
                        .last_dir
                        .as_ref()
                        .map(|dir| dir.join(self.timestamp_name())),
                };
                if let Some(path) = path {
                    self.write_to(path);
                }
            }
            SaveDecision::AskLocation => {
                let initial_dir = self
                    .last_dir
                    .clone()
                    .or_else(|| {
                        self.saved_path
                            .as_ref()
                            .and_then(|path| path.parent().map(|p| p.to_path_buf()))
                    })
                    .unwrap_or_else(|| {
                        Config::load(&default_config_path())
                            .unwrap_or_default()
                            .resolved_last_save_folder()
                    });
                let initial_name = match &self.saved_path {
                    Some(path) => path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| self.timestamp_name()),
                    None => self.timestamp_name(),
                };
                let owner_title = if self.source_name.is_empty() {
                    "Luke Capture — Editor".to_string()
                } else {
                    format!("{} — Luke Capture Editor", self.source_name)
                };
                match native_save_dialog(
                    &initial_dir,
                    &initial_name,
                    self.format,
                    &self.language,
                    &owner_title,
                ) {
                    SaveDialogResult::Picked(path) => {
                        // The chosen extension wins over the format combo.
                        if let Some(format) = format_from_path(&path) {
                            self.format = format;
                        }
                        self.write_to(path);
                    }
                    SaveDialogResult::Cancelled => {
                        self.set_status(self.t("Simpan dibatalkan", "Save cancelled"), false);
                    }
                    SaveDialogResult::Failed(error) => {
                        self.set_status(
                            format!(
                                "{}: {error}",
                                self.t("Dialog simpan gagal", "Save dialog failed")
                            ),
                            true,
                        );
                    }
                }
            }
        }
    }

    /// Writes the toggle + last folder back to config.toml (fresh load first
    /// so other settings are not clobbered). Failure is silent: the save
    /// itself already succeeded / the toggle still applies this session.
    fn persist_save_prefs(&self, chosen_file: Option<&std::path::Path>) {
        let path = default_config_path();
        if let Ok(mut config) = Config::load(&path) {
            config.always_ask_save_location = self.always_ask_location;
            if let Some(chosen_file) = chosen_file {
                config.record_last_save_folder(chosen_file);
            }
            let _ = config.save(&path);
        }
    }

    fn timestamp_name(&self) -> String {
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0);
        screenshot_filename_wib(unix, self.format.extension())
    }

    fn write_to(&mut self, path: PathBuf) {
        if self.io_rx.is_some() {
            return;
        }
        let mut path = path;
        let mut notice = None;
        if format_from_path(&path) != Some(self.format) {
            let old = path
                .extension()
                .map(|e| e.to_string_lossy().into_owned())
                .unwrap_or_default();
            path.set_extension(self.format.extension());
            notice = Some(if old.is_empty() {
                format!(
                    "{} .{}",
                    self.t("Ekstensi ditambahkan", "Extension added"),
                    self.format.extension()
                )
            } else {
                format!(
                    "{} .{} → .{}",
                    self.t("Ekstensi disesuaikan", "Extension adjusted"),
                    old,
                    self.format.extension()
                )
            });
        }
        let objects_have_alpha = self
            .document
            .objects()
            .iter()
            .any(|object| object.color.a < 255)
            || self.document.padding().background.a < 255;
        if self.format == ImageFormat::Jpeg && (self.base_has_alpha || objects_have_alpha) {
            let warn = self
                .t(
                    "JPEG tidak mendukung transparansi; latar putih dipakai",
                    "JPEG has no transparency; white background used",
                )
                .to_string();
            notice = Some(match notice {
                Some(n) => format!("{n}; {warn}"),
                None => warn,
            });
        }
        let document = self.document.clone();
        let base = self.base.clone();
        let revision = self.document.revision();
        let (format, quality, lossless) = (self.format, self.jpeg_quality, self.webp_lossless);
        let fail = self.t("Gagal menyimpan", "Save failed").to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        self.io_rx = Some(rx);
        self.set_status(self.t("Menyimpan…", "Saving…"), false);
        std::thread::spawn(move || {
            let outcome = render_export(&document, &base)
                .map_err(|e| e.to_string())
                .and_then(|image| {
                    image
                        .encode_to_vec(format, quality, lossless)
                        .map_err(|e| e.to_string())
                })
                .and_then(|bytes| {
                    // Atomic replace: a failed write keeps the
                    // previous file intact.
                    crate::image_buffer::write_atomically(&path, &bytes)
                        .map(|()| bytes.len() as u64)
                        .map_err(|e| format!("{fail}: {e}"))
                });
            let _ = tx.send(match outcome {
                Ok(bytes) => IoOutcome::Saved {
                    path,
                    bytes,
                    revision,
                    notice,
                },
                Err(error) => IoOutcome::Failed(error),
            });
        });
    }

    // -- Tool / crop mode switching ------------------------------------------

    fn switch_tool(&mut self, tool: EditorTool) {
        self.finish_inline_text();
        self.eyedropper_active = false;
        self.eyedropper_preview = None;
        if tool == EditorTool::Crop {
            self.enter_crop();
            return;
        }
        if self.crop.is_some() {
            // Leaving crop mode without Terapkan discards the session.
            self.crop = None;
            self.crop_drag = None;
            self.set_status(self.t("Crop dibatalkan", "Crop cancelled"), false);
        }
        self.tool = tool;
        if matches!(tool, EditorTool::Blur | EditorTool::Pixelate) {
            self.last_blur_tool = tool;
        }
    }

    fn enter_crop(&mut self) {
        if self.crop.is_none() {
            self.crop = Some(CropSession::new(
                self.base.width,
                self.base.height,
                self.document.crop(),
            ));
            self.zoom = None;
            self.pan = egui::Vec2::ZERO;
            self.set_status(
                self.t(
                    "Mode crop: seret kotak atau handle, Enter terapkan, Esc batal",
                    "Crop mode: drag the box or handles, Enter applies, Esc cancels",
                ),
                false,
            );
        }
        self.tool = EditorTool::Crop;
    }

    fn apply_crop(&mut self, ctx: &egui::Context) {
        if let Some(session) = self.crop.take() {
            self.document.apply_crop_session(&session);
            self.crop_drag = None;
            self.tool = EditorTool::Select;
            self.zoom = None;
            self.pan = egui::Vec2::ZERO;
            let (width, height) = self.document.output_dimensions();
            self.set_status(
                format!(
                    "{}: {width} × {height} px",
                    self.t("Crop diterapkan", "Crop applied")
                ),
                false,
            );
            self.mark_dirty(ctx);
        }
    }

    fn cancel_crop(&mut self) {
        self.crop = None;
        self.crop_drag = None;
        self.tool = EditorTool::Select;
        self.set_status(self.t("Crop dibatalkan", "Crop cancelled"), false);
    }

    fn undo(&mut self, ctx: &egui::Context) {
        self.finish_inline_text();
        if self.crop.is_none() && self.document.undo() {
            self.after_history_jump(ctx);
        }
    }

    fn redo(&mut self, ctx: &egui::Context) {
        self.finish_inline_text();
        if self.crop.is_none() && self.document.redo() {
            self.after_history_jump(ctx);
        }
    }

    fn after_history_jump(&mut self, ctx: &egui::Context) {
        self.text_snapshot_taken = false;
        self.property_snapshot_taken = false;
        self.sync_text_draft();
        self.mark_dirty(ctx);
    }

    /// Loads the selected text object into the sub-bar draft (edit ulang).
    fn sync_text_draft(&mut self) {
        if let Some((text, background, font_size)) = self.document.selected_text() {
            self.settings.text = text;
            self.settings.text_background = background.is_some();
            self.settings.font_size = font_size;
        }
        self.text_snapshot_taken = false;
    }

    /// Mulai edit teks inline di kanvas (master 3.10) untuk objek
    /// teks terpilih. `is_new`: baru ditempatkan dari klik kosong
    /// (riwayat undo sudah diambil saat penempatan).
    fn begin_inline_text(&mut self, is_new: bool) {
        let Some((text, background, font_size)) = self.document.selected_text() else {
            return;
        };
        self.settings.text = text.clone();
        self.settings.text_background = background.is_some();
        self.settings.font_size = font_size;
        // Teks baru: snapshot penempatan sudah ada, mengetik tidak
        // menambah snapshot. Edit ulang: snapshot diambil pada
        // perubahan pertama (apply_text_draft_live).
        self.text_snapshot_taken = is_new;
        self.inline_text = Some(InlineTextEdit {
            draft: text,
            is_new,
            policy: super::InlineTextPolicy::new(),
        });
        self.set_status(
            self.t(
                "Menulis di kanvas — Ctrl+Enter atau klik luar untuk selesai",
                "Writing on canvas — Ctrl+Enter or click outside to finish",
            ),
            false,
        );
    }

    /// Selesai edit inline (Ctrl+Enter / klik luar / ganti alat /
    /// simpan / salin). Teks kosong menghapus objeknya, bukan
    /// menyisakan kotak kosong di gambar.
    fn finish_inline_text(&mut self) {
        let Some(edit) = self.inline_text.take() else {
            return;
        };
        self.inline_rect = None;
        if edit.draft.trim().is_empty() {
            if self.document.selected_text().is_some() && self.document.delete_selected() {
                self.set_status(self.t("Teks kosong dihapus", "Empty text removed"), false);
            }
        } else {
            self.settings.text = edit.draft;
            self.set_status(
                if edit.is_new {
                    self.t("Teks baru selesai", "New text done")
                } else {
                    self.t("Teks selesai", "Text done")
                },
                false,
            );
        }
        self.text_snapshot_taken = false;
    }

    /// Kotak editor inline di atas kanvas, tepat di posisi objek
    /// teks terpilih, berkursor kedip (TextEdit egui). Sub-bar
    /// hanya mengatur warna/ukuran/latar selama sesi ini.
    fn inline_text_overlay(&mut self, ctx: &egui::Context, view: &View, canvas_rect: egui::Rect) {
        if self.inline_text.is_none() {
            return;
        }
        let Some(object) = self.document.selected_object() else {
            self.inline_text = None;
            return;
        };
        // Posisi glyph objek teks itu sendiri (bukan bounds yang
        // sudah diperluas ketebalan): kotak digeser sebesar
        // margin dalamnya agar teks di kotak tepat menimpa
        // posisi objek, tanpa lompatan saat sesi selesai.
        let object_pos = match &object.shape {
            Shape::Text { position, .. } => *position,
            _ => {
                let bounds = object.bounds();
                Point::new(bounds.x, bounds.y)
            }
        };
        let pos = view.doc_to_screen(object_pos);
        // Font sama dengan preview objek (tanpa cap 56 lama yang
        // membuat teks kotak lebih kecil dari preview di
        // belakangnya); cap 160 hanya untuk zoom ekstrem agar
        // satu baris tetap muat kanvas, minimum 13 agar tetap
        // terbaca saat zoom sangat kecil.
        let font_screen = (self.settings.font_size * view.doc_scale * view.px).clamp(13.0, 160.0);
        let font_id = egui::FontId::new(
            font_screen,
            editor_font_family(
                self.settings.text_style.family,
                self.settings.text_style.bold,
                self.settings.text_style.italic,
            ),
        );
        let text_color = editor_to_egui(self.settings.color);
        let placeholder = crate::app::pick(
            crate::app::windows::ui_language(),
            "Ketik teks...",
            "Type text...",
        );
        let draft = self
            .inline_text
            .as_ref()
            .map(|edit| edit.draft.clone())
            .unwrap_or_default();
        // Lebar diukur dari galley font asli per baris (draft
        // kosong: placeholder), bukan perkiraan jumlah karakter.
        // Kotak membesar mengikuti teks sampai selebar kanvas;
        // selebihnya teks membungkus dan kotak tumbuh ke bawah
        // (TextEdit multiline), tidak terpotong/bergeser keluar.
        let (layout, rows, box_height) = ctx.fonts_mut(|fonts| {
            let line_widths: Vec<f32> = if draft.is_empty() {
                vec![
                    fonts
                        .layout_no_wrap(placeholder.to_string(), font_id.clone(), text_color)
                        .size()
                        .x,
                ]
            } else {
                draft
                    .split('\n')
                    .map(|line| {
                        fonts
                            .layout_no_wrap(line.to_string(), font_id.clone(), text_color)
                            .size()
                            .x
                    })
                    .collect()
            };
            let layout = super::inline_text_box_layout(
                &line_widths,
                font_screen,
                canvas_rect.width() - 16.0,
            );
            let shown = if draft.is_empty() {
                placeholder.to_string()
            } else {
                draft.clone()
            };
            let wrapped_height = fonts
                .layout(shown, font_id.clone(), text_color, layout.inner_width)
                .size()
                .y;
            let line_height = fonts.row_height(&font_id).max(1.0);
            let rows = ((wrapped_height / line_height).ceil() as usize).max(layout.min_rows);
            let box_height = super::inline_text_box_height(rows, line_height);
            (layout, rows, box_height)
        });
        let (origin_x, origin_y) = super::inline_text_box_origin(
            (pos.x - 8.0, pos.y - 5.0),
            (layout.width, box_height),
            (
                canvas_rect.left(),
                canvas_rect.top(),
                canvas_rect.right(),
                canvas_rect.bottom(),
            ),
        );
        // Latar aktif: isi kotak = warna chip teks, sama seperti
        // hasil akhir; Latar OFF: transparan penuh (B04-N1),
        // bukan kotak putih permukaan tema.
        let fill = self
            .settings
            .text_background_color()
            .map(editor_to_egui)
            .unwrap_or(egui::Color32::TRANSPARENT);
        let mut changed = false;
        let mut has_focus = false;
        let mut edit_rect: Option<egui::Rect> = None;
        // RC9 1.1: Id STABIL dan eksplisit untuk Area maupun
        // TextEdit-nya — tidak tergantung isi draft, koordinat,
        // atau urutan widget frame ini. Id yang berubah membuat
        // egui menganggap TextEdit widget baru: fokus + kursor
        // hilang dan kotak tampak muncul-hilang di fisik.
        let area_id = egui::Id::unique("luke-capture-editor-inline-text-area");
        let text_id = egui::Id::unique("luke-capture-editor-inline-text-edit");
        // Fokus diminta sampai settled (lihat InlineTextPolicy):
        // frame release klik penempatan egui menyerahkan fokus
        // TextEdit, permintaan sesudah ui.add di bawah
        // memulihkannya pada frame yang sama. Pointer ditahan /
        // klik baru selesai = belum settled.
        let needs_focus = self
            .inline_text
            .as_ref()
            .is_some_and(|edit| edit.policy.needs_focus_request());
        let pointer_busy = ctx.input(|input| input.pointer.any_down() || input.pointer.any_click());
        egui::Area::new(area_id)
            .fixed_pos(egui::pos2(origin_x, origin_y))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                if let Some(edit) = &mut self.inline_text {
                    // Multiline: Enter = baris baru (objek teks
                    // memang mendukung multi-baris di preview dan
                    // ekspor), teks panjang membungkus di tepi
                    // kanvas dan kotak tumbuh ke bawah mengikuti
                    // galley. Ctrl+Enter/Esc tetap menyelesaikan
                    // sesi (handle_shortcuts). Kursor dan
                    // placeholder adalah bawaan TextEdit.
                    let response = ui.add(
                        egui::TextEdit::multiline(&mut edit.draft)
                            .id(text_id)
                            .desired_width(layout.width)
                            .desired_rows(rows)
                            // min_size menimpa available_width Area:
                            // max_rect Area adalah ukuran frame
                            // SEBELUMNYA, jadi desired_width saja
                            // terpotong ukuran lama dan kotak tidak
                            // pernah tumbuh dari 160 px awal (akar
                            // masalah screenshot CI: rumus lama
                            // meminta 312 px, kotak tetap 160 px).
                            .min_size(egui::vec2(layout.width, box_height))
                            .font(font_id.clone())
                            .text_color(text_color)
                            .frame(
                                egui::Frame::new()
                                    .fill(fill)
                                    .stroke(egui::Stroke::new(2.0, TEAL_ACCENT))
                                    .corner_radius(6)
                                    .inner_margin(egui::Margin::symmetric(8, 5)),
                            )
                            .hint_text(placeholder),
                    );
                    // Minta fokus sampai settled, bukan sekali
                    // tembak di frame press: release klik
                    // penempatan menyerahkan fokus itu lagi
                    // (SurrenderFocusOn::Clicks), jadi permintaan
                    // harus hidup melewati release. Berhenti
                    // begitu settled agar kursor tidak direset
                    // selama mengetik.
                    if needs_focus {
                        response.request_focus();
                    }
                    edit_rect = Some(response.rect);
                    changed = response.changed();
                    has_focus = response.has_focus();
                }
            });
        self.inline_rect = edit_rect;
        if let Some(edit) = &mut self.inline_text {
            edit.policy.note_focus_frame(has_focus, pointer_busy);
            edit.policy.tick_frame();
        }
        if changed {
            // Draft diterapkan live ke objek (undo/simpan selalu
            // mutakhir), tetapi objeknya sendiri tidak digambar
            // selama sesi inline (draw_objects): teks tampil
            // SEKALI, di kotak ini saja.
            if let Some(edit) = &self.inline_text {
                self.settings.text = edit.draft.clone();
            }
            self.apply_text_draft_live(ctx);
        }
        // RC9 1.1: lost_focus() semata TIDAK menutup sesi lagi.
        // Selesai hanya lewat klik primer eksplisit di luar kotak
        // (canvas_press, setelah masa suppress), Ctrl+Enter/Esc,
        // ganti alat, Simpan, atau Salin.
    }

    // -- Keyboard --------------------------------------------------------------

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // F11 fullscreen bolak-balik (master 3.1).
        if ctx.input(|input| input.key_pressed(egui::Key::F11)) {
            let fullscreen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        // Edit inline: Ctrl+Enter atau Esc menyelesaikan sesi
        // (klik luar ditangani overlay/kanvas).
        if self.inline_text.is_some()
            && ctx.input(|input| {
                (input.modifiers.ctrl && input.key_pressed(egui::Key::Enter))
                    || input.key_pressed(egui::Key::Escape)
            })
        {
            self.finish_inline_text();
            self.mark_objects_dirty(ctx);
            return;
        }
        // Enter polos di TextEdit multiline = baris baru; fokus
        // dan kursor tidak disentuh (meminta fokus lagi akan
        // menggeser kursor ke ujung teks). Sesi hanya selesai
        // lewat Ctrl+Enter/Esc di atas atau klik luar.
        // RC8 2.1 + RC9 1.1: selama mengetik inline, SEMUA
        // shortcut editor lain diblokir (huruf alat V/C/A/T...,
        // Ctrl+S/Z/Y/C, Delete). Ketikan adalah teks, bukan alat.
        if super::InlineTextPolicy::editor_shortcut_blocked(self.inline_text.is_some()) {
            return;
        }
        // Esc membatalkan mode pipet warna.
        if self.eyedropper_active && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.eyedropper_active = false;
            self.eyedropper_preview = None;
            return;
        }
        let (ctrl_s, ctrl_shift_s, ctrl_z, ctrl_shift_z, ctrl_y, ctrl_c) = ctx.input(|input| {
            let modifiers = input.modifiers;
            (
                modifiers.ctrl && !modifiers.shift && input.key_pressed(egui::Key::S),
                modifiers.ctrl && modifiers.shift && input.key_pressed(egui::Key::S),
                modifiers.ctrl && !modifiers.shift && input.key_pressed(egui::Key::Z),
                modifiers.ctrl && modifiers.shift && input.key_pressed(egui::Key::Z),
                modifiers.ctrl && input.key_pressed(egui::Key::Y),
                modifiers.ctrl && input.key_pressed(egui::Key::C),
            )
        });
        if ctrl_shift_s {
            self.save(true);
            return;
        }
        if ctrl_s {
            self.save(false);
            return;
        }
        if ctrl_z {
            self.undo(ctx);
            return;
        }
        if ctrl_shift_z || ctrl_y {
            self.redo(ctx);
            return;
        }
        if ctx.input(|input| input.modifiers.alt && input.key_pressed(egui::Key::ArrowLeft)) {
            self.request_back_to_hub(ctx);
            return;
        }
        if ctrl_c {
            self.copy_to_clipboard();
            return;
        }
        // RC10 M-2: huruf alat hanya diblokir bila TextEdit
        // sub-bar benar-benar fokus (bukan sekadar widget fokus).
        if self.subbar_text_focused {
            return;
        }
        if ctx.input(|input| input.modifiers.ctrl && input.key_pressed(egui::Key::D))
            && self.document.duplicate_selected().is_some()
        {
            self.mark_objects_dirty(ctx);
            return;
        }
        if ctx.input(|input| input.key_pressed(egui::Key::PageUp))
            && self.document.move_selected_layer(1)
        {
            self.mark_objects_dirty(ctx);
            return;
        }
        if ctx.input(|input| input.key_pressed(egui::Key::PageDown))
            && self.document.move_selected_layer(-1)
        {
            self.mark_objects_dirty(ctx);
            return;
        }
        // RC12: dorongan panah = 1 px, Shift = 2 px. Satu snapshot undo
        // untuk satu rentetan, bukan satu per tekan.
        let nudge = ctx.input(|input| {
            let step = if input.modifiers.shift { 2.0 } else { 1.0 };
            let mut delta = (0.0_f32, 0.0_f32);
            if input.key_pressed(egui::Key::ArrowLeft) {
                delta.0 -= step;
            }
            if input.key_pressed(egui::Key::ArrowRight) {
                delta.0 += step;
            }
            if input.key_pressed(egui::Key::ArrowUp) {
                delta.1 -= step;
            }
            if input.key_pressed(egui::Key::ArrowDown) {
                delta.1 += step;
            }
            let held = input.key_down(egui::Key::ArrowLeft)
                || input.key_down(egui::Key::ArrowRight)
                || input.key_down(egui::Key::ArrowUp)
                || input.key_down(egui::Key::ArrowDown);
            (delta, held)
        });
        // A focused widget (slider/button) owns the arrow keys:
        // nudging as well would move the object AND change the
        // slider in one press. Clicking the canvas surrenders
        // widget focus, which re-enables nudging.
        let widget_focused = ctx.memory(|memory| memory.focused().is_some());
        if nudge.0 != (0.0, 0.0) && !widget_focused {
            let (dx_nudge, dy_nudge) = nudge.0;
            if !self.nudge_burst {
                self.document.record_history_snapshot();
                self.nudge_burst = true;
            }
            if self.document.nudge_selected_live(dx_nudge, dy_nudge) {
                self.mark_objects_dirty(ctx);
            }
            return;
        }
        if !nudge.1 {
            self.nudge_burst = false;
        }
        if self.crop.is_some() {
            if ctx.input(|input| input.key_pressed(egui::Key::Enter)) {
                self.apply_crop(ctx);
            } else if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
                self.cancel_crop();
            }
            return;
        }
        let tool_keys = [
            (egui::Key::V, EditorTool::Select),
            (egui::Key::C, EditorTool::Crop),
            (egui::Key::A, EditorTool::Arrow),
            (egui::Key::L, EditorTool::Line),
            (egui::Key::R, EditorTool::Rectangle),
            (egui::Key::O, EditorTool::Ellipse),
            (egui::Key::P, EditorTool::Pen),
            (egui::Key::H, EditorTool::Highlighter),
            (egui::Key::B, self.last_blur_tool),
            (egui::Key::T, EditorTool::Text),
            (egui::Key::N, EditorTool::Number),
        ];
        for (key, tool) in tool_keys {
            if ctx.input(|input| input.key_pressed(key)) {
                self.switch_tool(tool);
                return;
            }
        }
        if ctx.input(|input| {
            input.key_pressed(egui::Key::Delete) || input.key_pressed(egui::Key::Backspace)
        }) && self.document.delete_selected()
        {
            self.set_status(self.t("Objek dihapus", "Object deleted"), false);
            self.mark_objects_dirty(ctx);
        }
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.document.select(None);
        }
    }
}

impl ImageEditorApp {
    /// ← Menu Utama / Alt+Left: confirm first when there are unsaved
    /// changes, then reopen the Hub in the foreground and close.
    fn request_back_to_hub(&mut self, ctx: &egui::Context) {
        if self.has_unsaved_changes() {
            self.confirm_close = true;
            self.back_to_hub_after_close = true;
        } else {
            crate::app::windows::spawn_mode("--hub");
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn confirm_close_window(&mut self, ctx: &egui::Context) {
        if !self.confirm_close {
            return;
        }
        let mut action: Option<&str> = None;
        egui::Window::new(self.t("Perubahan belum disimpan", "Unsaved changes"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(self.t("Simpan sebelum menutup editor?", "Save before closing?"));
                ui.horizontal(|ui| {
                    if self.action_button(
                        ui,
                        self.t("Simpan", "Save"),
                        egui::vec2(96.0, 36.0),
                        1,
                        true,
                        self.t("Simpan lalu tutup", "Save then close"),
                    ) {
                        action = Some("save");
                    }
                    if self.action_button(
                        ui,
                        self.t("Buang & Keluar", "Discard & Close"),
                        egui::vec2(140.0, 36.0),
                        0,
                        true,
                        self.t("Tutup tanpa menyimpan", "Close without saving"),
                    ) {
                        action = Some("discard");
                    }
                    if self.action_button(
                        ui,
                        self.t("Batal", "Cancel"),
                        egui::vec2(88.0, 36.0),
                        0,
                        true,
                        self.t("Tetap di editor", "Stay in the editor"),
                    ) {
                        action = Some("cancel");
                    }
                });
            });
        match action {
            Some("save") => {
                self.confirm_close = false;
                self.close_after_save = true;
                self.save(false);
                if self.io_rx.is_some() {
                    // Worker simpan berjalan; poll_io menutup sesudahnya.
                } else if !self.has_unsaved_changes() {
                    self.finish_close(ctx);
                } else {
                    // Save dialog cancelled/failed: stay in the editor.
                    self.close_after_save = false;
                }
            }
            Some("discard") => {
                self.confirm_close = false;
                self.finish_close(ctx);
            }
            Some("cancel") => {
                self.confirm_close = false;
                self.back_to_hub_after_close = false;
                self.close_after_save = false;
            }
            _ => {}
        }
    }

    fn finish_close(&mut self, ctx: &egui::Context) {
        if self.back_to_hub_after_close {
            crate::app::windows::spawn_mode("--hub");
        }
        self.back_to_hub_after_close = false;
        self.close_after_save = false;
        // Bypass the unsaved check in ui(): the user already decided.
        self.saved_revision = self.document.revision();
        self.source_is_temp = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

/// A pin temp file is stale when it is a `pin-*.png` older than
/// 24 hours. Pure decision so it can be unit-tested.
fn pin_file_is_stale(name: &str, age: std::time::Duration) -> bool {
    name.starts_with("pin-")
        && name.ends_with(".png")
        && age > std::time::Duration::from_secs(24 * 60 * 60)
}

/// Best-effort sweep of stale pin temp images in `dir`. Files of
/// live pin windows are younger than 24 h in practice and are
/// never touched; other files are ignored entirely.
fn sweep_old_pin_files(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let age = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok());
        if let Some(age) = age
            && pin_file_is_stale(&name, age)
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn format_from_path(path: &std::path::Path) -> Option<ImageFormat> {
    match path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => Some(ImageFormat::Png),
        Some("jpg" | "jpeg") => Some(ImageFormat::Jpeg),
        Some("webp") => Some(ImageFormat::Webp),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Native Save-As dialog (comdlg32). Declared by hand: the `windows` crate
// feature Win32_UI_Controls_Dialogs is not enabled and Cargo.toml is owned
// by another worker. OPENFILENAMEW layout is the documented Win32 ABI.
// ---------------------------------------------------------------------------

#[repr(C)]
#[allow(non_snake_case)]
struct OpenFileNameW {
    lStructSize: u32,
    hwndOwner: *mut std::ffi::c_void,
    hInstance: *mut std::ffi::c_void,
    lpstrFilter: *const u16,
    lpstrCustomFilter: *mut u16,
    nMaxCustFilter: u32,
    nFilterIndex: u32,
    lpstrFile: *mut u16,
    nMaxFile: u32,
    lpstrFileTitle: *mut u16,
    nMaxFileTitle: u32,
    lpstrInitialDir: *const u16,
    lpstrTitle: *const u16,
    Flags: u32,
    nFileOffset: u16,
    nFileExtension: u16,
    lpstrDefExt: *const u16,
    lCustData: isize,
    // SAFETY: deklarasi FFI Win32; tanda tangan sesuai dokumentasi OS, pemanggil wajib memenuhi invariant tiap fungsi.
    lpfnHook: Option<unsafe extern "system" fn(*mut std::ffi::c_void, u32, usize, isize) -> isize>,
    lpTemplateName: *const u16,
    pvReserved: *mut std::ffi::c_void,
    dwReserved: u32,
    FlagsEx: u32,
}

// app::windows declares the same comdlg32 functions for its single-filter
// dialogs; this multi-filter variant is separate until a shared pub helper
// exists there (see report).
#[allow(clashing_extern_declarations)]
#[link(name = "comdlg32")]
// SAFETY: deklarasi FFI Win32; tanda tangan sesuai dokumentasi OS, pemanggil wajib memenuhi invariant tiap fungsi.
unsafe extern "system" {
    fn GetSaveFileNameW(ofn: *mut OpenFileNameW) -> i32;
    fn CommDlgExtendedError() -> u32;
}

#[link(name = "user32")]
// SAFETY: deklarasi FFI Win32; tanda tangan sesuai dokumentasi OS.
unsafe extern "system" {
    fn GetActiveWindow() -> *mut std::ffi::c_void;
    fn IsWindow(hwnd: *mut std::ffi::c_void) -> i32;
    fn IsWindowVisible(hwnd: *mut std::ffi::c_void) -> i32;
    fn GetWindowThreadProcessId(hwnd: *mut std::ffi::c_void, pid: *mut u32) -> u32;
    fn GetWindowTextW(hwnd: *mut std::ffi::c_void, text: *mut u16, max: i32) -> i32;
    fn EnumWindows(
        callback: unsafe extern "system" fn(*mut std::ffi::c_void, isize) -> i32,
        lparam: isize,
    ) -> i32;
    fn SetForegroundWindow(hwnd: *mut std::ffi::c_void) -> i32;
}

#[link(name = "kernel32")]
// SAFETY: deklarasi FFI Win32; tanda tangan sesuai dokumentasi OS.
unsafe extern "system" {
    fn GetCurrentProcessId() -> u32;
}

/// Apakah `hwnd` jendela hidup milik proses editor ini sendiri.
fn is_own_window(hwnd: *mut std::ffi::c_void) -> bool {
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: hwnd hanya ditanyakan ke OS, tidak didereferensi.
    unsafe {
        if IsWindow(hwnd) == 0 {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        pid == GetCurrentProcessId()
    }
}

struct OwnerSearch {
    title: String,
    found: *mut std::ffi::c_void,
}

// SAFETY: callback EnumWindows; lparam menunjuk OwnerSearch yang
// hidup selama EnumWindows berjalan sinkron di thread ini.
unsafe extern "system" fn find_editor_window(hwnd: *mut std::ffi::c_void, lparam: isize) -> i32 {
    let search = unsafe { &mut *(lparam as *mut OwnerSearch) };
    // SAFETY: hwnd dari OS; buffer judul lokal berukuran tetap.
    unsafe {
        if !is_own_window(hwnd) || IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut buffer = [0u16; 512];
        let len = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        if len > 0 && String::from_utf16_lossy(&buffer[..len as usize]) == search.title {
            search.found = hwnd;
            return 0;
        }
    }
    1
}

/// HWND jendela editor aktif untuk pemilik dialog Save.
/// Bukan GetForegroundWindow sembarang (bisa jendela aplikasi
/// lain bila fokus berpindah) dan bukan NULL (dialog bisa
/// muncul di belakang): jendela aktif thread UI ini yang
/// terverifikasi milik proses sendiri, atau jendela terlihat
/// proses ini dengan judul editor persis.
fn editor_owner_hwnd(title: &str) -> *mut std::ffi::c_void {
    // SAFETY: panggilan baca Win32; hasil diverifikasi PID.
    let active = unsafe { GetActiveWindow() };
    if is_own_window(active) {
        return active;
    }
    let mut search = OwnerSearch {
        title: title.to_string(),
        found: std::ptr::null_mut(),
    };
    // SAFETY: search hidup selama EnumWindows sinkron.
    unsafe {
        EnumWindows(find_editor_window, &mut search as *mut OwnerSearch as isize);
    }
    search.found
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn native_save_dialog(
    initial_dir: &std::path::Path,
    initial_name: &str,
    format: ImageFormat,
    language: &str,
    owner_title: &str,
) -> SaveDialogResult {
    debug_assert_eq!(std::mem::size_of::<OpenFileNameW>(), 152);
    // Double-NUL terminated filter pairs, 3 pilihan terpisah
    // PNG/JPEG/WebP mengikuti bahasa (master 1.3 + 3.8).
    let filter: Vec<u16> = crate::app::pick(
        language,
        "Gambar PNG (*.png)\0*.png\0Gambar JPEG (*.jpg;*.jpeg)\0*.jpg;*.jpeg\0Gambar WebP (*.webp)\0*.webp\0\0",
        "PNG Image (*.png)\0*.png\0JPEG Image (*.jpg;*.jpeg)\0*.jpg;*.jpeg\0WebP Image (*.webp)\0*.webp\0\0",
    )
    .encode_utf16()
    .collect();
    let initial_dir_w = wide(&initial_dir.to_string_lossy());
    let title_w = wide(crate::app::pick(
        language,
        "Simpan Screenshot",
        "Save Screenshot",
    ));
    let def_ext_w = wide(format.extension());
    let mut file_buffer: Vec<u16> = vec![0; 4096];
    let name_w: Vec<u16> = initial_name.encode_utf16().collect();
    let copy_len = name_w.len().min(file_buffer.len() - 1);
    file_buffer[..copy_len].copy_from_slice(&name_w[..copy_len]);

    const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
    const OFN_HIDEREADONLY: u32 = 0x0000_0004;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_EXPLORER: u32 = 0x0008_0000;

    let owner = editor_owner_hwnd(owner_title);
    let mut ofn = OpenFileNameW {
        lStructSize: std::mem::size_of::<OpenFileNameW>() as u32,
        hwndOwner: owner,
        hInstance: std::ptr::null_mut(),
        lpstrFilter: filter.as_ptr(),
        lpstrCustomFilter: std::ptr::null_mut(),
        nMaxCustFilter: 0,
        nFilterIndex: match format {
            ImageFormat::Png => 1,
            ImageFormat::Jpeg => 2,
            ImageFormat::Webp => 3,
        },
        lpstrFile: file_buffer.as_mut_ptr(),
        nMaxFile: file_buffer.len() as u32,
        lpstrFileTitle: std::ptr::null_mut(),
        nMaxFileTitle: 0,
        lpstrInitialDir: initial_dir_w.as_ptr(),
        lpstrTitle: title_w.as_ptr(),
        Flags: OFN_OVERWRITEPROMPT
            | OFN_HIDEREADONLY
            | OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | OFN_EXPLORER,
        nFileOffset: 0,
        nFileExtension: 0,
        lpstrDefExt: def_ext_w.as_ptr(),
        lCustData: 0,
        lpfnHook: None,
        lpTemplateName: std::ptr::null(),
        pvReserved: std::ptr::null_mut(),
        dwReserved: 0,
        FlagsEx: 0,
    };

    if !owner.is_null() {
        // Dialog modal milik editor dan dibuka di depan:
        // bawa pemilik ke foreground dulu agar dialog tidak
        // pernah tersembunyi di belakang jendela lain.
        // SAFETY: owner terverifikasi jendela proses ini.
        unsafe {
            SetForegroundWindow(owner);
        }
    }
    // SAFETY: `ofn` and every buffer it points to outlive the call; the
    // dialog writes at most nMaxFile wide chars into file_buffer.
    let picked = unsafe { GetSaveFileNameW(&mut ofn) };
    if picked != 0 {
        let end = file_buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(file_buffer.len());
        let path = String::from_utf16_lossy(&file_buffer[..end]);
        if path.trim().is_empty() {
            return SaveDialogResult::Cancelled;
        }
        return SaveDialogResult::Picked(PathBuf::from(path));
    }
    // SAFETY: plain query, no arguments.
    let error = unsafe { CommDlgExtendedError() };
    if error == 0 {
        // User pressed Cancel / closed the dialog: not an error.
        SaveDialogResult::Cancelled
    } else {
        SaveDialogResult::Failed(format!(
            "{} {error:#x}",
            crate::app::pick(language, "kode dialog", "dialog code")
        ))
    }
}

// ---------------------------------------------------------------------------
// Bars: top (tools + actions), sub (contextual), status
// ---------------------------------------------------------------------------

impl ImageEditorApp {
    /// Tombol aksi editor dengan efek 4-state penuh (master 3.4),
    /// digambar manual karena `egui::Button::fill` menimpa hover:
    /// normal / hover tint+border aksen / pressed lebih gelap /
    /// focus ring keyboard / disabled redup tegas + not-allowed.
    /// `kind`: 0 sekunder, 1 primer/terpilih teal, 3 hijau
    /// "✓ Tersalin!". Mengembalikan true bila diklik.
    #[allow(clippy::too_many_arguments)]
    fn action_button(
        &self,
        ui: &mut egui::Ui,
        label: &str,
        size: egui::Vec2,
        kind: u8,
        enabled: bool,
        tooltip: &str,
    ) -> bool {
        let pal = palette(ui.visuals().dark_mode);
        let sense = if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(size, sense);
        let hovered = enabled && response.hovered();
        let pressed = enabled && response.is_pointer_button_down_on();
        let green = egui::Color32::from_rgb(0x15, 0x80, 0x3D);
        let mix = |a: egui::Color32, b: egui::Color32, amount: f32| {
            let channel = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * amount).round() as u8;
            egui::Color32::from_rgb(
                channel(a.r(), b.r()),
                channel(a.g(), b.g()),
                channel(a.b(), b.b()),
            )
        };
        let (base_fill, base_text, accent) = match kind {
            1 => (TEAL, egui::Color32::WHITE, TEAL),
            3 => (green, egui::Color32::WHITE, green),
            _ => (pal.surface, pal.text, TEAL_ACCENT),
        };
        let (fill, text_color, border, border_width) = if !enabled {
            (
                pal.bg,
                pal.muted.gamma_multiply(0.45),
                pal.border.gamma_multiply(0.6),
                1.0,
            )
        } else if pressed {
            let fill = match kind {
                1 | 3 => mix(base_fill, egui::Color32::BLACK, 0.25),
                _ => pal.border,
            };
            (fill, base_text, accent, 1.5)
        } else if hovered {
            let fill = match kind {
                1 | 3 => mix(base_fill, egui::Color32::WHITE, 0.14),
                _ => pal.bg,
            };
            (fill, base_text, accent, 1.5)
        } else {
            (
                base_fill,
                base_text,
                if kind == 0 { pal.border } else { base_fill },
                1.0,
            )
        };
        let painter = ui.painter();
        painter.rect_filled(rect, egui::CornerRadius::same(8), fill);
        painter.rect_stroke(
            rect,
            egui::CornerRadius::same(8),
            egui::Stroke::new(border_width, border),
            egui::StrokeKind::Inside,
        );
        if enabled && response.has_focus() {
            painter.rect_stroke(
                rect.expand(2.0),
                egui::CornerRadius::same(9),
                egui::Stroke::new(2.0, accent),
                egui::StrokeKind::Outside,
            );
        }
        let galley = painter.layout_no_wrap(
            label.to_string(),
            egui::FontId::new(
                if kind == 1 || kind == 3 { 15.0 } else { 14.5 },
                egui::FontFamily::Proportional,
            ),
            text_color,
        );
        painter.galley(
            egui::pos2(
                rect.center().x - galley.size().x / 2.0,
                rect.center().y - galley.size().y / 2.0 + if pressed { 1.0 } else { 0.0 },
            ),
            galley,
            text_color,
        );
        enabled
            && response
                .on_hover_cursor(if enabled {
                    egui::CursorIcon::PointingHand
                } else {
                    egui::CursorIcon::NotAllowed
                })
                .on_hover_text(tooltip)
                .clicked()
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let pal = palette(ui.visuals().dark_mode);
        egui::Panel::top("editor-top-bar")
            .exact_size(52.0)
            .frame(
                egui::Frame::new()
                    .fill(pal.surface)
                    .inner_margin(egui::Margin::symmetric(10, 6)),
            )
            .show(ui, |ui| {
                // RC9 fix 1024px: layout kompak (jarak/ikon lebih
                // kecil, Crop ikon saja) membuat Menu Utama +
                // semua alat + Undo/Redo/Pin + Salin/Simpan
                // Sebagai/Simpan muat utuh tanpa overlap di
                // 1024 px. ScrollArea horizontal hanya pengaman
                // terakhir bila jendela di-restore di bawah
                // kebutuhan layout kompak, bukan solusi utama.
                let available = (ui.ctx().content_rect().width() - 20.0).max(0.0);
                let mut layout = EditorTopBarLayout::for_available_width(available);
                // RC12 B18-N5: anggaran lebar tombol dulu angka tetap, jadi
                // label yang lebih lebar dari anggaran tergambar keluar kotak
                // pada jendela 992 px. Ukur galley aktual frame ini, lalu
                // naikkan anggaran. Tombol hanya boleh membesar.
                let copy_label = crate::app::text(&self.language, "copy");
                let copied_label =
                    self.copied
                        .label_lang(self.frame_now_ms, copy_label, &self.language);
                let measure = |text: &str, size: f32| -> f32 {
                    ui.painter()
                        .layout_no_wrap(
                            text.to_owned(),
                            egui::FontId::new(size, egui::FontFamily::Proportional),
                            egui::Color32::WHITE,
                        )
                        .size()
                        .x
                };
                layout.widen_to_fit(TopBarLabelWidths {
                    menu: measure(crate::app::text(&self.language, "main_menu"), 14.5),
                    save: measure(crate::app::text(&self.language, "save"), 15.0),
                    save_as: measure(crate::app::text(&self.language, "save_as"), 14.5),
                    copy: measure(copy_label, 14.5),
                    copied: measure(copied_label, 15.0),
                });
                layout.shrink_to_fit(available);
                if available < layout.required_content_width(true) {
                    egui::ScrollArea::horizontal()
                        .auto_shrink([false, true])
                        .show(ui, |ui| self.top_bar_contents(ui, layout));
                } else {
                    self.top_bar_contents(ui, layout);
                }
            });
    }

    fn top_bar_contents(&mut self, ui: &mut egui::Ui, layout: EditorTopBarLayout) {
        ui.horizontal_centered(|ui| {
            // Gap antar kontrol 8 px normal, 4 px kompak
            // (1024 px) agar tidak ada kontrol tertimpa.
            ui.spacing_mut().item_spacing.x = layout.spacing;
            if self.action_button(
                ui,
                crate::app::text(&self.language, "main_menu"),
                egui::vec2(layout.menu_width, 38.0),
                0,
                true,
                self.t(
                    "Kembali ke Menu Utama (Alt+Left)",
                    "Back to Main Menu (Alt+Left)",
                ),
            ) {
                let ctx = ui.ctx().clone();
                self.request_back_to_hub(&ctx);
            }
            ui.separator();
            self.tool_button(ui, EditorTool::Select, layout.tool_width);
            self.crop_button(ui, layout.crop_width);
            self.tool_button(ui, EditorTool::Arrow, layout.tool_width);
            self.tool_button(ui, EditorTool::Line, layout.tool_width);
            self.tool_button(ui, EditorTool::Rectangle, layout.tool_width);
            self.tool_button(ui, EditorTool::Ellipse, layout.tool_width);
            self.tool_button(ui, EditorTool::Pen, layout.tool_width);
            self.tool_button(ui, EditorTool::Highlighter, layout.tool_width);
            self.blur_button(ui, layout.tool_width);
            self.tool_button(ui, EditorTool::Text, layout.tool_width);
            self.tool_button(ui, EditorTool::Number, layout.tool_width);
            ui.separator();
            let can_undo = self.crop.is_none() && self.document.can_undo();
            let can_redo = self.crop.is_none() && self.document.can_redo();
            if self.icon_button(
                ui,
                Icon::Undo,
                layout.icon_width,
                can_undo,
                self.t("Urungkan (Ctrl+Z)", "Undo (Ctrl+Z)"),
            ) {
                let ctx = ui.ctx().clone();
                self.undo(&ctx);
            }
            if self.icon_button(
                ui,
                Icon::Redo,
                layout.icon_width,
                can_redo,
                self.t("Ulangi (Ctrl+Y)", "Redo (Ctrl+Y)"),
            ) {
                let ctx = ui.ctx().clone();
                self.redo(&ctx);
            }
            // RC9 5.4: Pin ikon kecil di toolbar Editor
            // (Sematkan dihapus dari Hub utama).
            if self.icon_button(
                ui,
                Icon::Pin,
                layout.icon_width,
                true,
                self.t(
                    "Sematkan gambar selalu di atas jendela lain",
                    "Pin the image always on top of other windows",
                ),
            ) {
                self.pin_current_image();
            }
            // Right side, visual order: Salin | Simpan Sebagai | Simpan.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = layout.spacing;
                if self.action_button(
                    ui,
                    crate::app::text(&self.language, "save"),
                    egui::vec2(layout.save_width, 38.0),
                    1,
                    true,
                    self.t("Simpan (Ctrl+S)", "Save (Ctrl+S)"),
                ) {
                    self.save(false);
                }
                if self.action_button(
                    ui,
                    crate::app::text(&self.language, "save_as"),
                    egui::vec2(layout.save_as_width, 38.0),
                    0,
                    true,
                    self.t("Simpan Sebagai (Ctrl+Shift+S)", "Save As (Ctrl+Shift+S)"),
                ) {
                    self.save(true);
                }
                // Master 3.3: hijau "✓ Tersalin!" 1,8 detik.
                let copied_active = self.copied.is_active(self.frame_now_ms);
                if self.action_button(
                    ui,
                    self.copied.label_lang(
                        self.frame_now_ms,
                        crate::app::text(&self.language, "copy"),
                        &self.language,
                    ),
                    egui::vec2(
                        if copied_active {
                            layout.copy_copied_width
                        } else {
                            layout.copy_width
                        },
                        38.0,
                    ),
                    if copied_active { 3 } else { 0 },
                    true,
                    self.t("Salin ke clipboard (Ctrl+C)", "Copy to clipboard (Ctrl+C)"),
                ) {
                    self.copy_to_clipboard();
                }
            });
        });
    }

    fn tool_button(&mut self, ui: &mut egui::Ui, tool: EditorTool, width: f32) {
        let selected = self.tool == tool;
        let tooltip = format!("{} ({})", tool.label_lang(&self.language), tool.shortcut());
        if self.paint_tool_button(ui, tool, selected, width, &tooltip) {
            self.switch_tool(tool);
        }
    }

    /// Crop gets a wide, labelled button so it cannot be missed;
    /// in the compact (1024 px) layout it is icon-only, with the
    /// same tooltip, so the whole top bar fits without overlap.
    fn crop_button(&mut self, ui: &mut egui::Ui, width: f32) {
        let selected = self.crop.is_some();
        if self.paint_tool_button(
            ui,
            EditorTool::Crop,
            selected,
            width,
            self.t("Crop / Potong (C)", "Crop (C)"),
        ) {
            self.enter_crop();
        }
    }

    /// Blur/Pixelate share one top-bar slot; the sub-bar picks the mode.
    fn blur_button(&mut self, ui: &mut egui::Ui, width: f32) {
        let selected = matches!(self.tool, EditorTool::Blur | EditorTool::Pixelate);
        if self.paint_tool_button(ui, EditorTool::Blur, selected, width, "Blur / Pixelate (B)") {
            let tool = self.last_blur_tool;
            self.switch_tool(tool);
        }
    }

    /// Paints one tool button; returns true when clicked.
    fn paint_tool_button(
        &self,
        ui: &mut egui::Ui,
        tool: EditorTool,
        selected: bool,
        width: f32,
        tooltip: &str,
    ) -> bool {
        let pal = palette(ui.visuals().dark_mode);
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, 40.0), egui::Sense::click());
        let painter = ui.painter();
        let pressed = response.is_pointer_button_down_on();
        let (fill, icon_color) = if selected {
            (TEAL, egui::Color32::WHITE)
        } else if pressed {
            (pal.border, pal.text)
        } else if response.hovered() {
            (pal.bg, pal.text)
        } else {
            (egui::Color32::TRANSPARENT, pal.text)
        };
        painter.rect_filled(rect, egui::CornerRadius::same(8), fill);
        if selected || response.hovered() || pressed {
            painter.rect_stroke(
                rect,
                egui::CornerRadius::same(8),
                egui::Stroke::new(
                    1.5,
                    if selected || pressed {
                        TEAL_ACCENT
                    } else {
                        pal.border
                    },
                ),
                egui::StrokeKind::Inside,
            );
        }
        if response.has_focus() {
            // Ring focus keyboard terpisah dari state terpilih.
            painter.rect_stroke(
                rect.expand(1.5),
                egui::CornerRadius::same(9),
                egui::Stroke::new(2.0, TEAL_ACCENT),
                egui::StrokeKind::Outside,
            );
        }
        // Label "Crop" hanya pada tombol lebar; layout kompak
        // (lebar ikon) menggambar ikon di tengah tanpa label.
        let crop_labelled = tool == EditorTool::Crop && width > 50.0;
        let icon_center = if crop_labelled {
            egui::pos2(rect.left() + 22.0, rect.center().y)
        } else {
            rect.center()
        };
        draw_tool_icon(painter, tool, icon_center, icon_color);
        if crop_labelled {
            painter.text(
                egui::pos2(rect.left() + 40.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                "Crop",
                egui::FontId::new(14.5, egui::FontFamily::Proportional),
                icon_color,
            );
        }
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tooltip)
            .clicked()
    }

    fn icon_button(
        &self,
        ui: &mut egui::Ui,
        icon: Icon,
        width: f32,
        enabled: bool,
        tooltip: &str,
    ) -> bool {
        let pal = palette(ui.visuals().dark_mode);
        let sense = if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 40.0), sense);
        if enabled && response.is_pointer_button_down_on() {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(8), pal.border);
        } else if enabled && response.hovered() {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(8), pal.bg);
        }
        if enabled && response.has_focus() {
            // Ring focus keyboard di luar ikon (master 3.4).
            ui.painter().rect_stroke(
                rect.expand(1.0),
                egui::CornerRadius::same(9),
                egui::Stroke::new(2.0, TEAL_ACCENT),
                egui::StrokeKind::Outside,
            );
        }
        if enabled && (response.hovered() || response.is_pointer_button_down_on()) {
            ui.painter().rect_stroke(
                rect,
                egui::CornerRadius::same(8),
                egui::Stroke::new(1.5, TEAL_ACCENT),
                egui::StrokeKind::Inside,
            );
        }
        // Disabled redup tegas (alpha 0,4) + kursor not-allowed,
        // tetap terbaca sebagai ikon undo/redo.
        let color = if enabled {
            pal.text
        } else {
            pal.muted.gamma_multiply(0.4)
        };
        match icon {
            Icon::Pin => draw_pin_icon(ui.painter(), rect.center(), color),
            Icon::Undo | Icon::Redo => {
                draw_undo_icon(ui.painter(), rect.center(), color, icon == Icon::Redo)
            }
        }
        enabled
            && response
                .on_hover_cursor(if enabled {
                    egui::CursorIcon::PointingHand
                } else {
                    egui::CursorIcon::NotAllowed
                })
                .on_hover_text(tooltip)
                .clicked()
    }

    fn sub_bar(&mut self, ui: &mut egui::Ui) {
        let pal = palette(ui.visuals().dark_mode);
        egui::Panel::top("editor-sub-bar")
            .exact_size(44.0)
            .frame(
                egui::Frame::new()
                    .fill(pal.bg)
                    .inner_margin(egui::Margin::symmetric(10, 5)),
            )
            .show(ui, |ui| {
                // RC9 1.2: ScrollArea horizontal pengaman saat
                // jendela sangat kecil; Hapus Objek/format tidak
                // pernah tertimpa atau keluar layar.
                // Compact sub-bar content fits the 972 px content
                // width of a 992 px window; scroll is only the
                // safety net below that, not a 900-1056 px overlap
                // gap.
                if ui.available_width() < 940.0 {
                    egui::ScrollArea::horizontal()
                        .auto_shrink([false, true])
                        .show(ui, |ui| self.sub_bar_contents(ui));
                } else {
                    self.sub_bar_contents(ui);
                }
            });
    }

    fn sub_bar_contents(&mut self, ui: &mut egui::Ui) {
        // RC11: di 1024x768/1024x744 sub-bar Select + opsi
        // simpan melebihi lebar dan label "Tanya lokasi"
        // terpangkas/tertumpuk. Di bawah 1180 px kontrol
        // dirampingkan (label tetap utuh, tanpa scroll).
        let compact = ui.available_width() < 1180.0;
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = if compact { 6.0 } else { 8.0 };
            if self.crop.is_some() {
                self.crop_sub_bar(ui);
            } else {
                self.tool_sub_bar(ui, compact);
                self.save_options_sub_bar(ui, compact);
            }
        });
    }

    fn crop_sub_bar(&mut self, ui: &mut egui::Ui) {
        let pal = palette(ui.visuals().dark_mode);
        let Some(session) = self.crop else {
            return;
        };
        ui.label(
            egui::RichText::new(self.t("Rasio:", "Ratio:"))
                .size(14.0)
                .color(pal.muted),
        );
        for preset in CropPreset::ALL {
            let selected = session.preset() == preset;
            if self.action_button(
                ui,
                preset.label_lang(&self.language),
                egui::vec2(52.0, 32.0),
                if selected { 1 } else { 0 },
                true,
                self.t("Rasio crop", "Crop ratio"),
            ) && let Some(session) = &mut self.crop
            {
                session.set_preset(preset);
            }
        }
        let (width, height) = session.dimensions_for_rotation(self.document.rotation());
        ui.label(
            egui::RichText::new(format!(
                "{}: {width} × {height} px",
                self.t("Hasil", "Result")
            ))
            .size(14.0)
            .strong()
            .color(pal.text),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if self.action_button(
                ui,
                self.t("Batal", "Cancel"),
                egui::vec2(80.0, 34.0),
                0,
                true,
                self.t("Batal crop (Esc)", "Cancel crop (Esc)"),
            ) {
                self.cancel_crop();
            }
            if self.action_button(
                ui,
                self.t("Terapkan Crop", "Apply Crop"),
                egui::vec2(140.0, 34.0),
                1,
                true,
                self.t("Terapkan crop (Enter)", "Apply crop (Enter)"),
            ) {
                let ctx = ui.ctx().clone();
                self.apply_crop(&ctx);
            }
            if self.document.crop().is_some()
                && self.action_button(
                    ui,
                    self.t("Hapus Crop", "Remove Crop"),
                    egui::vec2(104.0, 34.0),
                    0,
                    true,
                    self.t("Kembalikan gambar penuh", "Restore the full image"),
                )
            {
                self.document.set_crop(None);
                self.crop = Some(CropSession::new(self.base.width, self.base.height, None));
                let ctx = ui.ctx().clone();
                self.mark_dirty(&ctx);
            }
        });
    }

    /// RC9 1.3: tombol warna aktif membuka popup grid 16 preset
    /// dan "Warna Lain..." (slider Merah/Hijau/Biru, tanpa label
    /// teknis U8/RGB mentah sebagai antarmuka utama), di samping
    /// tombol pipet (eyedropper) dengan preview warna real-time.
    fn color_controls(&mut self, ui: &mut egui::Ui, pal: &Palette, compact: bool) {
        let current = self.settings.color;
        let (rect, response) = ui.allocate_exact_size(egui::vec2(36.0, 32.0), egui::Sense::click());
        let painter = ui.painter();
        painter.rect_filled(rect, egui::CornerRadius::same(7), editor_to_egui(current));
        painter.rect_stroke(
            rect,
            egui::CornerRadius::same(7),
            egui::Stroke::new(
                if response.hovered() || response.has_focus() {
                    2.0
                } else {
                    1.0
                },
                if response.hovered() || response.has_focus() {
                    TEAL_ACCENT
                } else {
                    pal.border
                },
            ),
            egui::StrokeKind::Inside,
        );
        let response = response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(self.t(
                "Warna objek baru / objek terpilih",
                "Colour of new / selected objects",
            ));
        if !compact {
            ui.label(
                egui::RichText::new(self.t("Warna", "Colour"))
                    .size(14.0)
                    .color(pal.muted),
            );
        }
        let mut picked: Option<EditorColor> = None;
        let mut show_custom = self.show_custom_color;
        let mut custom = [current.r, current.g, current.b];
        let mut custom_changed = false;
        // Draft #HEX mengikuti warna aktif selama tidak sedang
        // diketik, jadi popup utama selalu menunjukkan kode
        // warna sekarang (S055).
        let mut hex_draft = if self.subbar_text_focused || self.hex_error {
            self.hex_input.clone()
        } else {
            format!("#{:02X}{:02X}{:02X}", current.r, current.g, current.b)
        };
        let mut hex_focused = false;
        let mut hex_error = self.hex_error;
        let picker_alpha = self.picker_alpha.round().clamp(0.0, 255.0) as u8;
        let mut alpha = self.picker_alpha;
        let mut remembered_hue = self.picker_hue;
        let mut cancel_custom = false;
        let recent = self.recent_colors.clone();
        let pal2 = pal;
        let lang = self.language.clone();
        let mut popup = egui::Popup::menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        if self.ci_scene.as_deref() == Some("color-picker") {
            // Scene screenshot CI: popup + HSV + #HEX terbuka.
            popup = popup.open(true);
        }
        popup.show(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            for row in COLOR_PRESETS.chunks(4) {
                ui.horizontal(|ui| {
                    for &(r, g, b) in row {
                        let (swatch, swatch_response) =
                            ui.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::click());
                        let active = current.r == r && current.g == g && current.b == b;
                        let painter = ui.painter();
                        painter.rect_filled(
                            swatch,
                            egui::CornerRadius::same(6),
                            egui::Color32::from_rgb(r, g, b),
                        );
                        painter.rect_stroke(
                            swatch,
                            egui::CornerRadius::same(6),
                            egui::Stroke::new(
                                if active { 3.0 } else { 1.0 },
                                if active {
                                    TEAL_ACCENT
                                } else {
                                    egui::Color32::from_rgb(0x9C, 0xA3, 0xAF)
                                },
                            ),
                            egui::StrokeKind::Inside,
                        );
                        if swatch_response
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(format!("#{r:02X}{g:02X}{b:02X}"))
                            .clicked()
                        {
                            // Presets keep the chosen opacity instead
                            // of resetting it to fully opaque.
                            picked = Some(EditorColor::rgba(r, g, b, picker_alpha));
                        }
                    }
                });
            }
            ui.separator();
            // #HEX di popup utama (S055), bukan tersembunyi
            // di dalam Warna Lain.
            ui.horizontal(|ui| {
                ui.label("#HEX");
                let resp = ui.add_sized(
                    egui::vec2(96.0, 28.0),
                    egui::TextEdit::singleline(&mut hex_draft).hint_text("#RRGGBB"),
                );
                hex_focused = resp.has_focus();
                if resp.changed() {
                    hex_error = false;
                }
                // Enter in the HEX field applies it, same as the
                // Apply button; invalid input shows an error and
                // keeps the typed text instead of failing silently.
                let enter_pressed =
                    resp.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                let apply_clicked = ui
                    .button(crate::app::pick(&lang, "Terapkan", "Apply"))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked();
                if apply_clicked || enter_pressed {
                    match parse_hex_color(&hex_draft) {
                        Some((r, g, b)) => {
                            hex_error = false;
                            picked = Some(EditorColor::rgba(r, g, b, picker_alpha));
                        }
                        None => hex_error = true,
                    }
                }
            });
            if hex_error {
                ui.label(
                    egui::RichText::new(crate::app::pick(
                        &lang,
                        "Kode HEX tidak valid, pakai #RRGGBB",
                        "Invalid HEX code, use #RRGGBB",
                    ))
                    .size(12.0)
                    .color(egui::Color32::from_rgb(0xDC, 0x26, 0x26)),
                );
            }
            ui.label(
                egui::RichText::new(crate::app::pick(
                    &lang,
                    "Kode warna, mis. #14B8A6",
                    "Colour code, e.g. #14B8A6",
                ))
                .size(12.0)
                .color(pal2.muted),
            );
            if ui
                .button(crate::app::pick(&lang, "Warna Lain...", "More Colours..."))
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                show_custom = !show_custom;
            }
            if !recent.is_empty() {
                ui.label(crate::app::pick(&lang, "Terakhir dipakai", "Recently used"));
                ui.horizontal(|ui| {
                    for color in &recent {
                        let (swatch, resp) =
                            ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
                        ui.painter().rect_filled(
                            swatch,
                            egui::CornerRadius::same(5),
                            editor_to_egui(*color),
                        );
                        if resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(format!(
                                "#{:02X}{:02X}{:02X}",
                                color.r, color.g, color.b
                            ))
                            .clicked()
                        {
                            picked = Some(*color);
                        }
                    }
                });
            }
            if show_custom {
                // RC10: kotak gradien HSV 2D (S horizontal, V vertikal).
                let (raw_hue, sat, val) = rgb_to_hsv(custom[0], custom[1], custom[2]);
                // Grey/black carry no hue; keep the last chosen hue
                // so dragging saturation back up does not snap to red.
                let hue = if sat > 0.01 && val > 0.01 {
                    raw_hue
                } else {
                    remembered_hue
                };
                let (box_rect, box_resp) =
                    ui.allocate_exact_size(egui::vec2(168.0, 112.0), egui::Sense::click_and_drag());
                {
                    let painter = ui.painter();
                    let cols = 28;
                    let rows = 18;
                    for row in 0..rows {
                        for col in 0..cols {
                            let s_v = col as f32 / (cols - 1) as f32;
                            let v_v = 1.0 - row as f32 / (rows - 1) as f32;
                            let (r, g, b) = hsv_to_rgb(hue, s_v, v_v);
                            let cell = egui::Rect::from_min_size(
                                egui::pos2(
                                    box_rect.left() + col as f32 * box_rect.width() / cols as f32,
                                    box_rect.top() + row as f32 * box_rect.height() / rows as f32,
                                ),
                                egui::vec2(
                                    box_rect.width() / cols as f32 + 1.0,
                                    box_rect.height() / rows as f32 + 1.0,
                                ),
                            );
                            painter.rect_filled(
                                cell,
                                egui::CornerRadius::ZERO,
                                egui::Color32::from_rgb(r, g, b),
                            );
                        }
                    }
                    let marker = egui::pos2(
                        box_rect.left() + sat * box_rect.width(),
                        box_rect.top() + (1.0 - val) * box_rect.height(),
                    );
                    painter.circle_stroke(
                        marker,
                        6.0,
                        egui::Stroke::new(2.0, egui::Color32::WHITE),
                    );
                    painter.circle_stroke(
                        marker,
                        7.5,
                        egui::Stroke::new(1.0, egui::Color32::BLACK),
                    );
                }
                if (box_resp.dragged() || box_resp.clicked())
                    && let Some(pos) = box_resp.interact_pointer_pos()
                {
                    let s_v = ((pos.x - box_rect.left()) / box_rect.width()).clamp(0.0, 1.0);
                    let v_v = 1.0 - ((pos.y - box_rect.top()) / box_rect.height()).clamp(0.0, 1.0);
                    let (r, g, b) = hsv_to_rgb(hue, s_v, v_v);
                    custom = [r, g, b];
                    custom_changed = true;
                }
                // Slider Hue gradien pelangi.
                let (hue_rect, hue_resp) =
                    ui.allocate_exact_size(egui::vec2(168.0, 18.0), egui::Sense::click_and_drag());
                {
                    let painter = ui.painter();
                    for i in 0..56 {
                        let (r, g, b) = hsv_to_rgb(i as f32 * 360.0 / 56.0, 1.0, 1.0);
                        let x = hue_rect.left() + i as f32 * hue_rect.width() / 56.0;
                        painter.rect_filled(
                            egui::Rect::from_min_size(
                                egui::pos2(x, hue_rect.top()),
                                egui::vec2(hue_rect.width() / 56.0 + 1.0, hue_rect.height()),
                            ),
                            egui::CornerRadius::ZERO,
                            egui::Color32::from_rgb(r, g, b),
                        );
                    }
                    let mx = hue_rect.left() + hue / 360.0 * hue_rect.width();
                    painter.rect_stroke(
                        egui::Rect::from_center_size(
                            egui::pos2(mx, hue_rect.center().y),
                            egui::vec2(8.0, 22.0),
                        ),
                        egui::CornerRadius::same(3),
                        egui::Stroke::new(2.0, egui::Color32::WHITE),
                        egui::StrokeKind::Outside,
                    );
                }
                if (hue_resp.dragged() || hue_resp.clicked())
                    && let Some(pos) = hue_resp.interact_pointer_pos()
                {
                    let new_hue =
                        ((pos.x - hue_rect.left()) / hue_rect.width()).clamp(0.0, 1.0) * 360.0;
                    remembered_hue = new_hue;
                    let (r, g, b) = hsv_to_rgb(new_hue, sat.max(0.01), val.max(0.01));
                    custom = [r, g, b];
                    custom_changed = true;
                }
                for (index, label) in ["R", "G", "B"].iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add_sized(egui::vec2(20.0, 24.0), egui::Label::new(*label));
                        let mut v = custom[index] as f32;
                        let (changed, _) = contrast_slider(ui, pal2, &mut v, 0.0, 255.0, 110.0);
                        if changed {
                            custom[index] = v.round().clamp(0.0, 255.0) as u8;
                            custom_changed = true;
                        }
                        ui.label(format!("{}", custom[index]));
                    });
                }
                ui.horizontal(|ui| {
                    ui.add_sized(
                        egui::vec2(52.0, 24.0),
                        egui::Label::new(crate::app::pick(&lang, "Opasitas", "Opacity")),
                    );
                    let (changed, _) = contrast_slider(ui, pal2, &mut alpha, 0.0, 255.0, 110.0);
                    if changed {
                        custom_changed = true;
                    }
                    ui.label(format!("{:.0}%", alpha / 255.0 * 100.0));
                });
                ui.horizontal(|ui| {
                    if ui
                        .button(crate::app::pick(&lang, "Batal", "Cancel"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        cancel_custom = true;
                    }
                });
            }
        });
        if show_custom && !self.show_custom_color {
            self.color_before_custom = Some(current);
            self.hex_input = format!("#{:02X}{:02X}{:02X}", current.r, current.g, current.b);
        }
        self.show_custom_color = show_custom;
        self.hex_error = hex_error;
        if custom_changed {
            let (h, sat, val) = rgb_to_hsv(custom[0], custom[1], custom[2]);
            if sat > 0.01 && val > 0.01 {
                remembered_hue = h;
            }
        }
        self.picker_hue = remembered_hue;
        self.hex_input = hex_draft;
        self.subbar_text_focused = hex_focused;
        self.picker_alpha = alpha;
        if cancel_custom {
            let ctx = ui.ctx().clone();
            egui::Popup::close_all(&ctx);
            self.show_custom_color = false;
            if let Some(previous) = self.color_before_custom.take() {
                self.apply_picked_color(previous, &ctx);
            }
        } else if let Some(color) = picked {
            let ctx = ui.ctx().clone();
            egui::Popup::close_all(&ctx);
            self.apply_picked_color(color, &ctx);
        } else if custom_changed {
            let ctx = ui.ctx().clone();
            self.apply_picked_color(
                EditorColor::rgba(
                    custom[0],
                    custom[1],
                    custom[2],
                    alpha.round().clamp(0.0, 255.0) as u8,
                ),
                &ctx,
            );
        }
        // Pipet: klik lalu klik kanvas mengambil warna asli.
        let eyedropper_label = if self.eyedropper_active {
            if compact {
                self.t("Klik…", "Click…")
            } else {
                self.t("Klik gambar...", "Click the image...")
            }
        } else {
            self.t("Pipet", "Eyedropper")
        };
        if self.action_button(
            ui,
            eyedropper_label,
            egui::vec2(
                if self.eyedropper_active {
                    if compact { 76.0 } else { 118.0 }
                } else if compact {
                    60.0
                } else {
                    76.0
                },
                32.0,
            ),
            if self.eyedropper_active { 1 } else { 0 },
            true,
            self.t(
                "Ambil warna dari gambar (klik pipet, lalu klik titik di gambar; Esc batal)",
                "Pick a colour from the image (click the eyedropper, then click a point; Esc cancels)",
            ),
        ) {
            self.eyedropper_active = !self.eyedropper_active;
            self.eyedropper_preview = None;
            if self.eyedropper_active {
                self.set_status(
                    self.t(
                        "Klik titik di gambar untuk mengambil warnanya",
                        "Click a point in the image to pick its colour",
                    ),
                    false,
                );
            }
        }
        if self.eyedropper_active
            && let Some(preview) = self.eyedropper_preview
        {
            let (rect, swatch_response) =
                ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
            swatch_response.on_hover_text(format!(
                "#{:02X}{:02X}{:02X}",
                preview.r, preview.g, preview.b
            ));
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(6), editor_to_egui(preview));
            ui.painter().rect_stroke(
                rect,
                egui::CornerRadius::same(6),
                egui::Stroke::new(1.0, pal.border),
                egui::StrokeKind::Inside,
            );
            // Compact: swatch only, so the sub-bar cannot overflow
            // at 992 px; the hex value is in the tooltip.
            if !compact {
                ui.label(
                    egui::RichText::new(format!(
                        "#{:02X}{:02X}{:02X}",
                        preview.r, preview.g, preview.b
                    ))
                    .size(13.0)
                    .color(pal.text),
                );
            }
        }
    }

    fn tool_sub_bar(&mut self, ui: &mut egui::Ui, compact: bool) {
        let pal = palette(ui.visuals().dark_mode);
        let lang = self.language.clone();
        // RC9 1.3: preset swatches + Warna Lain... + eyedropper.
        self.color_controls(ui, &pal, compact);
        ui.separator();

        match self.tool {
            EditorTool::Select => {
                // RC9 1.2: teks petunjuk panjang dihapus dari
                // sub-bar (mendorong Hapus Objek tertimpa format);
                // petunjuk singkat ada di tooltip tiap tombol.
                if self.action_button(
                    ui,
                    if compact {
                        "↻ 90°"
                    } else {
                        self.t("Putar 90°", "Rotate 90°")
                    },
                    egui::vec2(if compact { 56.0 } else { 88.0 }, 32.0),
                    0,
                    true,
                    self.t("Putar gambar 90 derajat", "Rotate image 90 degrees"),
                ) {
                    self.document.rotate_cw();
                    let ctx = ui.ctx().clone();
                    self.mark_dirty(&ctx);
                }
                if self.action_button(
                    ui,
                    "Flip H",
                    egui::vec2(if compact { 52.0 } else { 68.0 }, 32.0),
                    0,
                    true,
                    self.t("Balik horizontal", "Flip horizontally"),
                ) {
                    self.document.toggle_flip_horizontal();
                    let ctx = ui.ctx().clone();
                    self.mark_dirty(&ctx);
                }
                if self.action_button(
                    ui,
                    "Flip V",
                    egui::vec2(if compact { 52.0 } else { 68.0 }, 32.0),
                    0,
                    true,
                    self.t("Balik vertikal", "Flip vertically"),
                ) {
                    self.document.toggle_flip_vertical();
                    let ctx = ui.ctx().clone();
                    self.mark_dirty(&ctx);
                }
                let has_selection = self.document.selection().is_some();
                if self.action_button(
                    ui,
                    if compact {
                        self.t("Hapus", "Delete")
                    } else {
                        self.t("Hapus Objek", "Delete Object")
                    },
                    egui::vec2(if compact { 64.0 } else { 112.0 }, 32.0),
                    0,
                    has_selection,
                    self.t(
                        "Hapus objek terpilih (Delete)",
                        "Delete selected object (Delete)",
                    ),
                ) && self.document.delete_selected()
                {
                    let ctx = ui.ctx().clone();
                    self.mark_objects_dirty(&ctx);
                }
                if self.action_button(
                    ui,
                    "⧉",
                    egui::vec2(if compact { 30.0 } else { 40.0 }, 32.0),
                    0,
                    has_selection,
                    self.t("Duplikat objek (Ctrl+D)", "Duplicate object (Ctrl+D)"),
                ) && self.document.duplicate_selected().is_some()
                {
                    let ctx = ui.ctx().clone();
                    self.mark_objects_dirty(&ctx);
                }
                if self.action_button(
                    ui,
                    "↑",
                    egui::vec2(if compact { 26.0 } else { 34.0 }, 32.0),
                    0,
                    has_selection,
                    self.t("Layer naik (PageUp)", "Bring forward (PageUp)"),
                ) && self.document.move_selected_layer(1)
                {
                    let ctx = ui.ctx().clone();
                    self.mark_objects_dirty(&ctx);
                }
                if self.action_button(
                    ui,
                    "↓",
                    egui::vec2(if compact { 26.0 } else { 34.0 }, 32.0),
                    0,
                    has_selection,
                    self.t("Layer turun (PageDown)", "Send backward (PageDown)"),
                ) && self.document.move_selected_layer(-1)
                {
                    let ctx = ui.ctx().clone();
                    self.mark_objects_dirty(&ctx);
                }
                // RC10: stempel vektor di tengah gambar.
                let mut stamp_pick: Option<StampKind> = None;
                egui::ComboBox::from_id_salt("editor-stamp")
                    .width(if compact { 76.0 } else { 96.0 })
                    .selected_text(self.t("Stempel", "Stamp"))
                    .show_ui(ui, |ui| {
                        for kind in [
                            StampKind::Check,
                            StampKind::Cross,
                            StampKind::Star,
                            StampKind::Exclaim,
                            StampKind::Callout,
                        ] {
                            if ui.selectable_label(false, kind.label_lang(&lang)).clicked() {
                                stamp_pick = Some(kind);
                            }
                        }
                    })
                    .response
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if let Some(kind) = stamp_pick {
                    let (w, h) = self.document.document_dimensions();
                    self.document.add_stamp(
                        kind,
                        Point::new(w as f32 / 2.0, h as f32 / 2.0),
                        self.settings.color,
                    );
                    let ctx = ui.ctx().clone();
                    self.mark_objects_dirty(&ctx);
                }
            }
            EditorTool::Text => {
                // Master 3.10: menulis langsung di kanvas (klik
                // titik mana pun); sub-bar hanya warna (kiri),
                // ukuran, dan latar — tidak ada kotak Teks: lagi.
                // RC9 1.2: tanpa teks petunjuk panjang di sub-bar.
                let mut edited = false;
                if ui
                    .checkbox(
                        &mut self.settings.text_background,
                        crate::app::pick(&lang, "Latar", "Background"),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(self.t("Latar di belakang teks", "Background behind the text"))
                    .changed()
                {
                    edited = true;
                }
                ui.label(
                    egui::RichText::new(self.t("Ukuran", "Size"))
                        .size(14.0)
                        .color(pal.muted),
                );
                // Trek kontras sama seperti slider Kualitas/
                // Tebal; slider bawaan egui thumb kapsul putih
                // di trek terang hampir tak terlihat (temuan
                // screenshot CI slider Ukuran).
                let (slider_changed, _) = contrast_slider(
                    ui,
                    &pal,
                    &mut self.settings.font_size,
                    14.0,
                    72.0,
                    if compact { 72.0 } else { 100.0 },
                );
                if slider_changed {
                    edited = true;
                }
                ui.label(
                    egui::RichText::new(format!("{:.0}", self.settings.font_size))
                        .size(14.0)
                        .color(pal.text),
                );
                if self.action_button(
                    ui,
                    if compact {
                        self.t("Gaya", "Style")
                    } else {
                        self.t("Gaya Teks", "Text Style")
                    },
                    egui::vec2(if compact { 56.0 } else { 92.0 }, 32.0),
                    if self.show_text_style { 1 } else { 0 },
                    true,
                    self.t(
                        "Font, tebal, miring, garis bawah, stroke, bayangan, latar",
                        "Font, bold, italic, underline, stroke, shadow, background",
                    ),
                ) {
                    self.show_text_style = !self.show_text_style;
                }
                if self.show_text_style {
                    self.text_style_popup(ui, &pal);
                }
                if edited && self.document.selected_text().is_some() {
                    // Saat inline aktif draft kanvas yang berlaku.
                    if let Some(edit) = &self.inline_text {
                        self.settings.text = edit.draft.clone();
                    }
                    self.apply_text_draft_live(ui.ctx());
                }
            }
            EditorTool::Blur | EditorTool::Pixelate => {
                for (tool, label) in [
                    (EditorTool::Blur, "Blur"),
                    (EditorTool::Pixelate, "Pixelate"),
                ] {
                    let selected = self.tool == tool;
                    if self.action_button(
                        ui,
                        label,
                        egui::vec2(if compact { 72.0 } else { 80.0 }, 32.0),
                        if selected { 1 } else { 0 },
                        true,
                        self.t("Mode sensor area", "Area censor mode"),
                    ) {
                        self.switch_tool(tool);
                    }
                }
                ui.label(
                    egui::RichText::new(self.t("Kekuatan", "Strength"))
                        .size(14.0)
                        .color(pal.muted),
                );
                if self.tool == EditorTool::Blur {
                    let mut radius = self.settings.blur_radius as f32;
                    let (changed, _) = contrast_slider(
                        ui,
                        &pal,
                        &mut radius,
                        4.0,
                        32.0,
                        if compact { 72.0 } else { 100.0 },
                    );
                    if changed {
                        self.settings.blur_radius = radius.round().clamp(4.0, 32.0) as u32;
                    }
                    ui.label(
                        egui::RichText::new(format!("{}", self.settings.blur_radius))
                            .size(14.0)
                            .color(pal.text),
                    );
                } else {
                    let mut block = self.settings.pixelate_block as f32;
                    let (changed, _) = contrast_slider(
                        ui,
                        &pal,
                        &mut block,
                        4.0,
                        40.0,
                        if compact { 72.0 } else { 100.0 },
                    );
                    if changed {
                        self.settings.pixelate_block = block.round().clamp(4.0, 40.0) as u32;
                    }
                    ui.label(
                        egui::RichText::new(format!("{}", self.settings.pixelate_block))
                            .size(14.0)
                            .color(pal.text),
                    );
                }
            }
            EditorTool::Number => {
                ui.label(
                    egui::RichText::new(self.t("Ukuran", "Size"))
                        .size(14.0)
                        .color(pal.muted),
                );
                // Slider Ukuran Number: trek kontras, bukan
                // kapsul putih slider bawaan (temuan CI).
                contrast_slider(
                    ui,
                    &pal,
                    &mut self.settings.number_radius,
                    10.0,
                    40.0,
                    if compact { 72.0 } else { 100.0 },
                );
                ui.label(
                    egui::RichText::new(format!("{:.0}", self.settings.number_radius))
                        .size(14.0)
                        .color(pal.text),
                );
            }
            EditorTool::Rectangle | EditorTool::Ellipse => {
                self.thickness_slider(ui, &pal);
                ui.checkbox(
                    &mut self.settings.filled,
                    crate::app::pick(&lang, "Isi", "Fill"),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            }
            _ => {
                self.thickness_slider(ui, &pal);
            }
        }
    }

    fn text_style_popup(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let lang = self.language.clone();
        let mut changed = false;
        let mut style = self.settings.text_style;
        egui::Window::new(crate::app::pick(&lang, "Gaya Teks", "Text Style"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::LEFT_TOP, egui::vec2(12.0, 104.0))
            .show(ui.ctx(), |ui| {
                ui.horizontal(|ui| {
                    ui.label(crate::app::pick(&lang, "Font", "Font"));
                    egui::ComboBox::from_id_salt("text-font")
                        .width(130.0)
                        .selected_text(style.family.label())
                        .show_ui(ui, |ui| {
                            for family in [FontFamily::Sans, FontFamily::Serif, FontFamily::Mono] {
                                if ui
                                    .selectable_value(&mut style.family, family, family.label())
                                    .clicked()
                                {
                                    changed = true;
                                }
                            }
                        });
                });
                ui.horizontal(|ui| {
                    for (flag, label) in [
                        (&mut style.bold, "B"),
                        (&mut style.italic, "I"),
                        (&mut style.underline, "U"),
                    ] {
                        if ui
                            .selectable_label(*flag, label)
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            *flag = !*flag;
                            changed = true;
                        }
                    }
                    ui.separator();
                    for (align, label) in [
                        (TextAlign::Left, "⇤"),
                        (TextAlign::Center, "↔"),
                        (TextAlign::Right, "⇥"),
                    ] {
                        if ui
                            .selectable_label(style.align == align, label)
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            style.align = align;
                            changed = true;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    let mut stroke_on = style.stroke.is_some();
                    if ui
                        .checkbox(&mut stroke_on, "Stroke")
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .changed()
                    {
                        style.stroke = if stroke_on {
                            Some(EditorColor::rgb(0, 0, 0))
                        } else {
                            None
                        };
                        changed = true;
                    }
                    if ui
                        .checkbox(
                            &mut style.shadow,
                            crate::app::pick(&lang, "Bayangan", "Shadow"),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .changed()
                    {
                        changed = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(crate::app::pick(&lang, "Warna latar", "Background colour"));
                    let bg = self.settings.text_bg_color;
                    let (rect, resp) =
                        ui.allocate_exact_size(egui::vec2(30.0, 26.0), egui::Sense::click());
                    ui.painter()
                        .rect_filled(rect, egui::CornerRadius::same(6), editor_to_egui(bg));
                    if resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(crate::app::pick(
                            &lang,
                            "Klik: putih/hitam bergantian; warna bebas lewat picker Warna",
                            "Click: toggle white/black",
                        ))
                        .clicked()
                    {
                        self.settings.text_bg_color = if bg.r > 127 {
                            EditorColor::rgb(0x11, 0x18, 0x27)
                        } else {
                            EditorColor::WHITE
                        };
                        changed = true;
                    }
                    let mut opacity = self.settings.text_bg_color.a as f32;
                    let (c, _) = contrast_slider(ui, pal, &mut opacity, 0.0, 255.0, 90.0);
                    if c {
                        self.settings.text_bg_color.a = opacity.round().clamp(0.0, 255.0) as u8;
                        changed = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Radius");
                    let (c, _) = contrast_slider(ui, pal, &mut style.bg_radius, 0.0, 24.0, 90.0);
                    if c {
                        changed = true;
                    }
                    ui.label(format!("{:.0}", style.bg_radius));
                });
                ui.horizontal(|ui| {
                    ui.label("Padding");
                    let (c, _) = contrast_slider(ui, pal, &mut style.bg_padding, 0.0, 32.0, 90.0);
                    if c {
                        changed = true;
                    }
                    ui.label(format!("{:.0}", style.bg_padding));
                });
            });
        if changed {
            self.settings.text_style = style;
            if self.document.selected_text().is_some() {
                if let Some(edit) = &self.inline_text {
                    self.settings.text = edit.draft.clone();
                }
                self.apply_text_draft_live(ui.ctx());
            }
        }
    }

    fn thickness_slider(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        // Line-weight icon (three strokes) instead of the odd white
        // capsule the slider value box used to draw next to "Tebal".
        let (rect, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
        let painter = ui.painter();
        for (index, width) in [1.0f32, 2.5, 4.5].iter().enumerate() {
            let y = rect.top() + 5.0 + index as f32 * 6.0;
            painter.line_segment(
                [
                    egui::pos2(rect.left() + 2.0, y),
                    egui::pos2(rect.right() - 2.0, y),
                ],
                egui::Stroke::new(*width, pal.text),
            );
        }
        ui.label(
            egui::RichText::new(crate::app::text(&self.language, "thickness"))
                .size(14.0)
                .color(pal.muted),
        );
        let (response_changed, finished) =
            contrast_slider(ui, pal, &mut self.settings.thickness, 1.0, 24.0, 120.0);
        ui.label(
            egui::RichText::new(format!("{:.0}", self.settings.thickness))
                .size(14.0)
                .color(pal.text),
        );
        if response_changed && self.document.selection().is_some() {
            if !self.property_snapshot_taken {
                self.document.record_history_snapshot();
                self.property_snapshot_taken = true;
            }
            self.document
                .set_selected_thickness_live(self.settings.thickness);
            let ctx = ui.ctx().clone();
            self.mark_objects_dirty(&ctx);
        }
        if finished {
            self.property_snapshot_taken = false;
        }
    }

    /// RC9 1.3: satu jalur menerapkan warna pilihan (preset,
    /// Warna Lain..., eyedropper) ke alat + objek terpilih.
    fn apply_picked_color(&mut self, color: EditorColor, ctx: &egui::Context) {
        self.settings.color = color;
        self.picker_alpha = color.a as f32;
        self.recent_colors.retain(|c| *c != color);
        self.recent_colors.insert(0, color);
        self.recent_colors.truncate(8);
        if self.document.selection().is_some() {
            if !self.property_snapshot_taken {
                self.document.record_history_snapshot();
                self.property_snapshot_taken = true;
            }
            self.document.recolor_selected_live(self.settings.color);
            // RC12 B05-N2: warna objek tidak mengubah gambar dasar.
            self.mark_objects_dirty(ctx);
        }
        self.set_status(
            format!(
                "{} #{:02X}{:02X}{:02X}",
                self.t("Warna", "Colour"),
                color.r,
                color.g,
                color.b
            ),
            false,
        );
    }

    /// Typing / Latar / Ukuran edits the selected text object live; one undo
    /// snapshot covers the whole editing session.
    fn apply_text_draft_live(&mut self, ctx: &egui::Context) {
        if self.document.selected_text().is_none() {
            return;
        }
        if !self.text_snapshot_taken {
            self.document.record_history_snapshot();
            self.text_snapshot_taken = true;
        }
        let background = self.settings.text_background_color();
        self.document.update_selected_text_live(
            &self.settings.text.clone(),
            background,
            self.settings.font_size,
        );
        self.document
            .set_selected_text_style_live(self.settings.text_style);
        self.mark_objects_dirty(ctx);
    }

    fn save_options_sub_bar(&mut self, ui: &mut egui::Ui, compact: bool) {
        let lang = self.language.clone();
        let pal = palette(ui.visuals().dark_mode);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = if compact { 6.0 } else { 8.0 };
            // Right-to-left: first added sits furthest right.
            if ui
                .checkbox(
                    &mut self.always_ask_location,
                    if compact {
                        crate::app::pick(&lang, "Tanya", "Ask")
                    } else {
                        crate::app::pick(&lang, "Tanya lokasi", "Ask location")
                    },
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(self.t(
                    "Selalu tanya lokasi saat Simpan",
                    "Always ask where to save",
                ))
                .changed()
            {
                self.persist_save_prefs(None);
            }
            let padding_on = self.document.padding().top > 0;
            if self.action_button(
                ui,
                "Padding",
                egui::vec2(if compact { 64.0 } else { 84.0 }, 32.0),
                if padding_on { 1 } else { 0 },
                true,
                self.t("Padding 24 px + bingkai teal", "24 px padding + teal frame"),
            ) {
                if padding_on {
                    self.document.set_padding(Padding::default());
                } else {
                    self.document.set_padding(
                        Padding::uniform(24, EditorColor::WHITE)
                            .with_frame(2, EditorColor::rgb(0x14, 0xB8, 0xA6)),
                    );
                }
                let ctx = ui.ctx().clone();
                self.mark_dirty(&ctx);
            }
            // Quality only exists for JPEG/WebP.
            match self.format {
                ImageFormat::Jpeg => {
                    // RC9 1.2: trek slider Kualitas kontras jelas
                    // (slider custom yang sama dengan Tebal), bukan
                    // kapsul putih slider bawaan.
                    let mut quality = self.jpeg_quality as f32;
                    let (changed, _) = contrast_slider(
                        ui,
                        &pal,
                        &mut quality,
                        95.0,
                        100.0,
                        if compact { 56.0 } else { 110.0 },
                    );
                    if changed {
                        self.jpeg_quality = quality.round().clamp(95.0, 100.0) as u8;
                        let ctx = ui.ctx().clone();
                        self.schedule_estimate(&ctx);
                    }
                    ui.label(
                        egui::RichText::new(if compact {
                            format!("{}", self.jpeg_quality)
                        } else {
                            format!("{} {}", self.t("Kualitas", "Quality"), self.jpeg_quality)
                        })
                        .size(14.0)
                        .color(pal.muted),
                    )
                    .on_hover_text(self.t("Kualitas JPEG", "JPEG quality"));
                }
                ImageFormat::Webp => {
                    // Honest UI: the WebP encoder is lossless-only,
                    // so this is a checked, disabled indicator, not
                    // a toggle that silently does nothing.
                    self.webp_lossless = true;
                    let mut always_lossless = true;
                    ui.add_enabled(
                        false,
                        egui::Checkbox::new(
                            &mut always_lossless,
                            self.t("Lossless (selalu)", "Lossless (always)"),
                        ),
                    )
                    .on_hover_text(self.t(
                        "WebP selalu lossless; mode lossy tidak tersedia",
                        "WebP is always lossless; no lossy mode",
                    ));
                }
                ImageFormat::Png => {}
            }
            let previous = self.format;
            egui::ComboBox::from_id_salt("editor-format")
                .width(if compact { 68.0 } else { 84.0 })
                .selected_text(match self.format {
                    ImageFormat::Png => "PNG",
                    ImageFormat::Jpeg => "JPEG",
                    ImageFormat::Webp => "WebP",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.format, ImageFormat::Png, "PNG");
                    ui.selectable_value(&mut self.format, ImageFormat::Jpeg, "JPEG");
                    ui.selectable_value(&mut self.format, ImageFormat::Webp, "WebP")
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                })
                .response
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if self.format != previous {
                let ctx = ui.ctx().clone();
                self.schedule_estimate(&ctx);
            }
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let pal = palette(ui.visuals().dark_mode);
        egui::Panel::bottom("editor-status-bar")
            .exact_size(36.0)
            .frame(
                egui::Frame::new()
                    .fill(pal.surface)
                    .inner_margin(egui::Margin::symmetric(10, 4)),
            )
            .show(ui, |ui| {
                // At 992 px each column is ~324 px; the full zoom
                // cluster alone needs more, so compact mode drops
                // the duplicate 100% button (the percent button
                // already jumps to 100%) and shrinks the rest.
                let compact = ui.available_width() < 1180.0;
                ui.columns(3, |columns| {
                    // Left: dimensions + zoom controls.
                    columns[0].horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let (width, height) = self.document.output_dimensions();
                        ui.label(
                            egui::RichText::new(format!("{width} × {height} px"))
                                .size(14.0)
                                .strong()
                                .color(pal.text),
                        );
                        ui.separator();
                        if self.action_button(
                            ui,
                            "−",
                            egui::vec2(if compact { 26.0 } else { 30.0 }, 28.0),
                            0,
                            self.last_effective_scale > 0.101,
                            self.t("Perkecil", "Zoom out"),
                        ) {
                            self.zoom = Some((self.last_effective_scale / 1.25).clamp(0.1, 8.0));
                        }
                        let percent = (self.last_effective_scale * 100.0).round() as i32;
                        if self.action_button(
                            ui,
                            &format!("{percent}%"),
                            egui::vec2(if compact { 52.0 } else { 60.0 }, 28.0),
                            0,
                            true,
                            "Zoom 100%",
                        ) {
                            self.zoom = Some(1.0);
                            self.pan = egui::Vec2::ZERO;
                        }
                        if self.action_button(
                            ui,
                            "+",
                            egui::vec2(if compact { 26.0 } else { 30.0 }, 28.0),
                            0,
                            self.last_effective_scale < 7.99,
                            self.t("Perbesar", "Zoom in"),
                        ) {
                            self.zoom = Some((self.last_effective_scale * 1.25).clamp(0.1, 8.0));
                        }
                        if !compact
                            && self.action_button(
                                ui,
                                "100%",
                                egui::vec2(52.0, 28.0),
                                if self.zoom == Some(1.0) { 1 } else { 0 },
                                true,
                                self.t("Zoom 100% (1:1 tajam)", "Zoom 100% (sharp 1:1)"),
                            )
                        {
                            self.zoom = Some(1.0);
                            self.pan = egui::Vec2::ZERO;
                        }
                        if self.action_button(
                            ui,
                            "Fit",
                            egui::vec2(if compact { 42.0 } else { 48.0 }, 28.0),
                            if self.zoom.is_none() { 1 } else { 0 },
                            true,
                            self.t("Pas ke jendela", "Fit to window"),
                        ) {
                            self.zoom = None;
                            self.pan = egui::Vec2::ZERO;
                        }
                    });
                    // Centre: format + quality + estimated size.
                    columns[1].vertical_centered(|ui| {
                        let estimate = match self.estimate_bytes {
                            Some(bytes) => format!("± {}", format_bytes_id(bytes)),
                            None => self.t("menghitung…", "calculating…").to_string(),
                        };
                        let text = match self.format {
                            ImageFormat::Png => format!("PNG • {estimate}"),
                            ImageFormat::Jpeg => {
                                if compact {
                                    format!("JPEG {} • {estimate}", self.jpeg_quality)
                                } else {
                                    format!(
                                        "JPEG • {} {} • {estimate}",
                                        self.t("Kualitas", "Quality"),
                                        self.jpeg_quality
                                    )
                                }
                            }
                            ImageFormat::Webp => {
                                format!("WebP • Lossless • {estimate}")
                            }
                        };
                        ui.label(egui::RichText::new(text).size(14.0).color(pal.muted));
                    });
                    // Right: status and short path, separate labels.
                    columns[2].with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if !compact && let Some(path) = &self.saved_path {
                                let short = path
                                    .file_name()
                                    .map(|name| name.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(short).size(12.0).color(pal.muted),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(path.display().to_string());
                                ui.separator();
                            }
                            let color = if self.status_is_error {
                                egui::Color32::from_rgb(0xDC, 0x26, 0x26)
                            } else if self.status_is_copied {
                                // Status hijau seirama tombol Salin.
                                egui::Color32::from_rgb(0x15, 0x80, 0x3D)
                            } else {
                                pal.muted
                            };
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&self.status).size(14.0).color(color),
                                )
                                .truncate(),
                            );
                        },
                    );
                });
            });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Icon {
    Undo,
    Redo,
    Pin,
}

/// Vector tool icons (no emoji, no image assets), drawn in a 24 px box.
fn draw_tool_icon(
    painter: &egui::Painter,
    tool: EditorTool,
    center: egui::Pos2,
    color: egui::Color32,
) {
    let stroke = egui::Stroke::new(2.0, color);
    let p = |x: f32, y: f32| center + egui::vec2(x, y);
    match tool {
        EditorTool::Select => {
            let points = [
                p(-6.0, -11.0),
                p(8.0, 3.0),
                p(1.5, 4.0),
                p(5.0, 11.0),
                p(1.5, 12.0),
                p(-2.0, 5.5),
                p(-6.0, 10.0),
                p(-6.0, -11.0),
            ];
            for pair in points.windows(2) {
                painter.line_segment([pair[0], pair[1]], stroke);
            }
        }
        EditorTool::Crop => {
            // Classic crop glyph: two offset corner brackets.
            painter.line_segment([p(-4.0, -11.0), p(-4.0, 7.0)], stroke);
            painter.line_segment([p(-4.0, 7.0), p(11.0, 7.0)], stroke);
            painter.line_segment([p(-11.0, -4.0), p(7.0, -4.0)], stroke);
            painter.line_segment([p(7.0, -4.0), p(7.0, 11.0)], stroke);
        }
        EditorTool::Arrow => {
            painter.arrow(p(-10.0, 9.0), egui::vec2(18.0, -18.0), stroke);
        }
        EditorTool::Line => {
            painter.line_segment([p(-10.0, 9.0), p(10.0, -9.0)], stroke);
            painter.circle_filled(p(-10.0, 9.0), 2.5, color);
            painter.circle_filled(p(10.0, -9.0), 2.5, color);
        }
        EditorTool::Rectangle => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, egui::vec2(21.0, 16.0)),
                egui::CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        EditorTool::Ellipse => {
            let points: Vec<egui::Pos2> = (0..=32)
                .map(|i| {
                    let t = i as f32 / 32.0 * std::f32::consts::TAU;
                    p(11.0 * t.cos(), 8.5 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(points, stroke));
        }
        EditorTool::Pen => {
            painter.line_segment([p(-9.0, 10.0), p(6.0, -9.0)], stroke);
            painter.line_segment([p(6.0, -9.0), p(10.0, -5.0)], stroke);
            painter.line_segment([p(10.0, -5.0), p(-5.0, 11.0)], stroke);
            painter.line_segment([p(-9.0, 10.0), p(-5.0, 11.0)], stroke);
            painter.line_segment([p(-7.0, 6.0), p(-3.0, 8.0)], stroke);
        }
        EditorTool::Highlighter => {
            let wide = egui::Stroke::new(
                7.0,
                egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 110),
            );
            painter.line_segment([p(-10.0, 8.0), p(4.0, -6.0)], wide);
            painter.line_segment([p(4.0, -6.0), p(10.0, -10.0)], stroke);
            painter.line_segment([p(-11.0, 11.0), p(2.0, 11.0)], stroke);
        }
        EditorTool::Blur | EditorTool::Pixelate => {
            for row in 0..3 {
                for col in 0..3 {
                    let alpha = [255u8, 150, 90][(row + col) % 3];
                    painter.rect_filled(
                        egui::Rect::from_center_size(
                            p((col as f32 - 1.0) * 8.0, (row as f32 - 1.0) * 8.0),
                            egui::vec2(6.0, 6.0),
                        ),
                        egui::CornerRadius::ZERO,
                        egui::Color32::from_rgba_unmultiplied(
                            color.r(),
                            color.g(),
                            color.b(),
                            alpha,
                        ),
                    );
                }
            }
        }
        EditorTool::Text => {
            painter.line_segment([p(-9.0, -10.0), p(9.0, -10.0)], stroke);
            painter.line_segment([p(0.0, -10.0), p(0.0, 11.0)], stroke);
            painter.line_segment([p(-5.0, 11.0), p(5.0, 11.0)], stroke);
        }
        EditorTool::Number => {
            painter.circle_stroke(center, 10.5, stroke);
            painter.text(
                center,
                egui::Align2::CENTER_CENTER,
                "1",
                egui::FontId::new(13.0, egui::FontFamily::Proportional),
                color,
            );
        }
    }
}

fn draw_undo_icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    color: egui::Color32,
    mirrored: bool,
) {
    let stroke = egui::Stroke::new(2.4, color);
    let sign = if mirrored { -1.0 } else { 1.0 };
    let points: Vec<egui::Pos2> = (0..=16)
        .map(|i| {
            let t = i as f32 / 16.0;
            let angle = std::f32::consts::PI * (0.15 + 1.1 * t);
            center + egui::vec2(sign * 9.0 * angle.cos(), -9.0 * angle.sin() + 3.0)
        })
        .collect();
    painter.add(egui::Shape::line(points.clone(), stroke));
    if let Some(tip) = points.first() {
        painter.line_segment([*tip, *tip + egui::vec2(sign * 1.0, -7.0)], stroke);
        painter.line_segment([*tip, *tip + egui::vec2(sign * 7.0, -2.0)], stroke);
    }
}

/// Slider kontras tinggi (RC7 Tahap 4 + RC9 1.2 untuk Kualitas):
/// slider bawaan egui menggambar thumb putih di atas trek terang
/// (kapsul putih temuan audit). Trek = muted, isian = teal,
/// thumb = pal.text dengan cincin pal.surface — kontras >=7:1
/// di Terang maupun Gelap. Drag/klik + panah keyboard.
/// Mengembalikan (berubah, selesai-drag/fokus-lepas).
fn contrast_slider(
    ui: &mut egui::Ui,
    pal: &Palette,
    value: &mut f32,
    min_v: f32,
    max_v: f32,
    width: f32,
) -> (bool, bool) {
    let (slider_rect, response) =
        ui.allocate_exact_size(egui::vec2(width, 32.0), egui::Sense::click_and_drag());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let mut changed = false;
    if (response.dragged() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let t = ((pos.x - slider_rect.left() - 9.0) / (slider_rect.width() - 18.0).max(1.0))
            .clamp(0.0, 1.0);
        let new_value = min_v + t * (max_v - min_v);
        if (new_value - *value).abs() > f32::EPSILON {
            *value = new_value;
            changed = true;
        }
    }
    // RC12 RE: roda mouse di atas slider mengubah nilainya. Ini
    // jalur cepat untuk ketebalan tanpa harus mencari thumb.
    // Roda yang berhenti dihitung "selesai" supaya satu rentetan
    // roda menjadi satu langkah undo, bukan satu per notch.
    let wheel_id = response.id.with("wheel");
    let was_wheeling = ui.data(|data| data.get_temp::<bool>(wheel_id).unwrap_or(false));
    let wheel = ui.input(|input| input.smooth_scroll_delta.y);
    let wheeling = wheel.abs() > 0.5 && response.hovered() && !response.dragged();
    if wheeling {
        let step = (max_v - min_v) / 32.0;
        let next = (*value + step * wheel.signum()).clamp(min_v, max_v);
        if (next - *value).abs() > f32::EPSILON {
            *value = next;
            changed = true;
        }
    }
    ui.data_mut(|data| data.insert_temp(wheel_id, wheeling));
    let wheel_stopped = was_wheeling && !wheeling;
    if response.has_focus() {
        let step = if ui.input(|input| input.key_pressed(egui::Key::ArrowRight)) {
            1.0
        } else if ui.input(|input| input.key_pressed(egui::Key::ArrowLeft)) {
            -1.0
        } else {
            0.0
        };
        if step != 0.0 {
            *value = (*value + step).clamp(min_v, max_v);
            changed = true;
        }
    }
    let painter = ui.painter();
    let cy = slider_rect.center().y;
    let track = egui::Rect::from_min_max(
        egui::pos2(slider_rect.left(), cy - 3.0),
        egui::pos2(slider_rect.right(), cy + 3.0),
    );
    painter.rect_filled(track, egui::CornerRadius::same(3), pal.border);
    let t = ((*value - min_v) / (max_v - min_v)).clamp(0.0, 1.0);
    let thumb_x = slider_rect.left() + 9.0 + t * (slider_rect.width() - 18.0).max(1.0);
    let filled = egui::Rect::from_min_max(track.min, egui::pos2(thumb_x, track.bottom()));
    painter.rect_filled(
        filled,
        egui::CornerRadius::same(3),
        editor_to_egui(slider_fill_color(pal.dark)),
    );
    let thumb_center = egui::pos2(thumb_x, cy);
    painter.circle_filled(thumb_center, 9.0, pal.text);
    painter.circle_stroke(thumb_center, 9.0, egui::Stroke::new(2.5, pal.surface));
    if response.hovered() || response.has_focus() {
        painter.circle_stroke(thumb_center, 12.0, egui::Stroke::new(1.5, TEAL_ACCENT));
    }
    let finished = response.drag_stopped() || response.lost_focus() || wheel_stopped;
    (changed, finished)
}

/// Ikon pin vektor (RC9 5.4): kepala lingkaran + jarum, sama
/// bahasa visualnya dengan HubIcon::Pin.
fn draw_pin_icon(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    let stroke = egui::Stroke::new(2.0, color);
    let head = center - egui::vec2(0.0, 4.0);
    painter.circle_stroke(head, 7.0, stroke);
    painter.circle_filled(head, 2.5, color);
    painter.line_segment(
        [
            egui::pos2(center.x - 8.0, center.y + 4.0),
            egui::pos2(center.x + 8.0, center.y + 4.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(center.x, center.y + 4.0),
            egui::pos2(center.x, center.y + 12.0),
        ],
        stroke,
    );
}

// ---------------------------------------------------------------------------
// Canvas
// ---------------------------------------------------------------------------

impl ImageEditorApp {
    fn canvas(&mut self, ui: &mut egui::Ui) {
        let pal = palette(ui.visuals().dark_mode);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(pal.canvas)
                    .inner_margin(egui::Margin::ZERO),
            )
            .show(ui, |ui| {
                let ctx = ui.ctx().clone();
                let available = ui.available_size();
                let (image_width, image_height) = if self.crop.is_some() {
                    (self.base.width, self.base.height)
                } else {
                    self.document.output_dimensions()
                };
                let fit = ((available.x - 24.0).max(50.0) / image_width.max(1) as f32)
                    .min((available.y - 24.0).max(50.0) / image_height.max(1) as f32)
                    .clamp(0.01, 4.0);
                let px = self.zoom.map(|z| z.clamp(0.1, 8.0)).unwrap_or(fit);
                self.last_effective_scale = px;
                // Preview tajam 3.1: NEAREST/pixel-grid pada
                // zoom >=100%, LINEAR hanya di bawahnya. Ganti
                // filter hanya saat melintasi ambang: tekstur
                // diunggah ulang sekali, bukan tiap frame.
                let nearest = preview_uses_nearest(px);
                if nearest != self.preview_nearest {
                    self.preview_nearest = nearest;
                    self.texture_dirty = true;
                    self.base_texture = None;
                    self.censor_revision = None;
                }
                self.refresh_textures(&ctx);
                let canvas_size = egui::vec2(image_width as f32 * px, image_height as f32 * px);
                // Pan clamp: at least 64 screen px of the image
                // always stays inside the canvas.
                let (pan_x, pan_y) = clamp_pan(
                    (self.pan.x, self.pan.y),
                    (available.x, available.y),
                    (canvas_size.x, canvas_size.y),
                    64.0,
                );
                self.pan = egui::vec2(pan_x, pan_y);
                let (rect, response) =
                    ui.allocate_exact_size(available, egui::Sense::click_and_drag());
                // Origin dibulatkan ke piksel bulat agar teks
                // screenshot tidak burik oleh offset sub-piksel.
                let raw_origin = rect.center() - canvas_size / 2.0 + self.pan;
                let origin = egui::pos2(raw_origin.x.round(), raw_origin.y.round());
                let image_rect = egui::Rect::from_min_size(origin, canvas_size);
                let padding = self.document.padding();
                let view = View {
                    origin,
                    px,
                    image_rect,
                    doc_scale: if self.crop.is_some() {
                        1.0
                    } else {
                        self.document.scale()
                    },
                    pad_left: if self.crop.is_some() {
                        0.0
                    } else {
                        padding.left as f32
                    },
                    pad_top: if self.crop.is_some() {
                        0.0
                    } else {
                        padding.top as f32
                    },
                };

                let painter = ui.painter();
                painter.rect_filled(rect, egui::CornerRadius::ZERO, pal.canvas);
                if self.base_has_alpha {
                    draw_checkerboard(painter, image_rect, &pal);
                }
                let censor_ready = self.censor_revision == Some(self.document.revision())
                    && self.document.has_censor_objects();
                // Rotated objects preview as rotated vectors (see
                // draw_shape), so no full-canvas worker render is
                // needed and dragging rotation has no stale jump.
                let texture = if self.crop.is_some() {
                    self.base_texture.as_ref().or(self.texture.as_ref())
                } else if censor_ready {
                    self.censor_texture.as_ref().or(self.texture.as_ref())
                } else {
                    self.texture.as_ref()
                };
                if let Some(texture) = texture {
                    painter.image(
                        texture.id(),
                        image_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
                painter.rect_stroke(
                    image_rect,
                    egui::CornerRadius::ZERO,
                    egui::Stroke::new(1.0, pal.border),
                    egui::StrokeKind::Outside,
                );

                if self.crop.is_some() {
                    self.draw_crop_overlay(painter, &view);
                } else {
                    self.draw_objects(painter, &view);
                }

                self.canvas_pointer(ui, &response, &view, rect);
                // Right-click quick colour popup (Flameshot pattern):
                // presets + recent colours at the cursor, keeping
                // the chosen opacity.
                if self.crop.is_none() {
                    let mut picked: Option<EditorColor> = None;
                    let picker_alpha = self.picker_alpha.round().clamp(0.0, 255.0) as u8;
                    let recent = self.recent_colors.clone();
                    let lang = self.language.clone();
                    response.context_menu(|ui| {
                        ui.label(crate::app::pick(&lang, "Warna", "Colour"));
                        for row in COLOR_PRESETS.chunks(4) {
                            ui.horizontal(|ui| {
                                for &(r, g, b) in row {
                                    let (swatch, swatch_response) = ui.allocate_exact_size(
                                        egui::vec2(28.0, 28.0),
                                        egui::Sense::click(),
                                    );
                                    ui.painter().rect_filled(
                                        swatch,
                                        egui::CornerRadius::same(6),
                                        egui::Color32::from_rgb(r, g, b),
                                    );
                                    if swatch_response
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text(format!("#{r:02X}{g:02X}{b:02X}"))
                                        .clicked()
                                    {
                                        picked = Some(EditorColor::rgba(r, g, b, picker_alpha));
                                        ui.close();
                                    }
                                }
                            });
                        }
                        if !recent.is_empty() {
                            ui.separator();
                            ui.label(crate::app::pick(&lang, "Terakhir dipakai", "Recently used"));
                            ui.horizontal(|ui| {
                                for color in &recent {
                                    let (swatch, resp) = ui.allocate_exact_size(
                                        egui::vec2(24.0, 24.0),
                                        egui::Sense::click(),
                                    );
                                    ui.painter().rect_filled(
                                        swatch,
                                        egui::CornerRadius::same(5),
                                        editor_to_egui(*color),
                                    );
                                    if resp
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        picked = Some(*color);
                                        ui.close();
                                    }
                                }
                            });
                        }
                    });
                    if let Some(color) = picked {
                        self.apply_picked_color(color, &ctx);
                    }
                }
                // Kotak editor inline tepat di titik klik teks.
                if self.crop.is_none() {
                    self.inline_text_overlay(&ctx, &view, rect);
                }
            });
    }

    fn refresh_textures(&mut self, ctx: &egui::Context) {
        if self.texture_dirty || self.texture.is_none() {
            if let Ok(rendered) = self.document.render_without_objects(&self.base) {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [rendered.width as usize, rendered.height as usize],
                    &rendered.rgba,
                );
                match &mut self.texture {
                    Some(texture) => {
                        texture.set(image, preview_texture_options(self.preview_nearest))
                    }
                    None => {
                        self.texture = Some(ctx.load_texture(
                            "luke-capture-editor-base",
                            image,
                            preview_texture_options(self.preview_nearest),
                        ));
                    }
                }
            }
            self.texture_dirty = false;
        }
        if self.crop.is_some() && self.base_texture.is_none() {
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [self.base.width as usize, self.base.height as usize],
                &self.base.rgba,
            );
            self.base_texture = Some(ctx.load_texture(
                "luke-capture-editor-full-base",
                image,
                preview_texture_options(self.preview_nearest),
            ));
        }
    }

    fn draw_objects(&self, painter: &egui::Painter, view: &View) {
        // Preview worker sudah memuat blur/pixelate asli; kotak
        // placeholder hanya digambar selama worker belum selesai.
        let censor_ready = self.censor_revision == Some(self.document.revision());
        // Sesi inline aktif: objek teks yang sedang diedit TIDAK
        // digambar di kanvas. Draft-nya sudah tampil di TextEdit
        // overlay; menggambar preview objek juga (font/posisi
        // sedikit berbeda) membuat teks tampil dobel dan
        // menyembul keluar kotak (screenshot CI 51904046555).
        let editing_text_id = if self.inline_text.is_some() {
            self.document
                .selected_object()
                .and_then(|object| matches!(object.shape, Shape::Text { .. }).then_some(object.id))
        } else {
            None
        };
        for object in self.document.objects() {
            if Some(object.id) == editing_text_id {
                continue;
            }
            if censor_ready
                && matches!(
                    object.shape,
                    crate::editor_image::Shape::Blur { .. }
                        | crate::editor_image::Shape::Pixelate { .. }
                )
            {
                continue;
            }
            draw_shape(
                painter,
                view,
                &object.shape,
                editor_to_egui(object.color),
                object.thickness,
                object.rotation_deg,
                object.center(),
            );
        }
        // Draft shape while dragging, in the picker colour.
        if let Some(drag) = &self.drag
            && !drag.moving_object
            && !drag.panning
            && let Some(shape) =
                self.settings
                    .shape_for_drag(self.tool, drag.start, drag.current, &drag.pen_points)
        {
            let thickness = if self.tool == EditorTool::Highlighter {
                self.settings.thickness * 3.0
            } else {
                self.settings.thickness
            };
            draw_shape(
                painter,
                view,
                &shape,
                editor_to_egui(self.settings.color_for(self.tool)),
                thickness,
                0.0,
                Point::default(),
            );
        }
        // Selection border (also the visible box around a placed text).
        // Selama edit inline bingkai TextEdit adalah kotaknya;
        // bingkai seleksi lama (bounds perkiraan glyph blok)
        // tidak digambar agar tidak ada kotak kedua yang
        // ukurannya tidak mengikuti teks.
        if editing_text_id.is_none()
            && let Some(object) = self.document.selected_object()
        {
            // Frame follows the rotated bounds, not the axis-aligned
            // box, so handles sit on the visible object.
            let centre = view.doc_to_screen(object.center());
            let frame = selection_frame_screen(object, view);
            for i in 0..4 {
                painter.line_segment(
                    [frame[i], frame[(i + 1) % 4]],
                    egui::Stroke::new(1.5, TEAL_ACCENT),
                );
            }
            let handles = selection_handle_positions(&frame);
            for handle in handles {
                painter.rect_filled(
                    egui::Rect::from_center_size(handle, egui::vec2(7.0, 7.0)),
                    egui::CornerRadius::same(1),
                    TEAL_ACCENT,
                );
            }
            if !object.is_censor() {
                // Rotate handle above the top edge midpoint, along
                // the edge's outward normal.
                let top_mid = handles[1];
                let rotate_handle = rotate_handle_screen(&frame, centre);
                painter.line_segment(
                    [top_mid, rotate_handle],
                    egui::Stroke::new(1.5, TEAL_ACCENT),
                );
                painter.circle_filled(rotate_handle, 8.0, TEAL_ACCENT);
                painter.circle_stroke(
                    rotate_handle,
                    8.0,
                    egui::Stroke::new(2.0, egui::Color32::WHITE),
                );
                painter.text(
                    rotate_handle,
                    egui::Align2::CENTER_CENTER,
                    "↻",
                    egui::FontId::new(12.0, egui::FontFamily::Proportional),
                    egui::Color32::WHITE,
                );
            }
        }
    }

    fn draw_crop_overlay(&self, painter: &egui::Painter, view: &View) {
        let Some(session) = self.crop else {
            return;
        };
        let rect = session.rect();
        let min = view.base_to_screen(Point::new(rect.x, rect.y));
        let max = view.base_to_screen(Point::new(rect.right(), rect.bottom()));
        let crop_rect = egui::Rect::from_two_pos(min, max);
        let image = view.image_rect;
        let dim = egui::Color32::from_rgba_unmultiplied(0, 0, 0, 150);
        // Darken everything outside the crop box.
        for outside in [
            egui::Rect::from_min_max(image.min, egui::pos2(image.right(), crop_rect.top())),
            egui::Rect::from_min_max(egui::pos2(image.left(), crop_rect.bottom()), image.max),
            egui::Rect::from_min_max(
                egui::pos2(image.left(), crop_rect.top()),
                egui::pos2(crop_rect.left(), crop_rect.bottom()),
            ),
            egui::Rect::from_min_max(
                egui::pos2(crop_rect.right(), crop_rect.top()),
                egui::pos2(image.right(), crop_rect.bottom()),
            ),
        ] {
            if outside.is_positive() {
                painter.rect_filled(outside, egui::CornerRadius::ZERO, dim);
            }
        }
        // Rule-of-thirds guides.
        let guide = egui::Stroke::new(
            1.0,
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 70),
        );
        for fraction in [1.0 / 3.0, 2.0 / 3.0] {
            let x = crop_rect.left() + crop_rect.width() * fraction;
            let y = crop_rect.top() + crop_rect.height() * fraction;
            painter.line_segment(
                [
                    egui::pos2(x, crop_rect.top()),
                    egui::pos2(x, crop_rect.bottom()),
                ],
                guide,
            );
            painter.line_segment(
                [
                    egui::pos2(crop_rect.left(), y),
                    egui::pos2(crop_rect.right(), y),
                ],
                guide,
            );
        }
        painter.rect_stroke(
            crop_rect,
            egui::CornerRadius::ZERO,
            egui::Stroke::new(2.0, TEAL_ACCENT),
            egui::StrokeKind::Outside,
        );
        // 4 corner + 4 edge handles.
        for handle in CropHandle::ALL {
            let center = view.base_to_screen(handle.position(rect));
            let handle_rect = egui::Rect::from_center_size(center, egui::vec2(12.0, 12.0));
            painter.rect_filled(
                handle_rect,
                egui::CornerRadius::same(2),
                egui::Color32::WHITE,
            );
            painter.rect_stroke(
                handle_rect,
                egui::CornerRadius::same(2),
                egui::Stroke::new(2.0, TEAL),
                egui::StrokeKind::Inside,
            );
        }
        // Result size chip.
        let (width, height) = session.dimensions_for_rotation(self.document.rotation());
        let label = format!("{width} × {height}");
        let font = egui::FontId::new(13.0, egui::FontFamily::Proportional);
        let galley = painter.layout_no_wrap(label, font, egui::Color32::WHITE);
        let chip_size = galley.size() + egui::vec2(16.0, 8.0);
        let mut chip_min = egui::pos2(
            crop_rect.center().x - chip_size.x / 2.0,
            crop_rect.top() - chip_size.y - 8.0,
        );
        if chip_min.y < image.top() + 4.0 {
            chip_min.y = crop_rect.top() + 8.0;
        }
        chip_min.x = chip_min.x.clamp(
            image.left() + 4.0,
            (image.right() - chip_size.x - 4.0).max(image.left()),
        );
        let chip = egui::Rect::from_min_size(chip_min, chip_size);
        painter.rect_filled(
            chip,
            egui::CornerRadius::same(6),
            egui::Color32::from_rgba_unmultiplied(0x11, 0x18, 0x27, 225),
        );
        painter.galley(
            chip.min + egui::vec2(8.0, 4.0),
            galley,
            egui::Color32::WHITE,
        );
    }

    // -- Pointer ---------------------------------------------------------------

    fn canvas_pointer(
        &mut self,
        ui: &mut egui::Ui,
        response: &egui::Response,
        view: &View,
        canvas_rect: egui::Rect,
    ) {
        let ctx = ui.ctx().clone();
        let hover = response.hover_pos();
        let interact = response.interact_pointer_pos();
        let (pressed, released, middle_pressed, space_down, scroll, alt_down) = ui.input(|input| {
            (
                input.pointer.button_pressed(egui::PointerButton::Primary),
                input.pointer.button_released(egui::PointerButton::Primary),
                input.pointer.button_pressed(egui::PointerButton::Middle),
                input.key_down(egui::Key::Space),
                input.smooth_scroll_delta.y,
                input.modifiers.alt,
            )
        });
        let typing = ctx.egui_wants_keyboard_input();
        // RC8 2.1 (root cause kotak muncul-hilang): klik DI DALAM
        // kotak edit inline tidak boleh mencapai canvas_press,
        // yang menyelesaikan sesi dan menyerahkan fokus. Kanvas
        // memakai pointer global + response seluas kanvas,
        // sehingga klik pada TextEdit foreground pun bocor ke
        // sini sebelum overlay digambar.
        let pointer_in_inline = |pos: egui::Pos2| {
            self.inline_text.is_some()
                && self.inline_rect.is_some_and(|rect| {
                    super::InlineTextPolicy::click_inside_edit_box(
                        (rect.min.x, rect.min.y, rect.max.x, rect.max.y),
                        pos.x,
                        pos.y,
                    )
                })
        };
        if hover.is_some_and(pointer_in_inline) || interact.is_some_and(pointer_in_inline) {
            return;
        }

        if let Some(pos) = hover
            && canvas_rect.contains(pos)
        {
            if scroll != 0.0 && alt_down {
                // Alt+wheel adjusts stroke thickness (plain wheel
                // stays zoom-to-cursor).
                let step = if scroll > 0.0 { 1.0 } else { -1.0 };
                self.settings.thickness = (self.settings.thickness + step).clamp(1.0, 24.0);
                if self.document.selection().is_some() {
                    if !self.property_snapshot_taken {
                        self.document.record_history_snapshot();
                        self.property_snapshot_taken = true;
                    }
                    self.document
                        .set_selected_thickness_live(self.settings.thickness);
                    self.mark_objects_dirty(&ctx);
                }
            } else if scroll != 0.0 {
                // RC10: zoom ke kursor, titik dokumen di bawah
                // kursor tetap di tempat; rentang 10%..800%.
                let new_px = (view.px * (scroll * 0.0015).exp()).clamp(0.1, 8.0);
                let frac = egui::vec2(
                    (pos.x - view.image_rect.left()) / view.image_rect.width().max(1.0),
                    (pos.y - view.image_rect.top()) / view.image_rect.height().max(1.0),
                );
                let new_size = view.image_rect.size() * (new_px / view.px.max(0.0001));
                let new_min = pos - egui::vec2(frac.x * new_size.x, frac.y * new_size.y);
                self.pan += new_min - view.image_rect.min;
                self.zoom = Some(new_px);
            }
            // Preview warna pipet real-time di sub-bar.
            if self.eyedropper_active {
                self.eyedropper_preview = self.sample_at_screen(view, pos);
            }
            // B05-N1: kondisi lama mengecualikan press saat
            // Space ditahan sehingga Space+Drag tidak pernah
            // memulai pan. Press selalu diproses; pan ditentukan
            // canvas_press_is_pan.
            if pressed || middle_pressed {
                self.canvas_press(
                    &ctx,
                    view,
                    pos,
                    canvas_press_is_pan(middle_pressed, space_down, typing),
                );
            }
            if space_down && !typing {
                ctx.set_cursor_icon(if self.drag.as_ref().is_some_and(|drag| drag.panning) {
                    egui::CursorIcon::Grabbing
                } else {
                    egui::CursorIcon::Grab
                });
            } else {
                self.update_cursor(&ctx, view, pos);
            }
        }
        if hover.is_none() || hover.is_some_and(|pos| !canvas_rect.contains(pos)) {
            self.eyedropper_preview = None;
        }
        if let Some(drag) = &mut self.drag {
            let modifiers = ui.input(|input| input.modifiers);
            drag.shift_down = modifiers.shift;
            drag.ctrl_down = modifiers.ctrl;
        }
        if (self.drag.is_some() || self.crop_drag.is_some())
            && let Some(pos) = interact
        {
            self.canvas_drag(view, pos);
        }
        if released {
            self.canvas_release(&ctx);
        }
        // Klik dua kali teks lama = edit ulang inline di tempat
        // (master 3.10), dari alat Pilih maupun Teks.
        if response.double_clicked()
            && self.crop.is_none()
            && self.inline_text.is_none()
            && let Some(pos) = hover
        {
            let raw = view.screen_to_doc(pos);
            if self.document.select_at(raw).is_some() && self.document.selected_text().is_some() {
                self.tool = EditorTool::Text;
                self.drag = None;
                self.begin_inline_text(false);
            }
        }
    }

    /// Piksel asli di bawah titik layar (eyedropper): mode crop
    /// memetakan langsung ke buffer dasar, mode normal lewat
    /// transform dokumen (crop/rotasi/flip/padding/zoom/pan
    /// sudah terkandung di `view`).
    fn sample_at_screen(&self, view: &View, pos: egui::Pos2) -> Option<EditorColor> {
        if self.crop.is_some() {
            let point = view.screen_to_base(pos);
            let (x, y) = (point.x.floor(), point.y.floor());
            if x < 0.0 || y < 0.0 || x >= self.base.width as f32 || y >= self.base.height as f32 {
                return None;
            }
            let idx = (y as usize * self.base.width as usize + x as usize) * 4;
            self.base
                .rgba
                .get(idx..idx + 4)
                .map(|p| EditorColor::rgba(p[0], p[1], p[2], p[3]))
        } else {
            self.document
                .sample_base_pixel(&self.base, view.screen_to_doc(pos))
        }
    }

    fn canvas_press(&mut self, ctx: &egui::Context, view: &View, pos: egui::Pos2, pan: bool) {
        // RC9 1.3 eyedropper: klik mengambil piksel akurat 1:1
        // dari buffer asli (zoom/pan/crop/rotasi/flip lewat
        // transform dokumen), menerapkannya ke warna alat/objek
        // terpilih, lalu mode pipet mati. Klik ini tidak
        // menempatkan objek apa pun.
        if self.eyedropper_active && !pan {
            let sampled = self.sample_at_screen(view, pos);
            if let Some(color) = sampled {
                let alpha = self.picker_alpha.round().clamp(0.0, 255.0) as u8;
                self.apply_picked_color(color.with_alpha(alpha), ctx);
            }
            self.eyedropper_active = false;
            self.eyedropper_preview = None;
            return;
        }
        // Klik primer eksplisit di kanvas saat edit inline = klik
        // luar = selesai, lalu klik ini diproses normal (mis.
        // teks baru di titik lain). RC9 1.1: 3 frame pertama sesi
        // klik luar DITEKAN (klik penempatan + gema fokus tidak
        // boleh menutup sesi yang baru lahir).
        if let Some(edit) = &self.inline_text {
            if edit.policy.suppressing_outside_click() {
                return;
            }
            self.finish_inline_text();
            self.mark_objects_dirty(ctx);
        }
        // Canvas takes keyboard focus so Space pans instead of
        // re-triggering the last clicked button.
        ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
        if pan {
            self.drag = Some(DragState {
                start: Point::default(),
                current: Point::default(),
                pen_points: Vec::new(),
                moving_object: false,
                history_taken: true,
                panning: true,
                last_screen: pos,
                text_click_candidate: false,
                start_screen: pos,
                rotating_object: false,
                rotate_start_angle: 0.0,
                rotate_start_deg: 0.0,
                shift_down: false,
                ctrl_down: false,
                resizing: None,
            });
            return;
        }
        if let Some(session) = self.crop {
            let point = view.screen_to_base(pos);
            let rect = session.rect();
            for handle in CropHandle::ALL {
                if view.base_to_screen(handle.position(rect)).distance(pos) <= 11.0 {
                    self.crop_drag = Some(CropDrag::Handle(handle));
                    return;
                }
            }
            if rect.contains(point, 0.0) {
                self.crop_drag = Some(CropDrag::Move { last: point });
            } else {
                self.crop_drag = Some(CropDrag::New { anchor: point });
                if let Some(session) = &mut self.crop {
                    session.drag_new(point, point);
                }
            }
            return;
        }

        let (doc_width, doc_height) = self.document.document_dimensions();
        let raw = view.screen_to_doc(pos);
        let point = Point::new(
            raw.x.clamp(0.0, doc_width as f32),
            raw.y.clamp(0.0, doc_height as f32),
        );
        match self.tool {
            EditorTool::Select => {
                // 8 resize handles on the rotated frame; resize
                // maths runs in the object's unrotated frame.
                if let Some(object) = self.document.selected_object() {
                    let frame = selection_frame_screen(object, view);
                    let handles = selection_handle_positions(&frame);
                    if let Some(index) = handles.iter().position(|c| c.distance(pos) <= 9.0) {
                        let bounds = object.unrotated_bounds();
                        let unrotated_handles = [
                            Point::new(bounds.x, bounds.y),
                            Point::new(bounds.center().x, bounds.y),
                            Point::new(bounds.right(), bounds.y),
                            Point::new(bounds.right(), bounds.center().y),
                            Point::new(bounds.right(), bounds.bottom()),
                            Point::new(bounds.center().x, bounds.bottom()),
                            Point::new(bounds.x, bounds.bottom()),
                            Point::new(bounds.x, bounds.center().y),
                        ];
                        let anchor = unrotated_handles[(index + 4) % 8];
                        self.drag = Some(DragState {
                            start: raw,
                            current: raw,
                            pen_points: Vec::new(),
                            moving_object: true,
                            history_taken: false,
                            panning: false,
                            last_screen: pos,
                            text_click_candidate: false,
                            start_screen: pos,
                            rotating_object: false,
                            rotate_start_angle: 0.0,
                            rotate_start_deg: 0.0,
                            shift_down: false,
                            ctrl_down: false,
                            resizing: Some((
                                anchor,
                                bounds,
                                object.shape.clone(),
                                index,
                                object.rotation_deg,
                                object.center(),
                            )),
                        });
                        return;
                    }
                }
                // Rotate handle (not offered for blur/pixelate).
                if let Some(object) = self.document.selected_object()
                    && !object.is_censor()
                {
                    let frame = selection_frame_screen(object, view);
                    let centre = view.doc_to_screen(object.center());
                    let handle = rotate_handle_screen(&frame, centre);
                    if handle.distance(pos) <= 12.0 {
                        let center = object.center();
                        self.drag = Some(DragState {
                            start: center,
                            current: raw,
                            pen_points: Vec::new(),
                            moving_object: true,
                            history_taken: false,
                            panning: false,
                            last_screen: pos,
                            text_click_candidate: false,
                            start_screen: pos,
                            rotating_object: true,
                            rotate_start_angle: (raw.y - center.y).atan2(raw.x - center.x),
                            rotate_start_deg: object.rotation_deg,
                            shift_down: false,
                            ctrl_down: false,
                            resizing: None,
                        });
                        return;
                    }
                }
                let hit = self.document.select_at(raw);
                if hit.is_some() {
                    self.sync_text_draft();
                }
                self.drag = Some(DragState {
                    start: raw,
                    current: raw,
                    pen_points: Vec::new(),
                    moving_object: hit.is_some(),
                    history_taken: false,
                    panning: false,
                    last_screen: pos,
                    text_click_candidate: false,
                    start_screen: pos,
                    rotating_object: false,
                    rotate_start_angle: 0.0,
                    rotate_start_deg: 0.0,
                    shift_down: false,
                    ctrl_down: false,
                    resizing: None,
                });
            }
            EditorTool::Text => {
                // Klik teks lama: kandidat edit inline. Lepas
                // tanpa geser = edit di tempat; seret = pindah
                // (master 3.10). Tidak menumpuk teks baru di atasnya.
                if self.document.select_at(raw).is_some() && self.document.selected_text().is_some()
                {
                    self.sync_text_draft();
                    self.drag = Some(DragState {
                        start: raw,
                        current: raw,
                        pen_points: Vec::new(),
                        moving_object: true,
                        history_taken: false,
                        panning: false,
                        last_screen: pos,
                        text_click_candidate: true,
                        start_screen: pos,
                        rotating_object: false,
                        rotate_start_angle: 0.0,
                        rotate_start_deg: 0.0,
                        shift_down: false,
                        ctrl_down: false,
                        resizing: None,
                    });
                    return;
                }
                // Klik kosong: kotak editor inline langsung muncul
                // berkursor kedip tepat di titik klik, ketik di
                // layar. Seret saat itu juga memindahkannya.
                self.settings.text = String::new();
                self.settings.place_text(&mut self.document, point);
                // place_text mengganti kosong menjadi "Teks";
                // kosongkan lagi agar pengguna mengetik dari nol.
                let background = self.settings.text_background_color();
                self.document
                    .update_selected_text_live("", background, self.settings.font_size);
                // RC12 B05-N2: objek baru tidak mengubah gambar dasar.
                self.mark_objects_dirty(ctx);
                self.begin_inline_text(true);
                self.drag = Some(DragState {
                    start: point,
                    current: point,
                    pen_points: Vec::new(),
                    moving_object: true,
                    // add_object already recorded history: one undo
                    // removes the placed text entirely.
                    history_taken: true,
                    panning: false,
                    last_screen: pos,
                    text_click_candidate: false,
                    start_screen: pos,
                    rotating_object: false,
                    rotate_start_angle: 0.0,
                    rotate_start_deg: 0.0,
                    shift_down: false,
                    ctrl_down: false,
                    resizing: None,
                });
            }
            EditorTool::Number => {
                self.settings.place_number(&mut self.document, point);
                // RC12 B05-N2: objek baru tidak mengubah gambar dasar.
                self.mark_objects_dirty(ctx);
            }
            _ => {
                self.drag = Some(DragState {
                    start: raw,
                    current: raw,
                    pen_points: vec![raw],
                    moving_object: false,
                    history_taken: false,
                    panning: false,
                    last_screen: pos,
                    text_click_candidate: false,
                    start_screen: pos,
                    rotating_object: false,
                    rotate_start_angle: 0.0,
                    rotate_start_deg: 0.0,
                    shift_down: false,
                    ctrl_down: false,
                    resizing: None,
                });
            }
        }
    }

    fn canvas_drag(&mut self, view: &View, pos: egui::Pos2) {
        if let Some(crop_drag) = &mut self.crop_drag {
            let point = view.screen_to_base(pos);
            match crop_drag {
                CropDrag::Move { last } => {
                    let (dx, dy) = (point.x - last.x, point.y - last.y);
                    *last = point;
                    if let Some(session) = &mut self.crop {
                        session.move_by(dx, dy);
                    }
                }
                CropDrag::Handle(handle) => {
                    let handle = *handle;
                    if let Some(session) = &mut self.crop {
                        session.drag_handle(handle, point);
                    }
                }
                CropDrag::New { anchor } => {
                    let anchor = *anchor;
                    if let Some(session) = &mut self.crop {
                        session.drag_new(anchor, point);
                    }
                }
            }
            return;
        }
        let Some(drag) = &mut self.drag else {
            return;
        };
        if drag.panning {
            self.pan += pos - drag.last_screen;
            drag.last_screen = pos;
            return;
        }
        // Kandidat klik-edit teks: gerakan < 5 px adalah klik,
        // bukan pindah; teks tidak bergeser karena jitter mouse.
        if drag.text_click_candidate && pos.distance(drag.start_screen) < 5.0 {
            drag.last_screen = pos;
            return;
        }
        drag.last_screen = pos;
        let point = view.screen_to_doc(pos);
        if let Some((anchor, start_bounds, start_shape, index, rotation_deg, center)) =
            drag.resizing.clone()
        {
            if !drag.history_taken {
                self.document.record_history_snapshot();
                drag.history_taken = true;
            }
            // Work in the object's unrotated frame; Ctrl snaps the
            // resulting size to a 5 px grid, Shift resizes
            // symmetrically around the centre.
            let local_start = rotate_point_around(drag.start, center, -rotation_deg);
            let local_point = rotate_point_around(point, center, -rotation_deg);
            let (fx, fy, scale_anchor) = resize_factors(
                index,
                local_start,
                local_point,
                anchor,
                start_bounds,
                drag.ctrl_down,
                drag.shift_down,
            );
            let mut shape = start_shape;
            shape.scale(scale_anchor, fx, fy);
            self.document.set_selected_shape_live(shape);
            drag.current = point;
            return;
        }
        if drag.rotating_object {
            if !drag.history_taken {
                self.document.record_history_snapshot();
                drag.history_taken = true;
            }
            let angle = (point.y - drag.start.y).atan2(point.x - drag.start.x);
            let delta_deg = (angle - drag.rotate_start_angle).to_degrees();
            let snap = drag.shift_down;
            self.document
                .set_selected_rotation_live(drag.rotate_start_deg + delta_deg, snap);
            drag.current = point;
            return;
        }
        if drag.moving_object {
            let (dx, dy) = (point.x - drag.current.x, point.y - drag.current.y);
            if dx != 0.0 || dy != 0.0 {
                if !drag.history_taken {
                    self.document.record_history_snapshot();
                    drag.history_taken = true;
                }
                self.document.translate_selected_live(dx, dy);
            }
        }
        // RC12 RE: Ctrl mengunci geometri draf (45 derajat untuk
        // garis dan panah, sama sisi untuk kotak dan elips). Berlaku
        // hanya saat membuat bentuk baru, bukan saat menggeser objek.
        let point = ToolSettings::constrain_drag(self.tool, drag.start, point, drag.ctrl_down);
        drag.current = point;
        if matches!(self.tool, EditorTool::Pen | EditorTool::Highlighter) {
            let last = drag.pen_points.last().copied();
            let far_enough = match last {
                Some(last) => (point.x - last.x).hypot(point.y - last.y) > 1.5,
                None => true,
            };
            if far_enough {
                drag.pen_points.push(point);
            }
        }
    }

    fn canvas_release(&mut self, ctx: &egui::Context) {
        self.crop_drag = None;
        let Some(drag) = self.drag.take() else {
            return;
        };
        if drag.panning {
            return;
        }
        if drag.moving_object {
            if drag.history_taken {
                // RC12 B05-N2: menggeser objek tidak me-render ulang
                // tekstur dasar; ini jalur per frame saat drag.
                self.mark_objects_dirty(ctx);
            }
            // Klik teks lama tanpa geser = edit ulang inline;
            // geser berarti tadi memindah, bukan mengedit.
            if drag.text_click_candidate
                && !drag.history_taken
                && drag.last_screen.distance(drag.start_screen) < 5.0
                && self.document.selected_text().is_some()
            {
                self.begin_inline_text(false);
            }
            return;
        }
        if self
            .settings
            .add_drag_object(
                &mut self.document,
                self.tool,
                drag.start,
                drag.current,
                &drag.pen_points,
            )
            .is_some()
        {
            // RC12 B05-N2: membuat bentuk hanya menambah overlay objek.
            self.mark_objects_dirty(ctx);
        }
    }

    fn update_cursor(&self, ctx: &egui::Context, view: &View, pos: egui::Pos2) {
        let icon = if self.eyedropper_active {
            egui::CursorIcon::Crosshair
        } else if let Some(session) = self.crop {
            let rect = session.rect();
            let mut icon = egui::CursorIcon::Crosshair;
            for handle in CropHandle::ALL {
                if view.base_to_screen(handle.position(rect)).distance(pos) <= 11.0 {
                    icon = match handle {
                        CropHandle::TopLeft | CropHandle::BottomRight => {
                            egui::CursorIcon::ResizeNwSe
                        }
                        CropHandle::TopRight | CropHandle::BottomLeft => {
                            egui::CursorIcon::ResizeNeSw
                        }
                        CropHandle::Left | CropHandle::Right => egui::CursorIcon::ResizeHorizontal,
                        CropHandle::Top | CropHandle::Bottom => egui::CursorIcon::ResizeVertical,
                    };
                    break;
                }
            }
            if icon == egui::CursorIcon::Crosshair && rect.contains(view.screen_to_base(pos), 0.0) {
                icon = egui::CursorIcon::Move;
            }
            icon
        } else {
            match self.tool {
                EditorTool::Select => {
                    let point = view.screen_to_doc(pos);
                    if self
                        .document
                        .objects()
                        .iter()
                        .rev()
                        .any(|object| object.contains_point(point, 2.0))
                    {
                        egui::CursorIcon::Move
                    } else {
                        egui::CursorIcon::Default
                    }
                }
                EditorTool::Text => egui::CursorIcon::Text,
                _ => egui::CursorIcon::Crosshair,
            }
        };
        ctx.set_cursor_icon(icon);
    }
}

/// Selection frame quad in screen space: rotated bounds corners
/// pushed 4 px outward from the centre. Drawing and press
/// hit-testing share this so handles always match the picture.
fn selection_frame_screen(
    object: &crate::editor_image::EditorObject,
    view: &View,
) -> Vec<egui::Pos2> {
    let centre = view.doc_to_screen(object.center());
    object
        .rotated_corners()
        .iter()
        .map(|corner| {
            let screen = view.doc_to_screen(*corner);
            screen + (screen - centre).normalized() * 4.0
        })
        .collect()
}

/// Rotate-handle screen position for a selection frame.
fn rotate_handle_screen(frame: &[egui::Pos2], centre: egui::Pos2) -> egui::Pos2 {
    let handles = selection_handle_positions(frame);
    let top_mid = handles[1];
    let edge = frame[1] - frame[0];
    let mut normal = egui::vec2(edge.y, -edge.x).normalized();
    if (top_mid + normal - centre).length() < (top_mid - centre).length() {
        normal = -normal;
    }
    top_mid + normal * 26.0
}

/// Eight selection handles (corners + edge midpoints, clockwise
/// from top-left) for a possibly rotated frame quad.
fn selection_handle_positions(frame: &[egui::Pos2]) -> [egui::Pos2; 8] {
    let mid = |a: egui::Pos2, b: egui::Pos2| egui::pos2((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
    [
        frame[0],
        mid(frame[0], frame[1]),
        frame[1],
        mid(frame[1], frame[2]),
        frame[2],
        mid(frame[2], frame[3]),
        frame[3],
        mid(frame[3], frame[0]),
    ]
}

fn draw_checkerboard(painter: &egui::Painter, rect: egui::Rect, pal: &Palette) {
    let cell = 14.0;
    let painter = painter.with_clip_rect(rect);
    painter.rect_filled(rect, egui::CornerRadius::ZERO, pal.checker_a);
    let mut row = 0;
    let mut y = rect.top();
    while y < rect.bottom() {
        let mut col = 0;
        let mut x = rect.left();
        while x < rect.right() {
            if (row + col) % 2 == 1 {
                painter.rect_filled(
                    egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(cell, cell)),
                    egui::CornerRadius::ZERO,
                    pal.checker_b,
                );
            }
            x += cell;
            col += 1;
        }
        y += cell;
        row += 1;
    }
}

/// Vector preview of one object, rotated by `rotation_deg` around
/// `center` (document space) exactly like the export rasteriser.
/// Preview and export text both use the registered system font
/// family incl. bold/italic variants; shadow/stroke/underline
/// offsets are document pixels scaled by the view factor, matching
/// the export values instead of fixed screen pixels.
fn draw_shape(
    painter: &egui::Painter,
    view: &View,
    shape: &Shape,
    color: egui::Color32,
    thickness: f32,
    rotation_deg: f32,
    center: Point,
) {
    let factor = view.doc_scale * view.px;
    let stroke = egui::Stroke::new((thickness * factor).clamp(1.0, 64.0), color);
    let map = |point: Point| view.doc_to_screen(rotate_point_around(point, center, rotation_deg));
    match shape {
        Shape::Line { from, to } => {
            painter.line_segment([map(*from), map(*to)], stroke);
        }
        Shape::Arrow { from, to } => {
            let (from, to) = (map(*from), map(*to));
            painter.line_segment([from, to], stroke);
            let angle = (to.y - from.y).atan2(to.x - from.x);
            let head = (thickness * 4.0).clamp(8.0, 48.0) * factor;
            for spread in [2.65f32, -2.65] {
                let end =
                    to + egui::vec2(head * (angle + spread).cos(), head * (angle + spread).sin());
                painter.line_segment([to, end], stroke);
            }
        }
        Shape::Rectangle { rect, filled } => {
            let r = rect.normalized();
            let corners = [
                map(Point::new(r.x, r.y)),
                map(Point::new(r.right(), r.y)),
                map(Point::new(r.right(), r.bottom())),
                map(Point::new(r.x, r.bottom())),
            ];
            if *filled {
                painter.add(egui::Shape::convex_polygon(
                    corners.to_vec(),
                    color,
                    egui::Stroke::NONE,
                ));
            } else {
                let mut points = corners.to_vec();
                points.push(corners[0]);
                painter.add(egui::Shape::line(points, stroke));
            }
        }
        Shape::Ellipse { rect, filled } => {
            let rect = rect.normalized();
            let ellipse_center = rect.center();
            let points: Vec<egui::Pos2> = (0..=48)
                .map(|i| {
                    let t = i as f32 / 48.0 * std::f32::consts::TAU;
                    map(Point::new(
                        ellipse_center.x + rect.width / 2.0 * t.cos(),
                        ellipse_center.y + rect.height / 2.0 * t.sin(),
                    ))
                })
                .collect();
            if *filled {
                painter.add(egui::Shape::convex_polygon(
                    points,
                    color,
                    egui::Stroke::NONE,
                ));
            } else {
                painter.add(egui::Shape::line(points, stroke));
            }
        }
        Shape::Pen { points } | Shape::Highlighter { points } => {
            if points.len() == 1 {
                painter.circle_filled(map(points[0]), stroke.width / 2.0, color);
            } else if points.len() > 1 {
                let screen: Vec<egui::Pos2> = points.iter().map(|point| map(*point)).collect();
                painter.add(egui::Shape::line(screen, stroke));
            }
        }
        Shape::Text {
            position,
            text,
            font_size,
            background,
            style,
        } => {
            let variant = editor_font_variant_name(style.family, style.bold, style.italic);
            let bold_font_registered = painter
                .ctx()
                .fonts(|fonts| fonts.definitions().font_data.contains_key(&variant));
            let family = editor_font_family(style.family, style.bold, style.italic);
            let font = egui::FontId::new((font_size * factor).max(6.0), family);
            let line_height_doc = font_size * 1.25;
            // Layout with the export line height (1.25 em), not the
            // font default, so multi-line spacing matches.
            let layout = |line: &str, paint: egui::Color32| {
                let mut job = egui::text::LayoutJob::simple(
                    line.to_owned(),
                    font.clone(),
                    paint,
                    f32::INFINITY,
                );
                if let Some(section) = job.sections.first_mut() {
                    section.format.line_height = Some(line_height_doc * factor);
                }
                painter.layout_job(job)
            };
            let lines: Vec<&str> = text.split('\n').collect();
            let base: Vec<std::sync::Arc<egui::Galley>> =
                lines.iter().map(|line| layout(line, color)).collect();
            let widest_doc = base
                .iter()
                .map(|galley| galley.size().x / factor.max(0.0001))
                .fold(0.0f32, f32::max);
            if let Some(background) = background {
                // Same chip geometry as export: padding in document
                // pixels on every side (no screen-pixel minimum,
                // no double padding).
                let pad = style.bg_padding.max(0.0);
                let chip = crate::editor_image::RectF::new(
                    position.x - pad,
                    position.y - pad,
                    widest_doc + pad * 2.0,
                    lines.len().max(1) as f32 * line_height_doc + pad * 2.0,
                );
                if rotation_deg.abs() < 0.01 {
                    painter.rect_filled(
                        egui::Rect::from_two_pos(
                            map(Point::new(chip.x, chip.y)),
                            map(Point::new(chip.right(), chip.bottom())),
                        ),
                        egui::CornerRadius::same(
                            (style.bg_radius * factor).round().clamp(0.0, 255.0) as u8,
                        ),
                        editor_to_egui(*background),
                    );
                } else {
                    painter.add(egui::Shape::convex_polygon(
                        vec![
                            map(Point::new(chip.x, chip.y)),
                            map(Point::new(chip.right(), chip.y)),
                            map(Point::new(chip.right(), chip.bottom())),
                            map(Point::new(chip.x, chip.bottom())),
                        ],
                        editor_to_egui(*background),
                        egui::Stroke::NONE,
                    ));
                }
            }
            let angle = rotation_deg.to_radians();
            let draw_layer = |paint: egui::Color32, offset: Point, underline: bool| {
                for (index, line) in lines.iter().enumerate() {
                    let galley = layout(line, paint);
                    let advance_doc = galley.size().x / factor.max(0.0001);
                    let align_dx = match style.align {
                        TextAlign::Left => 0.0,
                        TextAlign::Center => (widest_doc - advance_doc) / 2.0,
                        TextAlign::Right => widest_doc - advance_doc,
                    };
                    let origin = Point::new(
                        position.x + offset.x + align_dx,
                        position.y + offset.y + index as f32 * line_height_doc,
                    );
                    let draw_galley = |origin: Point| {
                        painter.add(
                            egui::epaint::TextShape::new(map(origin), galley.clone(), paint)
                                .with_angle(angle),
                        );
                    };
                    draw_galley(origin);
                    if style.bold && !bold_font_registered {
                        // No bold font file on this install: fake it
                        // with a document-scaled offset, not 1 screen px.
                        let fake = (font_size * 0.04).clamp(0.8, 2.0);
                        draw_galley(Point::new(origin.x + fake, origin.y));
                    }
                    if underline && style.underline && advance_doc > 0.0 {
                        // Export geometry: y = top + 1.08 em,
                        // thickness = max(1, font_size / 14) doc px.
                        let y = origin.y + font_size * 1.08;
                        painter.line_segment(
                            [
                                map(Point::new(origin.x, y)),
                                map(Point::new(origin.x + advance_doc, y)),
                            ],
                            egui::Stroke::new((font_size / 14.0).max(1.0) * factor, paint),
                        );
                    }
                }
            };
            if style.shadow {
                draw_layer(
                    egui::Color32::from_rgba_unmultiplied(0, 0, 0, 160),
                    Point::new(2.0, 2.0),
                    false,
                );
            }
            if let Some(stroke_color) = style.stroke {
                let stroke_color = editor_to_egui(stroke_color);
                for offset in [
                    Point::new(-1.0, 0.0),
                    Point::new(1.0, 0.0),
                    Point::new(0.0, -1.0),
                    Point::new(0.0, 1.0),
                ] {
                    draw_layer(stroke_color, offset, false);
                }
            }
            draw_layer(color, Point::default(), true);
        }
        Shape::Stamp {
            center: stamp_center,
            radius,
            kind,
        } => {
            let r = *radius;
            let stroke = egui::Stroke::new((thickness * factor).max(2.0), color);
            let pt = |dx: f32, dy: f32| {
                map(Point::new(stamp_center.x + dx * r, stamp_center.y + dy * r))
            };
            // Geometry mirrors draw_stamp in the export rasteriser.
            match kind {
                StampKind::Check => {
                    painter.add(egui::Shape::line(
                        vec![pt(-0.7, 0.0), pt(-0.2, 0.55), pt(0.75, -0.6)],
                        stroke,
                    ));
                }
                StampKind::Cross => {
                    painter.line_segment([pt(-0.6, -0.6), pt(0.6, 0.6)], stroke);
                    painter.line_segment([pt(0.6, -0.6), pt(-0.6, 0.6)], stroke);
                }
                StampKind::Star => {
                    let mut points = Vec::new();
                    for i in 0..=10 {
                        let a =
                            -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                        let dist = if i % 2 == 0 { 1.0 } else { 0.45 };
                        points.push(pt(dist * a.cos(), dist * a.sin()));
                    }
                    painter.add(egui::Shape::line(points, stroke));
                }
                StampKind::Exclaim => {
                    painter.line_segment(
                        [pt(0.0, -0.75), pt(0.0, 0.25)],
                        egui::Stroke::new(stroke.width * 1.4, color),
                    );
                    painter.circle_filled(
                        pt(0.0, 0.65),
                        (thickness * 0.9 * factor).max(2.0),
                        color,
                    );
                }
                StampKind::Callout => {
                    let points = vec![
                        pt(-1.0, -0.7),
                        pt(1.0, -0.7),
                        pt(1.0, 0.4),
                        pt(0.2, 0.4),
                        pt(-0.1, 0.95),
                        pt(-0.35, 0.4),
                        pt(-1.0, 0.4),
                        pt(-1.0, -0.7),
                    ];
                    painter.add(egui::Shape::line(points, stroke));
                }
            }
        }
        Shape::NumberedStep {
            center: step_center,
            radius,
            number,
        } => {
            let screen_center = map(*step_center);
            let radius_screen = radius * factor;
            painter.circle_filled(screen_center, radius_screen, color);
            painter.circle_stroke(
                screen_center,
                radius_screen,
                egui::Stroke::new(2.0 * factor, egui::Color32::WHITE),
            );
            let luminance =
                0.299 * color.r() as f32 + 0.587 * color.g() as f32 + 0.114 * color.b() as f32;
            let foreground = if luminance > 150.0 {
                egui::Color32::BLACK
            } else {
                egui::Color32::WHITE
            };
            let galley = painter.layout_no_wrap(
                number.to_string(),
                egui::FontId::new(
                    (radius_screen * 1.1).max(8.0),
                    egui::FontFamily::Proportional,
                ),
                foreground,
            );
            let pos = screen_center - galley.size() / 2.0;
            painter.add(
                egui::epaint::TextShape::new(pos, galley, foreground)
                    .with_angle_and_anchor(rotation_deg.to_radians(), egui::Align2::CENTER_CENTER),
            );
        }
        Shape::Blur { rect, .. } | Shape::Pixelate { rect, .. } => {
            let label = if matches!(shape, Shape::Blur { .. }) {
                "Blur"
            } else {
                "Pixelate"
            };
            let r = rect.normalized();
            let screen_rect = egui::Rect::from_two_pos(
                map(Point::new(r.x, r.y)),
                map(Point::new(r.right(), r.bottom())),
            );
            painter.rect_filled(
                screen_rect,
                egui::CornerRadius::ZERO,
                egui::Color32::from_rgba_unmultiplied(0x37, 0x41, 0x51, 170),
            );
            let hatch = egui::Stroke::new(
                1.0,
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 60),
            );
            let clipped = painter.with_clip_rect(screen_rect);
            let mut offset = -screen_rect.height();
            while offset < screen_rect.width() {
                clipped.line_segment(
                    [
                        egui::pos2(screen_rect.left() + offset, screen_rect.bottom()),
                        egui::pos2(
                            screen_rect.left() + offset + screen_rect.height(),
                            screen_rect.top(),
                        ),
                    ],
                    hatch,
                );
                offset += 14.0;
            }
            if screen_rect.width() > 64.0 && screen_rect.height() > 28.0 {
                painter.text(
                    screen_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    label,
                    egui::FontId::new(12.0, egui::FontFamily::Proportional),
                    egui::Color32::WHITE,
                );
            }
        }
    }
}

impl ImageEditorApp {
    /// Scene screenshot CI (env LUKE_CAPTURE_EDITOR_CI_SCENE),
    /// diterapkan sekali pada frame pertama:
    /// - `select`: mode Select, objek terpilih, Hapus Objek aktif.
    /// - `inline-text`: edit teks inline, Latar OFF (transparan).
    /// - `color-picker`: popup warna terbuka, HSV + #HEX tampil.
    ///
    /// Tanpa env ini tidak ada perubahan perilaku sama sekali.
    fn apply_ci_scene(&mut self) {
        if self.ci_scene_applied {
            return;
        }
        self.ci_scene_applied = true;
        let Some(scene) = self.ci_scene.clone() else {
            return;
        };
        let (doc_w, doc_h) = self.document.document_dimensions();
        let (w, h) = (doc_w as f32, doc_h as f32);
        match scene.as_str() {
            "select" => {
                self.tool = EditorTool::Select;
                self.document.add_object(
                    Shape::Rectangle {
                        rect: RectF::new(w * 0.25, h * 0.25, w * 0.4, h * 0.4),
                        filled: false,
                    },
                    EditorColor::rgb(0xDC, 0x26, 0x26),
                    4.0,
                );
            }
            "inline-text" => {
                self.tool = EditorTool::Text;
                self.settings.text_background = false;
                self.settings.color = EditorColor::BLACK;
                self.settings.font_size = 36.0;
                self.document.add_object(
                    Shape::Text {
                        position: Point::new(w * 0.2, h * 0.3),
                        text: "Teks inline".to_string(),
                        font_size: 36.0,
                        background: None,
                        style: self.settings.text_style,
                    },
                    EditorColor::BLACK,
                    1.0,
                );
                self.begin_inline_text(false);
            }
            "color-picker" => {
                self.tool = EditorTool::Select;
                self.show_custom_color = true;
                let current = self.settings.color;
                self.hex_input = format!("#{:02X}{:02X}{:02X}", current.r, current.g, current.b);
            }
            _ => return,
        }
        // Scene CI bukan perubahan pengguna: jangan memicu
        // dialog konfirmasi tutup saat workflow menutup jendela.
        self.saved_revision = self.document.revision();
        self.source_is_temp = false;
    }
}

// ---------------------------------------------------------------------------
// eframe::App
// ---------------------------------------------------------------------------

impl eframe::App for ImageEditorApp {
    /// Neutral clear colour matching the canvas, so resizing never flashes
    /// the GL default (the old red flash).
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        palette(visuals.dark_mode).canvas.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.frame_now_ms = (ctx.input(|input| input.time) * 1000.0) as u64;
        if self.copied.is_active(self.frame_now_ms) {
            ctx.request_repaint_after(std::time::Duration::from_millis(
                self.copied.remaining_ms(self.frame_now_ms).max(1),
            ));
        }
        self.apply_style(&ctx);
        self.apply_ci_scene();
        self.handle_shortcuts(&ctx);

        // S6: debounced (350 ms) background-thread size estimate.
        self.poll_estimate(&ctx);
        // S7: preview blur/pixelate dari worker latar.
        self.poll_censor_preview(&ctx);
        self.poll_io(&ctx);
        // RC10: nama berkas di title bar. RC12 B05-N16: tanda `•`
        // menandakan ada perubahan yang belum disimpan.
        let dirty = self.document.revision() != self.saved_revision;
        let marker = if dirty { "• " } else { "" };
        let title = if self.source_name.is_empty() {
            format!("{marker}Luke Capture — Editor")
        } else {
            format!("{marker}{} — Luke Capture Editor", self.source_name)
        };
        if title != self.last_title {
            self.last_title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
        // X with unsaved changes: confirm Simpan / Buang & Keluar / Batal
        // instead of silently killing the editor.
        if ctx.input(|input| input.viewport().close_requested())
            && self.has_unsaved_changes()
            && !self.confirm_close
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_close = true;
        }
        self.confirm_close_window(&ctx);

        self.top_bar(ui);
        self.sub_bar(ui);
        self.status_bar(ui);
        self.canvas(ui);
    }
}

#[cfg(test)]
mod rc11_windows_tests {
    use super::*;

    #[test]
    fn pin_stale_only_after_24h_and_only_pin_png() {
        use std::time::Duration;
        assert!(!pin_file_is_stale(
            "pin-123-456.png",
            Duration::from_secs(23 * 60 * 60)
        ));
        assert!(pin_file_is_stale(
            "pin-123-456.png",
            Duration::from_secs(25 * 60 * 60)
        ));
        assert!(!pin_file_is_stale(
            "screenshot.png",
            Duration::from_secs(72 * 60 * 60)
        ));
        assert!(!pin_file_is_stale(
            "pin-123.txt",
            Duration::from_secs(72 * 60 * 60)
        ));
    }

    #[test]
    fn selection_handles_follow_rotated_frame() {
        // Frame rotated 90 degrees: corners clockwise from the
        // unrotated top-left, now at top-right etc.
        let frame = vec![
            egui::pos2(150.0, 50.0),
            egui::pos2(150.0, 150.0),
            egui::pos2(50.0, 150.0),
            egui::pos2(50.0, 50.0),
        ];
        let handles = selection_handle_positions(&frame);
        assert_eq!(handles[0], egui::pos2(150.0, 50.0));
        assert_eq!(handles[1], egui::pos2(150.0, 100.0));
        assert_eq!(handles[4], egui::pos2(50.0, 150.0));
        // Rotate handle sits outward from the top edge midpoint
        // (here: to the right of the frame).
        let handle = rotate_handle_screen(&frame, egui::pos2(100.0, 100.0));
        assert_eq!(handle, egui::pos2(176.0, 100.0));
    }

    #[test]
    fn font_variant_names_match_registered_families() {
        assert_eq!(
            editor_font_variant_name(FontFamily::Sans, false, false),
            "Segoe UI"
        );
        assert_eq!(
            editor_font_variant_name(FontFamily::Sans, true, true),
            "Segoe UI Bold Italic"
        );
        assert_eq!(
            editor_font_variant_name(FontFamily::Serif, false, true),
            "Georgia Italic"
        );
        assert_eq!(
            editor_font_variant_name(FontFamily::Mono, true, false),
            "Consolas Bold"
        );
    }

    #[test]
    fn swatch_preset_tetap_16_dan_unik() {
        assert_eq!(COLOR_PRESETS.len(), 16);
        let mut sorted = COLOR_PRESETS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 16, "swatch tidak boleh duplikat");
    }
}
