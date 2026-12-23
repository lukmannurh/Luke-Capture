use crate::config::ImageFormat;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct ImageBuffer {
    pub width: u32,
    pub height: u32,
    /// RGBA8, tightly packed, top-down.
    pub rgba: Vec<u8>,
}

impl ImageBuffer {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, ImageError> {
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
                let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut writer, 92);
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

    fn to_rgb(&self) -> Vec<u8> {
        let mut rgb = Vec::with_capacity(self.width as usize * self.height as usize * 3);
        for pixel in self.rgba.as_chunks::<4>().0 {
            rgb.extend_from_slice(&pixel[..3]);
        }
        rgb
    }
}

#[derive(Debug)]
pub enum ImageError {
    InvalidBuffer { expected: usize, actual: usize },
    Io(std::io::Error),
    Encode(image::ImageError),
}

impl std::fmt::Display for ImageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidBuffer { expected, actual } => {
                write!(
                    f,
                    "Buffer gambar tidak valid: perlu {expected} byte, diterima {actual} byte"
                )
            }
            Self::Io(error) => write!(f, "File gambar tidak dapat ditulis: {error}"),
            Self::Encode(error) => write!(f, "Gambar tidak dapat di-encode: {error}"),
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

    pub fn load(path: &std::path::Path) -> Result<Self, ImageError> {
        let decoded = image::ImageReader::open(path)?.decode()?;
        let rgba = decoded.to_rgba8();
        let (width, height) = rgba.dimensions();
        Self::new(width, height, rgba.into_raw())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_becomes_rgba_opaque() {
        let image = ImageBuffer::from_bgra_top_down(1, 1, &[30, 20, 10, 0]).unwrap();
        assert_eq!(image.rgba, vec![10, 20, 30, 255]);
    }
}
