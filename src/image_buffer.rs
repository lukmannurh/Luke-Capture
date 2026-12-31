use crate::config::{ImageFormat, tr};
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ImageBuffer {
    pub width: u32,
    pub height: u32,
    /// RGBA8, tightly packed, top-down.
    pub rgba: Vec<u8>,
}

impl ImageBuffer {
    /// RC10: batas aman dimensi (100 Mpx) agar berkas jahat tidak
    /// mengalokasikan memori tak terbatas.
    pub const MAX_PIXELS: u64 = 100_000_000;

    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, ImageError> {
        if width as u64 * height as u64 > Self::MAX_PIXELS {
            return Err(ImageError::TooLarge { width, height });
        }
        let expected = width as usize * height as usize * 4;
        if rgba.len() != expected {
            return Err(ImageError::InvalidBuffer {
                expected,
                actual: rgba.len(),
            });
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    pub fn from_bgra_top_down(width: u32, height: u32, bgra: &[u8]) -> Result<Self, ImageError> {
        if width as u64 * height as u64 > Self::MAX_PIXELS {
            return Err(ImageError::TooLarge { width, height });
        }
        let expected = width as usize * height as usize * 4;
        if bgra.len() != expected {
            return Err(ImageError::InvalidBuffer {
                expected,
                actual: bgra.len(),
            });
        }
        let mut rgba = Vec::with_capacity(expected);
        for pixel in bgra.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
        Self::new(width, height, rgba)
    }

    pub fn save(&self, path: &Path, format: ImageFormat) -> Result<(), ImageError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = File::create(path)?;
        let mut writer = BufWriter::new(file);
        match format {
            ImageFormat::Png => {
                let encoder = image::codecs::png::PngEncoder::new_with_quality(
                    &mut writer,
                    image::codecs::png::CompressionType::Fast,
                    image::codecs::png::FilterType::Adaptive,
                );
                image::ImageEncoder::write_image(
                    encoder,
                    &self.rgba,
                    self.width,
                    self.height,
                    image::ExtendedColorType::Rgba8,
                )?;
            }
            ImageFormat::Jpeg => {
                let rgb = self.to_rgb();
                let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut writer, 95);
                image::ImageEncoder::write_image(
                    encoder,
                    &rgb,
                    self.width,
                    self.height,
                    image::ExtendedColorType::Rgb8,
                )?;
            }
            ImageFormat::Webp => {
                let encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut writer);
                image::ImageEncoder::write_image(
                    encoder,
                    &self.rgba,
                    self.width,
                    self.height,
                    image::ExtendedColorType::Rgba8,
                )?;
            }
        }
        Ok(())
    }

    /// RGB untuk JPEG: alpha dikomposit di atas putih (JPEG tidak
    /// punya transparansi; tanpa ini piksel transparan jadi hitam).
    fn to_rgb(&self) -> Vec<u8> {
        let mut rgb = Vec::with_capacity(self.width as usize * self.height as usize * 3);
        for pixel in self.rgba.as_chunks::<4>().0 {
            let a = pixel[3] as u32;
            for channel in &pixel[..3] {
                rgb.push(((*channel as u32 * a + 255 * (255 - a)) / 255) as u8);
            }
        }
        rgb
    }
}

#[derive(Debug)]
pub enum ImageError {
    InvalidBuffer {
        expected: usize,
        actual: usize,
    },
    Io(std::io::Error),
    /// RC9 S142a: galat membaca berkas gambar, terpisah dari galat
    /// menulis (`Io`) agar pesannya tidak tertukar. Path absolut
    /// disertakan agar dialog menyebut berkas persisnya (S184).
    Read {
        path: PathBuf,
        error: std::io::Error,
    },
    Encode(image::ImageError),
    /// RC11 S137: galat decode berkas rusak, terpisah dari encode
    /// (varian ini dulu mati: `reader.decode()?` jatuh ke
    /// `From<ImageError>` = Encode, sehingga PNG rusak dilaporkan
    /// "tidak dapat di-encode"). Ukuran berkas disertakan.
    Decode {
        path: PathBuf,
        file_bytes: u64,
        error: image::ImageError,
    },
    /// RC11 S183: berkas kosong dilaporkan eksplisit "(0 byte)",
    /// bukan galat decode/encode generik.
    Empty {
        path: PathBuf,
    },
    TooLarge {
        width: u32,
        height: u32,
    },
}

