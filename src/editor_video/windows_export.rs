//! Export MP4/GIF native RC9 tanpa FFmpeg.
//!
//! MP4: `IMFSourceReader` (decode NV12 + PCM 48 kHz stereo)
//! -> trim/split (seek per segmen dipertahankan) -> crop NV12
//! -> volume/mute -> time-stretch audio pitch-preserving ->
//! `Mp4Writer` yang sama dengan rekaman (H.264 Main, fallback
//! hardware->software, finalize + validasi Source Reader).
//! Kecepatan video diterapkan lewat pemetaan timestamp output;
//! writer mengkanonikkan ke slot fps (duplikat dibuang, celah
//! diisi frame terakhir), jadi durasi hasil tepat 1/kecepatan.
//!
//! GIF: encoder Rust bawaan (`super::gif`), frame diambil dari
//! Source Reader preview pada 10 fps, lebar maks 480 px,
//! streaming satu frame (hemat RAM).

use super::gif::{GifFrame, GifWriter};
use super::{
    RawFrameFormat, VideoEdit, crop_nv12, effective_stride, hns_from_duration, normalize_nv12,
    StreamingPeaks, partial_path, replace_output_atomic, yuy2_to_rgba,
};
use crate::app::windows::tr;
use crate::audio::{StereoTimeStretch, canonical_audio_timestamp_hns, soft_limit};
use crate::encode::format_hresult;
use crate::encode::windows::Mp4Writer;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Variant::VT_I8;
use windows::core::{GUID, PCWSTR};

#[derive(Debug, Clone)]
pub struct NativeExportReport {
    pub output: PathBuf,
    pub duration: Duration,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
    pub frames_written: u64,
}

fn mf_error(stage: &str, error: windows::core::Error) -> String {
    format!(
        "{stage}: {error} (HRESULT {})",
        format_hresult(error.code().0)
    )
}

fn open_reader(path: &Path) -> Result<IMFSourceReader, String> {
    // RC10: pemanggil memegang MfGuard selama export; MFStartup
    // di sini berpasangan lewat refcount yang sama.
    // SAFETY: antarmuka MF dimiliki lokal; path UTF-16 hidup
    // selama pemanggilan.
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 2).map_err(|error| {
            mf_error(
                tr(
                    "Atribut Source Reader gagal dibuat",
                    "Failed to create Source Reader attributes",
                ),
                error,
            )
        })?;
        let attributes = attributes.ok_or_else(|| {
            tr(
                "Atribut Source Reader kosong dari Media Foundation",
                "Media Foundation returned empty Source Reader attributes",
            )
            .to_string()
        })?;
        attributes
            .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
            .map_err(|error| {
                mf_error(
                    tr(
                        "Video processing Source Reader gagal diaktifkan",
                        "Failed to enable Source Reader video processing",
                    ),
                    error,
                )
            })?;
        let _ = attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0);
        let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
        MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), &attributes).map_err(|error| {
            format!(
                "{}: {}\n{}",
                tr("Video tidak dapat dibuka", "Could not open video"),
                path.display(),
                mf_error(
                    tr(
                        "Source Reader gagal dibuat",
                        "Failed to create Source Reader"
                    ),
                    error,
                )
            )
        })
    }
}

struct StreamLayout {
    video_index: u32,
    audio_index: Option<u32>,
    width: u32,
    height: u32,
    fps: u32,
}

fn probe_streams(reader: &IMFSourceReader, path: &Path) -> Result<StreamLayout, String> {
    // SAFETY: reader dimiliki pemanggil; media type dibaca saja.
    unsafe {
        let mut video: Option<(u32, u32, u32, u32)> = None;
        let mut audio_index: Option<u32> = None;
        for index in 0..64u32 {
            // Sparse stream numbering: keep probing past an
            // error index instead of missing later streams.
            let Ok(media) = reader.GetNativeMediaType(index, 0) else {
                continue;
            };
            let Ok(major) = media.GetGUID(&MF_MT_MAJOR_TYPE) else {
                continue;
            };
            if major == MFMediaType_Video && video.is_none() {
                let size = media.GetUINT64(&MF_MT_FRAME_SIZE).map_err(|error| {
                    mf_error(
                        tr(
                            "Ukuran frame video tidak terbaca",
                            "Could not read video frame size",
                        ),
                        error,
                    )
                })?;
                let frame_rate = media.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0);
                let (num, den) = ((frame_rate >> 32) as u32, frame_rate as u32);
                let fps = if den > 0 && num > 0 {
                    ((num as f64 / den as f64).round() as u32).clamp(1, 60)
                } else {
                    30
                };
                video = Some((index, (size >> 32) as u32, size as u32, fps));
            } else if major == MFMediaType_Audio && audio_index.is_none() {
                audio_index = Some(index);
            }
        }
        let Some((video_index, width, height, fps)) = video else {
            return Err(format!(
                "{}: {}",
                tr("Stream video tidak ditemukan", "Video stream not found"),
                path.display()
            ));
        };
        Ok(StreamLayout {
            video_index,
            audio_index,
            width,
            height,
            fps,
        })
    }
}

