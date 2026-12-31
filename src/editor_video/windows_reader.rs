use crate::editor_video::{
    RawFrameFormat, duration_from_hns, effective_stride, hns_from_duration, normalize_nv12,
    nv12_to_rgba, yuy2_to_rgba,
};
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
    /// RC10: MFShutdown berpasangan saat reader terakhir lepas.
    _mf: crate::encode::windows::MfGuard,
    pub info: VideoInfo,
    /// Path lengkap file sumber, wajib disertakan di setiap error (T8).
    pub path: PathBuf,
    /// Format frame yang benar-benar diterima decoder: RGB32
    /// normal, NV12/YUY2 fallback bila konversi warna ditolak
    /// (0xC00D36B4 pada sebagian decoder LTSC, RC8 1.1).
    format: RawFrameFormat,
    /// Stride bertanda S038: negatif = bottom-up.
    stride: i32,
}

/// Error buka video selalu memuat nama + path lengkap file dan
/// HRESULT, tidak pernah hanya kode seperti `0xC00D36B8` (rc6 T8).
fn open_error(path: &Path, stage: &str, error: windows::core::Error) -> String {
    format!(
        "{}: {}\n{stage}: {error} (HRESULT {})",
        crate::app::windows::tr("Video tidak dapat dibuka", "Could not open video"),
        path.display(),
        format_hresult(error.code().0)
    )
}

