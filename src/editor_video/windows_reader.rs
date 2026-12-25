use crate::editor_video::{RawFrameFormat, nv12_to_rgba, yuy2_to_rgba};
use crate::encode::format_hresult;
use crate::image_buffer::ImageBuffer;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Variant::VT_I8;
use windows::core::{GUID, PCWSTR};

pub struct VideoInfo {
    pub duration: Duration,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
}

pub struct SourceReader {
    reader: IMFSourceReader,
    pub info: VideoInfo,
    /// Path lengkap file sumber, wajib disertakan di setiap error (T8).
    pub path: PathBuf,
    /// Format frame yang benar-benar diterima decoder: RGB32
    /// normal, NV12/YUY2 fallback bila konversi warna ditolak
    /// (0xC00D36B4 pada sebagian decoder LTSC, RC8 1.1).
    format: RawFrameFormat,
    stride: usize,
}

/// Error buka video selalu memuat nama + path lengkap file dan
/// HRESULT, tidak pernah hanya kode seperti `0xC00D36B8` (rc6 T8).
fn open_error(path: &Path, stage: &str, error: windows::core::Error) -> String {
    format!(
        "Video tidak dapat dibuka: {}\n{stage}: {error} (HRESULT {})",
        path.display(),
        format_hresult(error.code().0)
    )
}