/// RC10: fallback format export NV12 -> RGB32 -> YUY2 (decoder
/// LTSC yang menolak NV12 tidak lagi menggagalkan export;
/// frame RGB32/YUY2 dikonversi ke NV12 di `frame_to_nv12`).
fn set_video_type(
    reader: &IMFSourceReader,
    index: u32,
    width: u32,
    height: u32,
) -> Result<(RawFrameFormat, i32), String> {
    let candidates = [
        (RawFrameFormat::Nv12, MFVideoFormat_NV12),
        (RawFrameFormat::Rgb32, MFVideoFormat_RGB32),
        (RawFrameFormat::Yuy2, MFVideoFormat_YUY2),
    ];
    let mut last_error: Option<String> = None;
    for (format, subtype) in candidates {
        // SAFETY: reader dimiliki pemanggil.
        let result = unsafe {
            let media = MFCreateMediaType().map_err(|error| {
                mf_error(
                    tr(
                        "Media type video gagal dibuat",
                        "Failed to create video media type",
                    ),
                    error,
                )
            })?;
            let _ = media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
            let _ = media.SetGUID(&MF_MT_SUBTYPE, &subtype);
            let _ = media.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64);
            reader
                .SetCurrentMediaType(index, None, &media)
                .map_err(|error| {
                    mf_error(
                        tr(
                            "Decoder video untuk export ditolak",
                            "Video decoder for export was rejected",
                        ),
                        error,
                    )
                })?;
            // Stride bertanda; negatif = bottom-up. Pitch
            // sebenarnya diverifikasi per buffer lewat
            // effective_stride (akar diagonal 1366).
            let stride = reader
                .GetCurrentMediaType(index)
                .ok()
                .and_then(|current| current.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok())
                .map(|value| value as i32)
                .filter(|value| *value != 0)
                .unwrap_or(match format {
                    RawFrameFormat::Nv12 => width as i32,
                    RawFrameFormat::Rgb32 => width as i32 * 4,
                    RawFrameFormat::Yuy2 => width as i32 * 2,
                });
            Ok::<(RawFrameFormat, i32), String>((format, stride))
        };
        match result {
            Ok(chosen) => {
                if chosen.0 != RawFrameFormat::Nv12 {
                    crate::logging::log(&format!(
                        "export native: NV12 ditolak, memakai fallback {:?} stride {}",
                        chosen.0, chosen.1
                    ));
                }
                return Ok(chosen);
            }
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        tr(
            "Decoder NV12/RGB32/YUY2 semuanya ditolak",
            "NV12/RGB32/YUY2 decoders all rejected",
        )
        .to_string()
    }))
}

/// Frame mentah format apa pun -> NV12 rapat top-down, menghormati
/// pitch sebenarnya dari panjang buffer (RC10 diagonal).
fn frame_to_nv12(
    bytes: &[u8],
    format: RawFrameFormat,
    declared_stride: i32,
    width: u32,
    height: u32,
) -> Option<Vec<u8>> {
    let stride = effective_stride(declared_stride, bytes.len(), width, height, format);
    match format {
        RawFrameFormat::Nv12 => normalize_nv12(bytes, width, height, stride),
        RawFrameFormat::Rgb32 => {
            let pitch = stride.unsigned_abs() as usize;
            let row_bytes = width as usize * 4;
            if pitch < row_bytes || bytes.len() < pitch * height as usize {
                return None;
            }
            let bottom_up = stride < 0;
            let mut rgba = vec![0u8; row_bytes * height as usize];
            for row in 0..height as usize {
                let source_row = if bottom_up {
                    height as usize - 1 - row
                } else {
                    row
                };
                for column in 0..width as usize {
                    let source = source_row * pitch + column * 4;
                    let target = (row * width as usize + column) * 4;
                    rgba[target] = bytes[source + 2];
                    rgba[target + 1] = bytes[source + 1];
                    rgba[target + 2] = bytes[source];
                    rgba[target + 3] = 255;
                }
            }
            let nv12 = crate::encode::rgba_to_nv12(&rgba, width, height);
            (!nv12.is_empty()).then_some(nv12)
        }
        RawFrameFormat::Yuy2 => {
            let pitch = stride.unsigned_abs() as usize;
            let row_bytes = (width as usize).div_ceil(2) * 4;
            if pitch < row_bytes || bytes.len() < pitch * height as usize {
                return None;
            }
            let bottom_up = stride < 0;
            let mut tight = vec![0u8; row_bytes * height as usize];
            for row in 0..height as usize {
                let source_row = if bottom_up {
                    height as usize - 1 - row
                } else {
                    row
                };
                tight[row * row_bytes..(row + 1) * row_bytes]
                    .copy_from_slice(&bytes[source_row * pitch..source_row * pitch + row_bytes]);
            }
            let rgba = yuy2_to_rgba(&tight, width, height, row_bytes)?;
            let nv12 = crate::encode::rgba_to_nv12(&rgba, width, height);
            (!nv12.is_empty()).then_some(nv12)
        }
    }
}