impl SourceReader {
    pub fn open(path: &Path) -> Result<Self, String> {
        // SAFETY: semua panggilan MF di blok ini memakai handle
        // yang baru dibuat/dimiliki fungsi ini; path UTF-16
        // null-terminated hidup selama pemanggilan.
        let mf = crate::encode::windows::MfGuard::acquire().map_err(|error| {
            format!(
                "{}: {}\n{error}",
                crate::app::windows::tr("Video tidak dapat dibuka", "Could not open video"),
                path.display()
            )
        })?;
        // SAFETY: antarmuka MF dimiliki lokal; path UTF-16 hidup
        // selama pemanggilan.
        unsafe {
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
            MFCreateAttributes(&mut attributes, 2).map_err(|error| {
                open_error(
                    path,
                    crate::app::windows::tr(
                        "Atribut Source Reader gagal dibuat",
                        "Failed to create Source Reader attributes",
                    ),
                    error,
                )
            })?;
            let attributes = attributes.ok_or_else(|| {
                format!(
                    "{}: {}\n{}",
                    crate::app::windows::tr("Video tidak dapat dibuka", "Could not open video"),
                    path.display(),
                    crate::app::windows::tr(
                        "Atribut Source Reader kosong dari Media Foundation",
                        "Media Foundation returned empty Source Reader attributes",
                    )
                )
            })?;
            attributes
                .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                .map_err(|error| {
                    open_error(
                        path,
                        crate::app::windows::tr(
                            "Video processing Source Reader gagal diaktifkan",
                            "Failed to enable Source Reader video processing",
                        ),
                        error,
                    )
                })?;
            // Transform hardware dimatikan agar perilaku sama di
            // iGPU lama/LTSC dan CI (sama seperti jalur validasi).
            let _ = attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0);
            let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
            let reader = MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), &attributes).map_err(
                |error| {
                    open_error(
                        path,
                        crate::app::windows::tr(
                            "Source Reader gagal dibuat",
                            "Failed to create Source Reader",
                        ),
                        error,
                    )
                },
            )?;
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
                .map_err(|error| {
                    open_error(
                        path,
                        crate::app::windows::tr(
                            "Stream video tidak ditemukan",
                            "Video stream not found",
                        ),
                        error,
                    )
                })?;
            let native = reader
                .GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0)
                .map_err(|error| {
                    open_error(
                        path,
                        crate::app::windows::tr(
                            "Media type video tidak terbaca",
                            "Could not read video media type",
                        ),
                        error,
                    )
                })?;
            let frame_size = native.GetUINT64(&MF_MT_FRAME_SIZE).map_err(|error| {
                open_error(
                    path,
                    crate::app::windows::tr(
                        "Ukuran frame video tidak terbaca",
                        "Could not read video frame size",
                    ),
                    error,
                )
            })?;
            let width = (frame_size >> 32) as u32;
            let height = frame_size as u32;
            // Odd dimensions are valid video and the converters
            // handle them; only degenerate sizes are rejected.
            if width < 2 || height < 2 {
                return Err(format!(
                    "{}: {}\n{} {width}x{height}",
                    crate::app::windows::tr("Video tidak dapat dibuka", "Could not open video"),
                    path.display(),
                    crate::app::windows::tr(
                        "Dimensi video terlalu kecil",
                        "Video dimensions are too small"
                    )
                ));
            }
            // Coba RGB32 dulu; bila decoder tetap menolak
            // (sebagian LTSC debloat), fallback NV12 lalu YUY2
            // dan konversi sendiri ke RGBA (helper murni).
            let candidates = [
                (RawFrameFormat::Rgb32, MFVideoFormat_RGB32),
                (RawFrameFormat::Nv12, MFVideoFormat_NV12),
                (RawFrameFormat::Yuy2, MFVideoFormat_YUY2),
            ];
            let mut chosen: Option<(RawFrameFormat, i32)> = None;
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
                // RC10: frame size eksplisit agar MF melaporkan
                // stride untuk dimensi sebenarnya (1366x768).
                let _ = output.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64);
                match reader.SetCurrentMediaType(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    None,
                    &output,
                ) {
                    Ok(()) => {
                        // S038: MF_MT_DEFAULT_STRIDE bertanda;
                        // negatif berarti bottom-up dan TIDAK
                        // boleh dibaca sebagai usize raksasa.
                        let stride = reader
                            .GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
                            .ok()
                            .and_then(|media| media.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok())
                            .map(|value| value as i32)
                            .filter(|value| *value != 0)
                            .unwrap_or(match format {
                                RawFrameFormat::Rgb32 => width as i32 * 4,
                                RawFrameFormat::Nv12 => width as i32,
                                RawFrameFormat::Yuy2 => width as i32 * 2,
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
                        crate::app::windows::tr(
                            "Preview RGB32/NV12/YUY2 semuanya ditolak decoder",
                            "RGB32/NV12/YUY2 preview all rejected by the decoder",
                        ),
                        error,
                    ),
                    None => format!(
                        "{}: {}\n{}",
                        crate::app::windows::tr("Video tidak dapat dibuka", "Could not open video"),
                        path.display(),
                        crate::app::windows::tr(
                            "Media type preview gagal dibuat",
                            "Failed to create preview media type",
                        )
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
                .map(duration_from_hns)
                .unwrap_or(Duration::from_secs(1));
            let has_audio = reader
                .GetNativeMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, 0)
                .is_ok();
            Ok(Self {
                reader,
                _mf: mf,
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

    /// RC10: thumbnail tidak boleh hitam total hanya karena klip
    /// diawali layar hitam; coba 0/0,1/0,6/1,0/1,5 detik dan ambil
    /// frame pertama yang punya piksel non-hitam.
    pub fn thumbnail_frame(&self) -> Result<ImageBuffer, String> {
        let mut frame = self.frame_at(Duration::ZERO)?;
        for millis in [100_u64, 600, 1_000, 1_500] {
            let non_black = frame
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[0] > 8 || pixel[1] > 8 || pixel[2] > 8)
                .count();
            if non_black > 0 {
                break;
            }
            if let Ok(next) = self.frame_at(Duration::from_millis(millis)) {
                frame = next;
            }
        }
        Ok(frame)
    }

    /// Seek eksplisit ke posisi waktu, dipakai `frame_at` dan
    /// pemutar Review (worker thread meminta seek hanya saat perlu).
    pub fn seek(&self, time: Duration) -> Result<(), String> {
        // SAFETY: reader dimiliki self; PROPVARIANT lokal diisi penuh
        // sebelum dipakai dan tidak ada pointer yang keluar fungsi.
        unsafe {
            let mut position = PROPVARIANT::default();
            (*position.Anonymous.Anonymous).vt = VT_I8;
            (*position.Anonymous.Anonymous).Anonymous.hVal = hns_from_duration(time);
            self.reader
                .SetCurrentPosition(&GUID::zeroed(), &position)
                .map_err(|error| {
                    open_error(
                        &self.path,
                        crate::app::windows::tr("Seek video gagal", "Video seek failed"),
                        error,
                    )
                })
        }
    }

    /// Satu sampel video berikutnya dari posisi sekarang, TANPA
    /// seek. `Ok(None)` berarti akhir stream. Timestamp dalam 100 ns
    /// (satuan Media Foundation).
    pub fn next_sample(&self) -> Result<Option<(i64, ImageBuffer)>, String> {
        // SAFETY: reader dimiliki self; buffer sample dikunci,
        // disalin penuh, lalu dibuka kuncinya sebelum dipakai.
        unsafe {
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
                .map_err(|error| {
                    open_error(
                        &self.path,
                        crate::app::windows::tr(
                            "Frame video gagal dibaca",
                            "Failed to read video frame",
                        ),
                        error,
                    )
                })?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
            let Some(sample) = sample else {
                return Ok(None);
            };
            let buffer = sample.ConvertToContiguousBuffer().map_err(|error| {
                open_error(
                    &self.path,
                    crate::app::windows::tr(
                        "Buffer frame video gagal dibuat",
                        "Failed to create video frame buffer",
                    ),
                    error,
                )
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
                    open_error(
                        &self.path,
                        crate::app::windows::tr(
                            "Buffer frame video gagal dikunci",
                            "Failed to lock video frame buffer",
                        ),
                        error,
                    )
                })?;
            if pointer.is_null() {
                let _ = buffer.Unlock();
                return Err(format!(
                    "{}: {}\n{}",
                    crate::app::windows::tr("Video tidak dapat dibuka", "Could not open video"),
                    self.path.display(),
                    crate::app::windows::tr(
                        "Buffer frame video kosong dari Media Foundation",
                        "Media Foundation returned an empty video frame buffer",
                    )
                ));
            }
            let bytes = std::slice::from_raw_parts(pointer, current_length as usize).to_vec();
            let _ = buffer.Unlock();
            let width = self.info.width;
            let height = self.info.height;
            // RC10 akar diagonal: pitch sebenarnya diturunkan
            // dari panjang buffer bila stride terdeklarasi
            // mengasumsikan rapat (1366 -> pitch 1376).
            let stride = effective_stride(self.stride, bytes.len(), width, height, self.format);
            let pitch = stride.unsigned_abs() as usize;
            let bottom_up = stride < 0;
            let converted = match self.format {
                RawFrameFormat::Rgb32 => {
                    let row_bytes = width as usize * 4;
                    if pitch < row_bytes || bytes.len() < pitch * height as usize {
                        Err(format!(
                            "{} {} {}, {} {}x{}x4",
                            crate::app::windows::tr("buffer RGB32", "RGB32 buffer"),
                            bytes.len(),
                            crate::app::windows::tr("byte", "bytes"),
                            crate::app::windows::tr("perlu", "needs"),
                            width,
                            height
                        ))
                    } else {
                        let mut tight = vec![0u8; row_bytes * height as usize];
                        for row in 0..height as usize {
                            let source_row = if bottom_up {
                                height as usize - 1 - row
                            } else {
                                row
                            };
                            tight[row * row_bytes..(row + 1) * row_bytes].copy_from_slice(
                                &bytes[source_row * pitch..source_row * pitch + row_bytes],
                            );
                        }
                        ImageBuffer::from_bgra_top_down(width, height, &tight)
                            .map_err(|error| error.to_string())
                    }
                }
                RawFrameFormat::Nv12 => normalize_nv12(&bytes, width, height, stride)
                    .and_then(|tight| nv12_to_rgba(&tight, width, height, width as usize))
                    .and_then(|rgba| ImageBuffer::new(width, height, rgba).ok())
                    .ok_or_else(|| {
                        format!(
                            "{} {} {} stride {} {} {}x{}",
                            crate::app::windows::tr("buffer NV12", "NV12 buffer"),
                            bytes.len(),
                            crate::app::windows::tr("byte", "bytes"),
                            stride,
                            crate::app::windows::tr("tidak cukup untuk", "is too small for"),
                            width,
                            height
                        )
                    }),
                RawFrameFormat::Yuy2 => {
                    // Packed pairs: ceil(w/2)*4 bytes per row,
                    // which also covers odd widths.
                    let row_bytes = (width as usize).div_ceil(2) * 4;
                    let tight = if pitch >= row_bytes && bytes.len() >= pitch * height as usize {
                        let mut tight = vec![0u8; row_bytes * height as usize];
                        for row in 0..height as usize {
                            let source_row = if bottom_up {
                                height as usize - 1 - row
                            } else {
                                row
                            };
                            tight[row * row_bytes..(row + 1) * row_bytes].copy_from_slice(
                                &bytes[source_row * pitch..source_row * pitch + row_bytes],
                            );
                        }
                        Some(tight)
                    } else {
                        None
                    };
                    tight
                        .and_then(|tight| yuy2_to_rgba(&tight, width, height, row_bytes))
                        .and_then(|rgba| ImageBuffer::new(width, height, rgba).ok())
                        .ok_or_else(|| {
                            format!(
                                "{} {} {} stride {} {} {}x{}",
                                crate::app::windows::tr("buffer YUY2", "YUY2 buffer"),
                                bytes.len(),
                                crate::app::windows::tr("byte", "bytes"),
                                stride,
                                crate::app::windows::tr("tidak cukup untuk", "is too small for"),
                                width,
                                height
                            )
                        })
                }
            };
            let frame = converted.map_err(|error| {
                format!(
                    "{}: {}\n{}: {error}",
                    crate::app::windows::tr("Video tidak dapat dibuka", "Could not open video"),
                    self.path.display(),
                    crate::app::windows::tr("Frame preview tidak valid", "Invalid preview frame")
                )
            })?;
            Ok(Some((timestamp, frame)))
        }
    }

    /// Frame berikutnya tanpa seek. Jalur ini dipakai pemutar
    /// Review: decode berurutan jauh lebih murah daripada seek per
    /// frame, dan itulah akar pratinjau yang tersendat.
    pub fn next_frame(&self) -> Result<Option<ImageBuffer>, String> {
        Ok(self.next_sample()?.map(|(_, frame)| frame))
    }

    /// Frame pada posisi waktu tertentu. Tetap dipakai thumbnail dan
    /// pengambilan frame acak; seek + baca sampai timestamp cocok.
    pub fn frame_at(&self, time: Duration) -> Result<ImageBuffer, String> {
        self.seek(time)?;
        let target_hns = hns_from_duration(time);
        // Seek MF mendarat di keyframe sebelum target; sampel pertama
        // bisa jauh lebih awal (mis. kepala hitam 0,5 detik). Lewati
        // sampel yang timestamp-nya < target-50ms. A long GOP can
        // put the keyframe thousands of frames before the target,
        // so there is no small fixed sample cap; instead stop if
        // timestamps stop advancing (corrupt stream guard).
        let mut last_timestamp: Option<i64> = None;
        let mut stagnant = 0u32;
        loop {
            let Some((timestamp, frame)) = self.next_sample()? else {
                break;
            };
            if last_timestamp == Some(timestamp) {
                stagnant += 1;
                if stagnant > 1_000 {
                    break;
                }
            } else {
                stagnant = 0;
                last_timestamp = Some(timestamp);
            }
            if timestamp < target_hns - 500_000 {
                continue;
            }
            return Ok(frame);
        }
        Err(format!(
            "{}: {}",
            crate::app::windows::tr("Frame preview tidak tersedia", "Preview frame unavailable"),
            self.path.display()
        ))
    }
}