impl std::fmt::Display for ImageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // S182: Display mengikuti bahasa proses lewat tr()
        // backend, jadi mode EN tidak lagi bocor Indonesia.
        match self {
            Self::InvalidBuffer { expected, actual } => {
                write!(
                    f,
                    "{}: {} {expected} byte, {} {actual} byte",
                    tr("Buffer gambar tidak valid", "Invalid image buffer"),
                    tr("perlu", "needs"),
                    tr("diterima", "got")
                )
            }
            Self::Io(error) => write!(
                f,
                "{}: {error}",
                tr(
                    "File gambar tidak dapat ditulis",
                    "Image file could not be written"
                )
            ),
            Self::Read { path, error } => write!(
                f,
                "{}: {} ({error})",
                tr(
                    "File gambar tidak dapat dibaca",
                    "Image file could not be read"
                ),
                path.display()
            ),
            Self::Encode(error) => write!(
                f,
                "{}: {error}",
                tr("Gambar tidak dapat di-encode", "Image could not be encoded")
            ),
            Self::Decode {
                path,
                file_bytes,
                error,
            } => write!(
                f,
                "{}: {} ({file_bytes} byte; {error})",
                tr("Gambar tidak dapat di-decode", "Image could not be decoded"),
                path.display()
            ),
            Self::Empty { path } => write!(
                f,
                "{}: {} (0 byte)",
                tr("File gambar kosong", "Image file is empty"),
                path.display()
            ),
            Self::TooLarge { width, height } => {
                write!(
                    f,
                    "{}: {width}\u{d7}{height} ({} 100 Mpx)",
                    tr("Gambar terlalu besar", "Image too large"),
                    tr("maks", "max")
                )
            }
        }
    }
}

impl ImageError {
    pub fn display_lang(&self, language: &str) -> String {
        if language != "en" {
            return self.to_string();
        }
        match self {
            Self::InvalidBuffer { expected, actual } => {
                format!("Invalid image buffer: needs {expected} bytes, got {actual}")
            }
            Self::Io(error) => format!("Image file could not be written: {error}"),
            Self::Read { path, error } => {
                format!("Image file could not be read: {} ({error})", path.display())
            }
            Self::Encode(error) => format!("Image could not be encoded: {error}"),
            Self::Decode {
                path,
                file_bytes,
                error,
            } => format!(
                "Image could not be decoded: {} ({file_bytes} bytes; {error})",
                path.display()
            ),
            Self::Empty { path } => {
                format!("Image file is empty: {} (0 byte)", path.display())
            }
            Self::TooLarge { width, height } => {
                format!("Image too large: {width}×{height} (max 100 Mpx)")
            }
        }
    }
}

impl std::error::Error for ImageError {}
impl From<std::io::Error> for ImageError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
impl From<image::ImageError> for ImageError {
    fn from(value: image::ImageError) -> Self {
        Self::Encode(value)
    }
}

impl ImageBuffer {
    pub fn crop(&self, rect: crate::geometry::Rect) -> Result<Self, ImageError> {
        if rect.x < 0
            || rect.y < 0
            || rect.right() > self.width as i32
            || rect.bottom() > self.height as i32
            || rect.is_empty()
        {
            return Err(ImageError::InvalidBuffer {
                expected: self.rgba.len(),
                actual: 0,
            });
        }
        let mut rgba = Vec::with_capacity(rect.width as usize * rect.height as usize * 4);
        for y in rect.y..rect.bottom() {
            let start = (y as usize * self.width as usize + rect.x as usize) * 4;
            let end = start + rect.width as usize * 4;
            rgba.extend_from_slice(&self.rgba[start..end]);
        }
        Self::new(rect.width, rect.height, rgba)
    }

    pub fn resize_nearest(&self, width: u32, height: u32) -> Result<Self, ImageError> {
        if width == 0 || height == 0 {
            return Err(ImageError::InvalidBuffer {
                expected: 1,
                actual: 0,
            });
        }
        if width as u64 * height as u64 > Self::MAX_PIXELS {
            return Err(ImageError::TooLarge { width, height });
        }
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height {
            let source_y = y as u64 * self.height as u64 / height as u64;
            for x in 0..width {
                let source_x = x as u64 * self.width as u64 / width as u64;
                let start = (source_y as usize * self.width as usize + source_x as usize) * 4;
                rgba.extend_from_slice(&self.rgba[start..start + 4]);
            }
        }
        Self::new(width, height, rgba)
    }
}