/// Ruang disk bebas folder tujuan (RC10: cek sebelum export agar
/// gagal di awal dengan pesan jelas, bukan di tengah finalize).
fn free_disk_bytes(path: &Path) -> Option<u64> {
    // A bare relative output name has an empty parent; check
    // the current directory instead of skipping the check.
    let folder = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let wide: Vec<u16> = folder.to_string_lossy().encode_utf16().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: path UTF-16 null-terminated hidup selama panggilan;
    // pointer keluar menunjuk variabel lokal.
    let ok = unsafe {
        windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free),
            None,
            None,
        )
    };
    ok.ok().map(|()| free)
}

fn set_audio_type_pcm(reader: &IMFSourceReader, index: u32) -> Result<(), String> {
    // SAFETY: reader dimiliki pemanggil.
    unsafe {
        let media = MFCreateMediaType().map_err(|error| {
            mf_error(
                tr(
                    "Media type audio gagal dibuat",
                    "Failed to create audio media type",
                ),
                error,
            )
        })?;
        let _ = media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
        let _ = media.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
        let _ = media.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2);
        let _ = media.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000);
        let _ = media.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
        let _ = media.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4);
        let _ = media.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * 4);
        reader
            .SetCurrentMediaType(index, None, &media)
            .map_err(|error| {
                mf_error(
                    tr(
                        "Konverter audio PCM untuk export ditolak",
                        "PCM audio converter for export was rejected",
                    ),
                    error,
                )
            })
    }
}

fn seek_reader(reader: &IMFSourceReader, position: Duration) -> Result<(), String> {
    // SAFETY: reader dimiliki pemanggil.
    unsafe {
        let mut variant = PROPVARIANT::default();
        (*variant.Anonymous.Anonymous).vt = VT_I8;
        (*variant.Anonymous.Anonymous).Anonymous.hVal = hns_from_duration(position);
        reader
            .SetCurrentPosition(&GUID::zeroed(), &variant)
            .map_err(|error| mf_error(tr("Seek video gagal", "Video seek failed"), error))
    }
}

fn sample_bytes(sample: &IMFSample) -> Result<Vec<u8>, String> {
    // SAFETY: buffer dikunci, disalin penuh, lalu dibuka.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer().map_err(|error| {
            mf_error(
                tr("Buffer frame gagal dibuat", "Failed to create frame buffer"),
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
                mf_error(
                    tr("Buffer frame gagal dikunci", "Failed to lock frame buffer"),
                    error,
                )
            })?;
        if pointer.is_null() {
            let _ = buffer.Unlock();
            return Err(tr(
                "Buffer frame kosong dari Media Foundation",
                "Media Foundation returned an empty frame buffer",
            )
            .to_string());
        }
        let bytes = std::slice::from_raw_parts(pointer, current_length as usize).to_vec();
        let _ = buffer.Unlock();
        Ok(bytes)
    }
}