impl SourceReader {
    pub fn open(path: &Path) -> Result<Self, String> {
        // SAFETY: semua panggilan MF di blok ini memakai handle
        // yang baru dibuat/dimiliki fungsi ini; path UTF-16
        // null-terminated hidup selama pemanggilan.
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                .map_err(|error| open_error(path, "Media Foundation gagal dimulai", error))?;
            // RC8 1.1 (root cause thumbnail Review kosong +
            // 0xC00D36B4): Source Reader WAJIB dibuat dengan
            // MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING agar MF
            // menyisipkan konverter warna untuk permintaan RGB32.
            // Tanpa atribut ini decoder H.264 menolak
            // SetCurrentMediaType(RGB32) dengan
            // MF_E_INVALIDMEDIATYPE (0xC00D36B4). Jalur validasi
            // encode/windows.rs selalu menyetelnya; reader ini
            // sebelumnya tidak.
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 2)
                .map_err(|error| open_error(path, "Atribut Source Reader gagal dibuat", error))?;
            let attributes = attributes.ok_or_else(|| {
                format!(
                    "Video tidak dapat dibuka: {}\nAtribut Source Reader kosong dari Media Foundation",
                    path.display()
                )
            })?;
            attributes
                .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                .map_err(|error| {
                    open_error(
                        path,
                        "Video processing Source Reader gagal diaktifkan",
                        error,
                    )
                })?;
            // Transform hardware dimatikan agar perilaku sama di
            // iGPU lama/LTSC dan CI (sama seperti jalur validasi).
            let _ = attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0);
            let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
            let reader = MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), &attributes)
                .map_err(|error| open_error(path, "Source Reader gagal dibuat", error))?;
            if let Err(error) =
                reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
            {
                crate::logging::log(&format!(
                    "Video editor {}: reset pilihan stream gagal (HRESULT {}): {error}",
                    path.display(),
                    format_hresult(error.code().0)
                ));
            }
            reader
                .SetStreamSelection(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, true)
                .map_err(|error| open_error(path, "Stream video tidak ditemukan", error))?;
            let native = reader
                .GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0)
                .map_err(|error| open_error(path, "Media type video tidak terbaca", error))?;
            let frame_size = native
                .GetUINT64(&MF_MT_FRAME_SIZE)
                .map_err(|error| open_error(path, "Ukuran frame video tidak terbaca", error))?;
            let width = (frame_size >> 32) as u32;
            let height = frame_size as u32;
            // Coba RGB32 dulu; bila decoder tetap menolak
            // (sebagian LTSC debloat), fallback NV12 lalu YUY2
            // dan konversi sendiri ke RGBA (helper murni).
            let candidates = [
                (RawFrameFormat::Rgb32, MFVideoFormat_RGB32),
                (RawFrameFormat::Nv12, MFVideoFormat_NV12),
                (RawFrameFormat::Yuy2, MFVideoFormat_YUY2),
            ];
            let mut chosen: Option<(RawFrameFormat, usize)> = None;
            let mut last_error: Option<windows::core::Error> = None;
            for (format, subtype) in candidates {
                let output = match MFCreateMediaType() {
                    Ok(output) => output,
                    Err(error) => {
                        last_error = Some(error);
                        continue;
                    }
                };
                if output
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .is_err()
                    || output.SetGUID(&MF_MT_SUBTYPE, &subtype).is_err()
                {
                    continue;
                }
                match reader.SetCurrentMediaType(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    None,
                    &output,
                ) {
                    Ok(()) => {
                        let stride = reader
                            .GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
                            .ok()
                            .and_then(|media| media.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok())
                            .map(|value| value as usize)
                            .filter(|value| *value > 0)
                            .unwrap_or(match format {
                                RawFrameFormat::Rgb32 => width as usize * 4,
                                RawFrameFormat::Nv12 => width as usize,
                                RawFrameFormat::Yuy2 => width as usize * 2,
                            });
                        chosen = Some((format, stride));
                        break;
                    }
                    Err(error) => {
                        crate::logging::log(&format!(
                            "Video editor {}: format preview {format:?} ditolak (HRESULT {}), mencoba fallback",
                            path.display(),
                            format_hresult(error.code().0)
                        ));
                        last_error = Some(error);
                    }
                }
            }
            let Some((format, stride)) = chosen else {
                return Err(match last_error {
                    Some(error) => open_error(
                        path,
                        "Preview RGB32/NV12/YUY2 semuanya ditolak decoder",
                        error,
                    ),
                    None => format!(
                        "Video tidak dapat dibuka: {}\nMedia type preview gagal dibuat",
                        path.display()
                    ),
                });
            };
            if format != RawFrameFormat::Rgb32 {
                crate::logging::log(&format!(
                    "Video editor {}: memakai fallback {format:?} stride {stride}",
                    path.display()
                ));
            }
            let duration = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .ok()
                .map(|value| value.Anonymous.Anonymous.Anonymous.hVal)
                .map(|hns: i64| Duration::from_nanos((hns.max(0) as u64) * 100))
                .unwrap_or(Duration::from_secs(1));
            let has_audio = reader
                .GetNativeMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, 0)
                .is_ok();
            Ok(Self {
                reader,
                path: path.to_path_buf(),
                info: VideoInfo {
                    duration,
                    width,
                    height,
                    has_audio,
                },
                format,
                stride,
            })
        }
    }

    /// Format frame terpilih (untuk log/diagnostik CI).
    pub fn frame_format(&self) -> RawFrameFormat {
        self.format
    }

    pub fn frame_at(&self, time: Duration) -> Result<ImageBuffer, String> {
        // SAFETY: reader dimiliki self; buffer sample dikunci,
        // disalin penuh, lalu dibuka kuncinya sebelum dipakai.
        unsafe {
            let mut position = PROPVARIANT::default();
            (*position.Anonymous.Anonymous).vt = VT_I8;
            (*position.Anonymous.Anonymous).Anonymous.hVal = (time.as_nanos() / 100) as i64;
            self.reader
                .SetCurrentPosition(&GUID::zeroed(), &position)
                .map_err(|error| open_error(&self.path, "Seek video gagal", error))?;
            for _ in 0..120 {
                let mut stream_index = 0;
                let mut flags = 0;
                let mut timestamp = 0;
                let mut sample = None;
                self.reader
                    .ReadSample(
                        MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                        0,
                        Some(&mut stream_index),
                        Some(&mut flags),
                        Some(&mut timestamp),
                        Some(&mut sample),
                    )
                    .map_err(|error| open_error(&self.path, "Frame video gagal dibaca", error))?;
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
                let Some(sample) = sample else { continue };
                let buffer = sample.ConvertToContiguousBuffer().map_err(|error| {
                    open_error(&self.path, "Buffer frame video gagal dibuat", error)
                })?;
                let mut pointer = std::ptr::null_mut();
                let mut max_length = 0;
                let mut current_length = 0;
                buffer
                    .Lock(
                        &mut pointer,
                        Some(&mut max_length),
                        Some(&mut current_length),
                    )
                    .map_err(|error| {
                        open_error(&self.path, "Buffer frame video gagal dikunci", error)
                    })?;
                if pointer.is_null() {
                    let _ = buffer.Unlock();
                    return Err(format!(
                        "Video tidak dapat dibuka: {}\nBuffer frame video kosong dari Media Foundation",
                        self.path.display()
                    ));
                }
                let bytes = std::slice::from_raw_parts(pointer, current_length as usize).to_vec();
                let _ = buffer.Unlock();
                let width = self.info.width;
                let height = self.info.height;
                let converted = match self.format {
                    RawFrameFormat::Rgb32 => {
                        let expected = (width as usize)
                            .checked_mul(height as usize)
                            .and_then(|pixels| pixels.checked_mul(4));
                        match expected {
                            Some(expected) if bytes.len() >= expected => {
                                ImageBuffer::from_bgra_top_down(width, height, &bytes[..expected])
                                    .map_err(|error| error.to_string())
                            }
                            _ => Err(format!(
                                "buffer RGB32 {} byte, perlu {}x{}x4",
                                bytes.len(),
                                width,
                                height
                            )),
                        }
                    }
                    RawFrameFormat::Nv12 => nv12_to_rgba(&bytes, width, height, self.stride)
                        .and_then(|rgba| ImageBuffer::new(width, height, rgba).ok())
                        .ok_or_else(|| {
                            format!(
                                "buffer NV12 {} byte stride {} tidak cukup untuk {}x{}",
                                bytes.len(),
                                self.stride,
                                width,
                                height
                            )
                        }),
                    RawFrameFormat::Yuy2 => yuy2_to_rgba(&bytes, width, height, self.stride)
                        .and_then(|rgba| ImageBuffer::new(width, height, rgba).ok())
                        .ok_or_else(|| {
                            format!(
                                "buffer YUY2 {} byte stride {} tidak cukup untuk {}x{}",
                                bytes.len(),
                                self.stride,
                                width,
                                height
                            )
                        }),
                };
                return converted.map_err(|error| {
                    format!(
                        "Video tidak dapat dibuka: {}\nFrame preview tidak valid: {error}",
                        self.path.display()
                    )
                });
            }
        }
        Err(format!(
            "Frame preview tidak tersedia: {}",
            self.path.display()
        ))
    }
}