impl ImageBuffer {
    pub fn encode_to_vec(
        &self,
        format: ImageFormat,
        jpeg_quality: u8,
        webp_lossless: bool,
    ) -> Result<Vec<u8>, ImageError> {
        let mut out = Vec::new();
        match format {
            ImageFormat::Png => {
                let encoder = image::codecs::png::PngEncoder::new_with_quality(
                    &mut out,
                    image::codecs::png::CompressionType::Fast,
                    image::codecs::png::FilterType::Adaptive,
                );
                image::ImageEncoder::write_image(
                    encoder,
                    &self.rgba,
                    self.width,
                    self.height,
                    image::ExtendedColorType::Rgba8,
                )?;
            }
            ImageFormat::Jpeg => {
                let rgb = self.to_rgb();
                let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                    &mut out,
                    jpeg_quality.clamp(1, 100),
                );
                image::ImageEncoder::write_image(
                    encoder,
                    &rgb,
                    self.width,
                    self.height,
                    image::ExtendedColorType::Rgb8,
                )?;
            }
            ImageFormat::Webp => {
                if webp_lossless {
                    let encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut out);
                    image::ImageEncoder::write_image(
                        encoder,
                        &self.rgba,
                        self.width,
                        self.height,
                        image::ExtendedColorType::Rgba8,
                    )?;
                } else {
                    // image crate WebP encoder is lossless-only; lossy export is
                    // provided through optional FFmpeg in the video/editor layer.
                    // Here we still return valid WebP rather than failing.
                    let encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut out);
                    image::ImageEncoder::write_image(
                        encoder,
                        &self.rgba,
                        self.width,
                        self.height,
                        image::ExtendedColorType::Rgba8,
                    )?;
                }
            }
        }
        Ok(out)
    }

    /// Kecilkan nearest-neighbor agar lebar <= `max_width` (thumbnail
    /// frame pertama layar Review). Tidak pernah memperbesar; aspek
    /// dipertahankan, tinggi minimal 1.
    pub fn downscale_max_width(&self, max_width: u32) -> Self {
        if max_width == 0 || self.width <= max_width || self.width == 0 {
            return self.clone();
        }
        let width = max_width;
        let height = ((self.height as u64 * width as u64) / self.width as u64).max(1) as u32;
        if width as u64 * height as u64 > Self::MAX_PIXELS {
            return self.clone();
        }
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height {
            let source_y = (y as u64 * self.height as u64 / height as u64) as u32;
            for x in 0..width {
                let source_x = (x as u64 * self.width as u64 / width as u64) as u32;
                let index = (source_y as usize * self.width as usize + source_x as usize) * 4;
                rgba.extend_from_slice(&self.rgba[index..index + 4]);
            }
        }
        Self {
            width,
            height,
            rgba,
        }
    }

    pub fn load(path: &std::path::Path) -> Result<Self, ImageError> {
        // S184: path absolut di semua pesan galat, agar dialog
        // tidak menyebut path relatif yang ambigu.
        let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        // S183: berkas 0 byte disebut eksplisit "(0 byte)".
        let file_bytes = std::fs::metadata(&absolute)
            .map_err(|error| ImageError::Read {
                path: absolute.clone(),
                error,
            })?
            .len();
        if file_bytes == 0 {
            return Err(ImageError::Empty { path: absolute });
        }
        // S142a: buka berkas = jalur baca; kegagalannya "tidak
        // dapat dibaca", bukan "tidak dapat ditulis".
        let reader = image::ImageReader::open(&absolute).map_err(|error| ImageError::Read {
            path: absolute.clone(),
            error,
        })?;
        let (width, height) = reader
            .into_dimensions()
            .map_err(|error| ImageError::Decode {
                path: absolute.clone(),
                file_bytes,
                error,
            })?;
        if width as u64 * height as u64 > Self::MAX_PIXELS {
            return Err(ImageError::TooLarge { width, height });
        }
        let reader = image::ImageReader::open(&absolute).map_err(|error| ImageError::Read {
            path: absolute.clone(),
            error,
        })?;
        // S137: decode rusak = Decode, bukan Encode.
        let decoded = reader.decode().map_err(|error| ImageError::Decode {
            path: absolute,
            file_bytes,
            error,
        })?;
        let rgba = decoded.to_rgba8();
        let (width, height) = rgba.dimensions();
        Self::new(width, height, rgba.into_raw())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_missing_file_says_cannot_be_read() {
        // S142a: galat baca tidak boleh berbunyi "tidak dapat ditulis".
        let error = ImageBuffer::load(std::path::Path::new(
            "luke-capture-berkas-tidak-ada-9f3b.png",
        ))
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("tidak dapat dibaca"), "{message}");
        assert!(!message.contains("ditulis"), "{message}");
    }

    #[test]
    fn load_corrupt_png_is_decode_error_not_encode() {
        // S137: PNG rusak wajib varian Decode + ukuran berkas,
        // bukan "tidak dapat di-encode".
        let dir =
            std::env::temp_dir().join(format!("luke-capture-image-decode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rusak.png");
        std::fs::write(&path, b"ini bukan PNG sama sekali").unwrap();
        let error = ImageBuffer::load(&path).unwrap_err();
        assert!(
            matches!(error, ImageError::Decode { file_bytes, .. } if file_bytes > 0),
            "{error:?}"
        );
        let message = error.to_string();
        assert!(
            message.contains("di-decode") || message.contains("decoded"),
            "{message}"
        );
        assert!(!message.contains("di-encode"), "{message}");
        // S184: path absolut disebut di pesan.
        assert!(message.contains(&path.display().to_string()), "{message}");
        let en = error.display_lang("en");
        assert!(en.contains("could not be decoded"), "{en}");
        assert!(!en.contains("tidak"), "{en}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_zero_byte_file_says_zero_byte() {
        // S183: berkas kosong = "(0 byte)" eksplisit, dwibahasa.
        let dir =
            std::env::temp_dir().join(format!("luke-capture-image-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("kosong.png");
        std::fs::write(&path, b"").unwrap();
        let error = ImageBuffer::load(&path).unwrap_err();
        assert!(matches!(error, ImageError::Empty { .. }), "{error:?}");
        assert!(error.to_string().contains("(0 byte)"), "{error}");
        assert!(error.display_lang("en").contains("(0 byte)"));
        assert!(error.display_lang("en").contains("empty"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bgra_becomes_rgba_opaque() {
        let image = ImageBuffer::from_bgra_top_down(1, 1, &[30, 20, 10, 0]).unwrap();
        assert_eq!(image.rgba, vec![10, 20, 30, 255]);
    }

    #[test]
    fn thumbnail_downscale_keeps_aspect_and_never_upscales() {
        let image = ImageBuffer::new(1920, 1080, vec![7u8; 1920 * 1080 * 4]).unwrap();
        let thumb = image.downscale_max_width(480);
        assert_eq!((thumb.width, thumb.height), (480, 270));
        assert_eq!(thumb.rgba.len(), 480 * 270 * 4);
        let small = ImageBuffer::new(320, 240, vec![1u8; 320 * 240 * 4]).unwrap();
        let same = small.downscale_max_width(480);
        assert_eq!((same.width, same.height), (320, 240));
    }
}

#[cfg(test)]
mod rc10_tests {
    use super::*;
    #[test]
    fn rejects_over_100_megapixels() {
        assert!(matches!(
            ImageBuffer::new(20000, 6000, Vec::new()),
            Err(ImageError::TooLarge { .. })
        ));
    }
    #[test]
    fn jpeg_rgb_composites_alpha_over_white() {
        let img = ImageBuffer::new(2, 1, vec![0, 0, 0, 0, 255, 0, 0, 128]).unwrap();
        assert_eq!(img.to_rgb(), vec![255, 255, 255, 255, 127, 127]);
    }
    #[test]
    fn resize_and_bgra_reject_over_100_megapixels_before_alloc() {
        let img = ImageBuffer::new(2, 1, vec![0u8; 8]).unwrap();
        assert!(matches!(
            img.resize_nearest(20000, 6000),
            Err(ImageError::TooLarge { .. })
        ));
        assert!(matches!(
            ImageBuffer::from_bgra_top_down(20000, 6000, &[]),
            Err(ImageError::TooLarge { .. })
        ));
    }
    #[test]
    fn error_display_english() {
        let e = ImageError::TooLarge {
            width: 20000,
            height: 6000,
        };
        assert!(e.display_lang("en").contains("too large"));
        assert!(e.display_lang("id").contains("terlalu besar"));
    }
}