/// Export MP4 native. `progress` menerima 0.0..=1.0; `cancel`
/// diperiksa per sample. Hasil ditulis ke berkas `.partial`
/// lalu di-rename sesudah finalize+validasi sukses, jadi output
/// lama tidak rusak bila export dibatalkan/gagal di tengah.
pub fn export_mp4_native(
    source: &Path,
    output: &Path,
    edit: &VideoEdit,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<NativeExportReport, String> {
    edit.validate().map_err(|error| error.to_string())?;
    // RC10: guard MF berpasangan + cek ruang disk di awal.
    let _mf = crate::encode::windows::MfGuard::acquire()?;
    if let Some(free) = free_disk_bytes(output) {
        let source_bytes = std::fs::metadata(source)
            .map(|meta| meta.len())
            .unwrap_or(0);
        if free < source_bytes.saturating_add(64 * 1024 * 1024) {
            return Err(format!(
                "{}: {} MB {}",
                tr(
                    "Ruang disk tidak cukup untuk export",
                    "Not enough disk space to export"
                ),
                free / (1024 * 1024),
                tr("bebas", "free")
            ));
        }
    }
    let reader = open_reader(source)?;
    let layout = probe_streams(&reader, source)?;
    if layout.width != edit.source_width || layout.height != edit.source_height {
        if edit.crop.is_some() {
            // Crop coordinates were validated against the edit
            // dimensions; applying them to a different layout
            // would crop the wrong area silently.
            return Err(format!(
                "{}: {}x{} {} {}x{}",
                tr(
                    "Dimensi video berubah sejak edit dibuat; crop tidak aman dipakai",
                    "Video dimensions changed since the edit was made; crop is unsafe to apply"
                ),
                layout.width,
                layout.height,
                tr("vs edit", "vs edit"),
                edit.source_width,
                edit.source_height
            ));
        }
        crate::logging::log(&format!(
            "export native: dimensi sumber {}x{} berbeda dari edit {}x{}, memakai dimensi sumber",
            layout.width, layout.height, edit.source_width, edit.source_height
        ));
    }
    // SAFETY: reader dimiliki fungsi ini.
    unsafe {
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
        reader
            .SetStreamSelection(layout.video_index, true)
            .map_err(|error| {
                mf_error(
                    tr(
                        "Stream video tidak dapat dipilih",
                        "Video stream could not be selected",
                    ),
                    error,
                )
            })?;
    }
    let (frame_format, stride) =
        set_video_type(&reader, layout.video_index, layout.width, layout.height)?;
    let want_audio = layout.audio_index.is_some() && !edit.muted && edit.volume > 0.0;
    if want_audio && let Some(audio_index) = layout.audio_index {
        // SAFETY: reader dimiliki fungsi ini.
        unsafe {
            let _ = reader.SetStreamSelection(audio_index, true);
        }
        set_audio_type_pcm(&reader, audio_index)?;
    }

    // Odd source dimensions: H.264 output is even, so crop
    // the final odd column/row instead of feeding the writer
    // a frame size it did not declare.
    let crop = edit.encoder_crop().or_else(|| {
        (layout.width % 2 == 1 || layout.height % 2 == 1).then(|| {
            crate::geometry::Rect::new(0, 0, layout.width & !1, layout.height & !1)
        })
    });
    let (out_width, out_height) = match crop {
        Some(rect) => (rect.width & !1, rect.height & !1),
        None => (layout.width & !1, layout.height & !1),
    };
    let output_fps = crate::encode::normalize_record_fps(layout.fps);
    let partial = partial_path(output);
    let writer = match Mp4Writer::new(
        &partial,
        out_width,
        out_height,
        output_fps,
        0, // estimasi anti-burik dari dimensi
        want_audio.then_some(128_000),
    ) {
        Ok(writer) => writer,
        Err(error) => {
            // Writer creation may already have created the
            // partial file (including its HW->SW fallback);
            // never leave it behind.
            let _ = std::fs::remove_file(&partial);
            return Err(error);
        }
    };

    let result = export_segments(
        &reader,
        &layout,
        frame_format,
        stride,
        &writer,
        edit,
        crop,
        want_audio,
        cancel,
        progress,
    );
    let frames_written = match result {
        Ok(frames) => frames,
        Err(error) => {
            drop(writer);
            let _ = std::fs::remove_file(&partial);
            return Err(error);
        }
    };
    // Finalize itself is one synchronous Media Foundation
    // call and cannot be interrupted, but honour a cancel
    // that arrived before it and before the replace.
    if cancel.load(Ordering::Relaxed) {
        drop(writer);
        let _ = std::fs::remove_file(&partial);
        return Err(tr("Export dibatalkan", "Export cancelled").to_string());
    }
    let report = match writer.finalize_validated() {
        Ok(report) => report,
        Err(error) => {
            let _ = std::fs::remove_file(&partial);
            return Err(error.to_string());
        }
    };
    if cancel.load(Ordering::Relaxed) {
        let _ = std::fs::remove_file(&partial);
        return Err(tr("Export dibatalkan", "Export cancelled").to_string());
    }
    // RC10 H-4: output lama tidak dihapus sebelum rename
    // sukses; kegagalan rename membersihkan parsial dan
    // memulihkan output lama.
    if let Err(error) = replace_output_atomic(&partial, output) {
        let _ = std::fs::remove_file(&partial);
        return Err(format!(
            "{} {}: {error}",
            tr(
                "Hasil export gagal dipindah ke",
                "Export result could not be moved to"
            ),
            output.display()
        ));
    }
    progress(1.0);
    Ok(NativeExportReport {
        output: output.to_path_buf(),
        duration: super::duration_from_hns(report.validation.duration_hns),
        width: report.validation.video_width,
        height: report.validation.video_height,
        has_audio: report.validation.has_audio,
        frames_written,
    })
}

#[allow(clippy::too_many_arguments)]
fn export_segments(
    reader: &IMFSourceReader,
    layout: &StreamLayout,
    frame_format: RawFrameFormat,
    stride: i32,
    writer: &Mp4Writer,
    edit: &VideoEdit,
    crop: Option<crate::geometry::Rect>,
    want_audio: bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<u64, String> {
    let speed = edit.speed.factor();
    let segments = edit.kept_segments();
    let kept_total_hns = (edit.kept_source_duration().as_nanos() / 100) as i64;
    let mut kept_before_hns: i64 = 0;
    let mut frames_written: u64 = 0;
    let mut last_output_hns: i64 = 0;
    let mut first_output_hns: i64 = -1;
    let mut stretch = StereoTimeStretch::new(speed);
    let mut audio_out_frames: u64 = 0;
    let volume = edit.effective_volume();

    // Durasi audio hasil wajib persis kept/speed: ekor WSOLA +
    // priming AAC membuat audio 1,173 dtk untuk target 1,133 dtk
    // dan finalize memanjangkan video mengikutinya (CI RC10).
    let expected_audio_out_frames =
        ((kept_total_hns as f64 / 10_000_000.0) * 48_000.0 / speed).round() as u64;
    let write_stretched = |writer: &Mp4Writer,
                           stretch: &mut StereoTimeStretch,
                           audio_out_frames: &mut u64|
     -> Result<(), String> {
        let mut samples = stretch.take_output();
        let remaining = expected_audio_out_frames.saturating_sub(*audio_out_frames) as usize;
        samples.truncate(remaining * 2);
        if samples.is_empty() {
            return Ok(());
        }
        let frames = samples.len() / 2;
        let mut pcm = Vec::with_capacity(samples.len() * 2);
        for sample in &samples {
            let value = (crate::audio::clamp_sample(*sample) * 32_767.0).round() as i16;
            pcm.extend_from_slice(&value.to_le_bytes());
        }
        writer.write_audio_pcm16(&pcm, canonical_audio_timestamp_hns(*audio_out_frames))?;
        *audio_out_frames += frames as u64;
        Ok(())
    };

    for segment in &segments {
        // RC10: flush+reset time-stretch per segmen split agar
        // ekor segmen lama tidak bocor ke segmen berikutnya.
        stretch.reset();
        seek_reader(reader, segment.start)?;
        let segment_start_hns = (segment.start.as_nanos() / 100) as i64;
        let segment_end_hns = (segment.end.as_nanos() / 100) as i64;
        let mut video_done = false;
        let mut audio_done = !want_audio;
        let mut audio_in_frames_segment: u64 = 0;
        let mut audio_head_filled = false;
        let mut empty_reads: u32 = 0;
        let mut segment_frames: u64 = 0;
        let mut last_video_hns: Option<i64> = None;
        let mut hit_eos = false;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(tr("Export dibatalkan", "Export cancelled").to_string());
            }
            if video_done && audio_done {
                break;
            }
            let mut stream_index = 0u32;
            let mut flags = 0u32;
            let mut timestamp: i64 = 0;
            let mut sample: Option<IMFSample> = None;
            // SAFETY: reader dimiliki pemanggil.
            let read_result = unsafe {
                reader.ReadSample(
                    MF_SOURCE_READER_ANY_STREAM.0 as u32,
                    0,
                    Some(&mut stream_index),
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )
            };
            read_result.map_err(|error| {
                mf_error(
                    tr("Frame export gagal dibaca", "Failed to read export frame"),
                    error,
                )
            })?;
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                return Err(tr(
                    "Source Reader melaporkan error saat export",
                    "Source Reader reported an error during export",
                )
                .to_string());
            }
            let Some(sample) = sample else {
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    hit_eos = true;
                    break;
                }
                empty_reads += 1;
                if empty_reads > 10_000 {
                    // A reader that stops producing samples is
                    // an incomplete export, not a success.
                    return Err(tr(
                        "Export tidak lengkap: pembaca video berhenti memberi frame",
                        "Export incomplete: the video reader stopped producing frames",
                    )
                    .to_string());
                }
                continue;
            };
            empty_reads = 0;
            if stream_index == layout.video_index {
                // Frame tepat di akhir segmen (timestamp MF bisa
                // 1 hns sebelum batas) adalah frame segmen
                // berikutnya; menulisnya menambah 1 frame output.
                if timestamp >= segment_end_hns - 100_000 {
                    video_done = true;
                    continue;
                }
                // Frame sebelum titik seek (keyframe) dibuang;
                // hanya frame dalam 1 interval frame sebelum awal
                // segmen yang dijepit. Jendela 0,5 detik lama
                // menulis ~15 frame duplikat per segmen (durasi
                // export membengkak 1,13 -> 1,20 detik di CI).
                if timestamp < segment_start_hns - 400_000 {
                    continue;
                }
                let clamped = timestamp.max(segment_start_hns);
                let bytes = sample_bytes(&sample)?;
                let tight =
                    frame_to_nv12(&bytes, frame_format, stride, layout.width, layout.height)
                        .ok_or_else(|| {
                            tr(
                                "Frame video export tidak valid (stride/buffer)",
                                "Invalid export video frame (stride/buffer)",
                            )
                            .to_string()
                        })?;
                let frame = match crop {
                    Some(rect) => {
                        crop_nv12(&tight, layout.width, layout.height, rect).ok_or_else(|| {
                            tr(
                                "Crop export di luar frame",
                                "Export crop is outside the frame",
                            )
                            .to_string()
                        })?
                    }
                    None => tight,
                };
                let output_hns =
                    ((kept_before_hns + (clamped - segment_start_hns)) as f64 / speed) as i64;
                writer.write_video_nv12(&frame, output_hns)?;
                segment_frames += 1;
                last_video_hns = Some(clamped);
                if first_output_hns < 0 {
                    first_output_hns = output_hns;
                }
                last_output_hns = output_hns;
                frames_written += 1;
                if kept_total_hns > 0 {
                    let done = kept_before_hns + (clamped - segment_start_hns);
                    progress((done as f32 / kept_total_hns as f32).clamp(0.0, 1.0));
                }
            } else if Some(stream_index) == layout.audio_index && want_audio {
                // Durasi sample dari panjang buffer PCM16 stereo.
                let bytes = sample_bytes(&sample)?;
                let total_frames = bytes.len() / 4;
                let sample_end_hns = timestamp + (total_frames as i64 * 10_000_000 / 48_000);
                if timestamp >= segment_end_hns {
                    audio_done = true;
                    continue;
                }
                // Potong bagian sebelum awal / sesudah akhir segmen.
                let skip_frames = if timestamp < segment_start_hns {
                    ((segment_start_hns - timestamp) * 48_000 / 10_000_000) as usize
                } else {
                    0
                };
                let keep_frames = if sample_end_hns > segment_end_hns {
                    let excess =
                        ((sample_end_hns - segment_end_hns) * 48_000 / 10_000_000) as usize;
                    total_frames.saturating_sub(excess)
                } else {
                    total_frames
                };
                // RC10: silence di KEPALA segmen bila sampel audio
                // pertama mulai sesudah segment_start (dulu hanya
                // ekor yang ditambal, audio bergeser maju).
                if !audio_head_filled {
                    audio_head_filled = true;
                    let first_kept_hns = timestamp + (skip_frames as i64 * 10_000_000 / 48_000);
                    if first_kept_hns > segment_start_hns {
                        let head_frames =
                            ((first_kept_hns - segment_start_hns) * 48_000 / 10_000_000) as usize;
                        // Chunked: a long head gap must not
                        // allocate one giant silence vector.
                        let mut remaining = head_frames;
                        while remaining > 0 {
                            if cancel.load(Ordering::Relaxed) {
                                return Err(tr("Export dibatalkan", "Export cancelled")
                                    .to_string());
                            }
                            let chunk = remaining.min(48_000);
                            stretch.push(&vec![0.0f32; chunk * 2]);
                            audio_in_frames_segment += chunk as u64;
                            write_stretched(writer, &mut stretch, &mut audio_out_frames)?;
                            remaining -= chunk;
                        }
                    }
                }
                if keep_frames > skip_frames {
                    let mut samples = Vec::with_capacity((keep_frames - skip_frames) * 2);
                    for frame in skip_frames..keep_frames {
                        for channel in 0..2 {
                            let offset = frame * 4 + channel * 2;
                            let value = i16::from_le_bytes([bytes[offset], bytes[offset + 1]])
                                as f32
                                / 32_768.0;
                            samples.push(soft_limit(value * volume));
                        }
                    }
                    audio_in_frames_segment += (keep_frames - skip_frames) as u64;
                    stretch.push(&samples);
                    write_stretched(writer, &mut stretch, &mut audio_out_frames)?;
                }
                if sample_end_hns >= segment_end_hns {
                    audio_done = true;
                }
            }
        }
        // Coverage validation: EOS before the segment is
        // covered means a truncated source/reader; finalizing
        // would silently ship a shorter video as success.
        // 250 ms tolerance covers the final frame interval.
        if segment_frames == 0 {
            return Err(tr(
                "Export tidak lengkap: satu segmen tidak menghasilkan frame",
                "Export incomplete: a segment produced no frames",
            )
            .to_string());
        }
        if hit_eos
            && !video_done
            && last_video_hns.is_none_or(|last| last < segment_end_hns - 2_500_000)
        {
            return Err(tr(
                "Export tidak lengkap: video sumber berakhir sebelum segmen selesai",
                "Export incomplete: the source video ended before the segment finished",
            )
            .to_string());
        }
        // Audio segmen yang kurang (device sunyi/berlubang) diisi
        // silence agar durasi audio = durasi segmen persis.
        // Chunked so a long silent tail stays bounded.
        if want_audio {
            let expected_frames =
                ((segment_end_hns - segment_start_hns) as u64 * 48_000) / 10_000_000;
            let mut missing = expected_frames.saturating_sub(audio_in_frames_segment);
            while missing > 0 {
                if cancel.load(Ordering::Relaxed) {
                    return Err(tr("Export dibatalkan", "Export cancelled").to_string());
                }
                let chunk = missing.min(48_000);
                stretch.push(&vec![0.0f32; chunk as usize * 2]);
                write_stretched(writer, &mut stretch, &mut audio_out_frames)?;
                missing -= chunk;
            }
        }
        if want_audio {
            stretch.finish();
            write_stretched(writer, &mut stretch, &mut audio_out_frames)?;
        }
        kept_before_hns += segment_end_hns - segment_start_hns;
    }
    crate::logging::log(&format!(
        "export segments: frames={frames_written} audio_out_frames={audio_out_frames} expected_audio={expected_audio_out_frames} kept_hns={kept_total_hns} speed={speed} first_out={first_output_hns} last_out={last_output_hns}"
    ));
    if frames_written == 0 {
        return Err(tr(
            "Tidak ada frame video yang berhasil di-export",
            "No video frames could be exported",
        )
        .to_string());
    }
    Ok(frames_written)
}

/// Export GIF native: 10 fps, lebar maks 480 px, maks 600 frame
/// (60 detik output). Mengembalikan jumlah frame + terpotong?
pub fn export_gif_native(
    source: &Path,
    output: &Path,
    edit: &VideoEdit,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<(u32, bool), String> {
    edit.validate().map_err(|error| error.to_string())?;
    let reader = super::windows_reader::SourceReader::open(source)?;
    let output_duration = edit.output_duration();
    let total_frames = ((output_duration.as_secs_f64() * 10.0).ceil() as u32).max(1);
    let capped_frames = total_frames.min(600);
    let partial = partial_path(output);
    let file = std::fs::File::create(&partial).map_err(|error| {
        format!(
            "{} {}: {error}",
            tr("File GIF gagal dibuat", "Could not create GIF file"),
            partial.display()
        )
    })?;
    let mut writer: Option<GifWriter<std::io::BufWriter<std::fs::File>>> = None;
    let mut canvas: Option<(u32, u32)> = None;
    let result = (|| -> Result<u32, String> {
        let mut written = 0u32;
        // Sequential decode: GIF timestamps only move forward,
        // so seek once and advance sample by sample instead of
        // a full seek+decode per frame (600 seeks at the cap).
        let mut seeked = false;
        let mut buffered: Option<(i64, crate::image_buffer::ImageBuffer)> = None;
        let mut last_frame: Option<crate::image_buffer::ImageBuffer> = None;
        for index in 0..capped_frames {
            if cancel.load(Ordering::Relaxed) {
                return Err(tr("Export dibatalkan", "Export cancelled").to_string());
            }
            let output_time = Duration::from_millis(index as u64 * 100);
            let Some(source_time) = edit.output_to_source(output_time) else {
                break;
            };
            if !seeked {
                reader.seek(source_time)?;
                seeked = true;
            }
            let target_hns = hns_from_duration(source_time);
            loop {
                if buffered
                    .as_ref()
                    .is_some_and(|(timestamp, _)| *timestamp >= target_hns - 500_000)
                {
                    break;
                }
                match reader.next_sample()? {
                    Some((timestamp, frame)) => {
                        let reached = timestamp >= target_hns - 500_000;
                        buffered = Some((timestamp, frame));
                        if reached {
                            break;
                        }
                    }
                    None => break,
                }
            }
            let frame = match buffered.as_ref().map(|(_, frame)| frame.clone()) {
                Some(frame) => {
                    last_frame = Some(frame.clone());
                    frame
                }
                // EOS before the last GIF slot: reuse the final
                // frame rather than failing the whole export.
                None => match &last_frame {
                    Some(frame) => frame.clone(),
                    None => reader.frame_at(source_time)?,
                },
            };
            let frame = match edit.encoder_crop() {
                Some(rect) => frame.crop(rect).map_err(|error| error.to_string())?,
                None => frame,
            };
            let frame = frame.downscale_max_width(480);
            let (width, height) = (frame.width, frame.height);
            if writer.is_none() {
                canvas = Some((width, height));
                writer = Some(
                    GifWriter::new(
                        std::io::BufWriter::new(
                            file.try_clone().map_err(|error| error.to_string())?,
                        ),
                        width,
                        height,
                    )
                    .map_err(|error| error.to_string())?,
                );
            }
            let Some((canvas_width, canvas_height)) = canvas else {
                break;
            };
            let frame = if (width, height) != (canvas_width, canvas_height) {
                frame
                    .resize_nearest(canvas_width, canvas_height)
                    .map_err(|error| error.to_string())?
            } else {
                frame
            };
            if let Some(gif) = writer.as_mut() {
                gif.write_frame(GifFrame {
                    width: canvas_width,
                    height: canvas_height,
                    rgba: &frame.rgba,
                    delay_cs: 10,
                })
                .map_err(|error| error.to_string())?;
            }
            written += 1;
            progress(written as f32 / capped_frames as f32);
        }
        Ok(written)
    })();
    let written = match result {
        Ok(written) if written > 0 => written,
        Ok(_) => {
            drop(writer);
            drop(file);
            let _ = std::fs::remove_file(&partial);
            return Err(tr(
                "Tidak ada frame GIF yang berhasil dibuat",
                "No GIF frames could be created",
            )
            .to_string());
        }
        Err(error) => {
            drop(writer);
            drop(file);
            let _ = std::fs::remove_file(&partial);
            return Err(error);
        }
    };
    if cancel.load(Ordering::Relaxed) {
        drop(writer);
        drop(file);
        let _ = std::fs::remove_file(&partial);
        return Err(tr("Export dibatalkan", "Export cancelled").to_string());
    }
    if let Some(gif) = writer
        && let Err(error) = gif.finish()
    {
        drop(file);
        let _ = std::fs::remove_file(&partial);
        return Err(error.to_string());
    }
    drop(file);
    if let Err(error) = replace_output_atomic(&partial, output) {
        let _ = std::fs::remove_file(&partial);
        return Err(format!(
            "{} {}: {error}",
            tr(
                "Hasil export gagal dipindah ke",
                "Export result could not be moved to"
            ),
            output.display()
        ));
    }
    progress(1.0);
    Ok((written, total_frames > capped_frames))
}

/// Uji CI export native: buat MP4 sintetis 640x360 3 detik
/// (video+audio, jalur encode-test yang sama), lalu export
/// trim 0,5-2,5 dtk + potong tengah 1,2-1,5 + crop 480x270 +
/// volume 50% + kecepatan 1,5x. Durasi hasil ~1,13 dtk.
/// CI memverifikasi berkas hasil dengan ffprobe.
pub fn run_export_test(output: &Path) -> Result<NativeExportReport, String> {
    run_export_test_sized(output, false, super::PlaybackSpeed::OneAndHalf)
}

/// RC10: varian sumber 1366x768 (crop 1166x568) untuk uji
/// stride/diagonal export native di CI.
pub fn run_export_test_1366(output: &Path) -> Result<NativeExportReport, String> {
    run_export_test_sized(output, true, super::PlaybackSpeed::OneAndHalf)
}

/// RC11: varian kecepatan `--export-test-speed <0.5|1.5|2.0>`:
/// edit yang sama persis dengan --export-test (trim 0,5-2,5,
/// potong 1,2-1,5, crop 480x270, volume 50%), hanya kecepatan
/// diganti. Durasi sumber yang dipertahankan 1,7 dtk, jadi
/// hasil diharapkan 1,7/kecepatan (3,4 / 1,1333 / 0,85 dtk);
/// CI menegaskan durasi stream video ffprobe +-2% dari itu.
pub fn run_export_test_speed(
    output: &Path,
    speed: super::PlaybackSpeed,
) -> Result<NativeExportReport, String> {
    run_export_test_sized(output, false, speed)
}

fn run_export_test_sized(
    output: &Path,
    wide: bool,
    speed: super::PlaybackSpeed,
) -> Result<NativeExportReport, String> {
    let stem = output
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let source = output.with_file_name(format!("{stem}.source.mp4"));
    crate::encode::windows::run_encode_test(
        &source,
        if wide {
            crate::encode::EncodeTestScenario::VideoAudio1366
        } else {
            crate::encode::EncodeTestScenario::VideoAudio
        },
    )?;
    let reader = super::windows_reader::SourceReader::open(&source)?;
    let mut edit = VideoEdit::new(reader.info.duration, reader.info.width, reader.info.height)
        .map_err(|error| error.to_string())?;
    edit.set_trim(Duration::from_millis(500), Duration::from_millis(2_500))
        .map_err(|error| error.to_string())?;
    edit.add_cut(
        super::TimeRange::new(Duration::from_millis(1_200), Duration::from_millis(1_500))
            .map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    edit.set_crop(Some(if wide {
        crate::geometry::Rect::new(100, 100, 1166, 568)
    } else {
        crate::geometry::Rect::new(80, 40, 480, 270)
    }))
    .map_err(|error| error.to_string())?;
    edit.set_volume(0.5).map_err(|error| error.to_string())?;
    edit.speed = speed;
    let cancel = AtomicBool::new(false);
    let report = export_mp4_native(&source, output, &edit, &cancel, &mut |_| {})?;
    let (want_w, want_h) = if wide { (1166, 568) } else { (480, 270) };
    if report.width != want_w || report.height != want_h {
        return Err(format!(
            "export-test: result size {}x{}, need {want_w}x{want_h} (crop)",
            report.width, report.height
        ));
    }
    if !report.has_audio {
        return Err(tr(
            "export-test: hasil tidak berisi audio",
            "export-test: result has no audio",
        )
        .to_string());
    }
    let seconds = report.duration.as_secs_f64();
    // Sumber yang dipertahankan sesudah trim+potong = 1,7 dtk.
    // Toleransi internal +-10% (durasi kontainer memuat priming
    // AAC); gerbang ketat +-2% pada stream video ada di CI.
    let expected = 1.7 / speed.factor();
    if seconds < expected * 0.9 || seconds > expected * 1.1 {
        return Err(format!(
            "export-test: result duration {seconds:.2}s, need about {expected:.2}s (trim+cut+{})",
            speed.label()
        ));
    }
    Ok(report)
}

/// RC10 waveform timeline: baca PCM audio sekali di worker,
/// kembalikan puncak per bucket. Tanpa audio -> kosong.
pub fn audio_peaks(path: &Path, buckets: usize) -> Vec<f32> {
    let Ok(_mf) = crate::encode::windows::MfGuard::acquire() else {
        return Vec::new();
    };
    let Ok(reader) = open_reader(path) else {
        return Vec::new();
    };
    let Ok(layout) = probe_streams(&reader, path) else {
        return Vec::new();
    };
    let Some(audio_index) = layout.audio_index else {
        return Vec::new();
    };
    // SAFETY: reader dimiliki fungsi ini.
    unsafe {
        let _ = reader.SetStreamSelection(layout.video_index, false);
        let _ = reader.SetStreamSelection(audio_index, true);
    }
    if set_audio_type_pcm(&reader, audio_index).is_err() {
        return Vec::new();
    }
    // Streaming peaks: bounded memory and correct mapping
    // for the whole file, however long it is (the old code
    // buffered up to ~115 MB and mapped only the first
    // 10 minutes across the full timeline).
    let mut peaks = StreamingPeaks::new(buckets);
    let mut empty_reads = 0u32;
    loop {
        // SAFETY: reader dimiliki fungsi ini; sample dilepas RAII.
        let read = unsafe {
            let mut stream_index = 0u32;
            let mut flags = 0u32;
            let mut timestamp = 0i64;
            let mut sample: Option<IMFSample> = None;
            reader
                .ReadSample(
                    audio_index,
                    0,
                    Some(&mut stream_index),
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )
                .map(|()| (flags, sample))
        };
        let Ok((flags, sample)) = read else { break };
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            break;
        }
        match sample {
            Some(sample) => {
                empty_reads = 0;
                if let Ok(bytes) = sample_bytes(&sample) {
                    peaks.push_pcm16_stereo(&bytes);
                }
            }
            None => {
                empty_reads += 1;
                if empty_reads > 10_000 {
                    break;
                }
            }
        }
    }
    peaks.finish()
}
