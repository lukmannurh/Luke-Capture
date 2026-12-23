use crate::image_buffer::ImageBuffer;
use std::path::Path;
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
}

impl SourceReader {
    pub fn open(path: &Path) -> Result<Self, String> {
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                .map_err(|error| format!("Media Foundation gagal: {error}"))?;
            let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
            let reader = MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None::<&IMFAttributes>)
                .map_err(|error| format!("Video tidak dapat dibuka: {error}"))?;
            let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
            reader
                .SetStreamSelection(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, true)
                .map_err(|error| format!("Stream video tidak ditemukan: {error}"))?;
            let native = reader
                .GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0)
                .map_err(|error| error.to_string())?;
            let frame_size = native
                .GetUINT64(&MF_MT_FRAME_SIZE)
                .map_err(|error| error.to_string())?;
            let width = (frame_size >> 32) as u32;
            let height = frame_size as u32;
            let output = MFCreateMediaType().map_err(|error| error.to_string())?;
            output
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|error| error.to_string())?;
            output
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|error| error.to_string())?;
            reader
                .SetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, None, &output)
                .map_err(|error| format!("Preview RGB32 tidak didukung: {error}"))?;
            let duration = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .ok()
                .and_then(|value| value.Anonymous.Anonymous.Anonymous.hVal.try_into().ok())
                .map(|hns: i64| Duration::from_nanos((hns.max(0) as u64) * 100))
                .unwrap_or(Duration::from_secs(1));
            let has_audio = reader
                .GetNativeMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, 0)
                .is_ok();
            Ok(Self {
                reader,
                info: VideoInfo {
                    duration,
                    width,
                    height,
                    has_audio,
                },
            })
        }
    }

    pub fn frame_at(&self, time: Duration) -> Result<ImageBuffer, String> {
        unsafe {
            let mut position = PROPVARIANT::default();
            (*position.Anonymous.Anonymous).vt = VT_I8;
            (*position.Anonymous.Anonymous).Anonymous.hVal = (time.as_nanos() / 100) as i64;
            self.reader
                .SetCurrentPosition(&GUID::zeroed(), &position)
                .map_err(|error| format!("Seek gagal: {error}"))?;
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
                    .map_err(|error| format!("Frame gagal dibaca: {error}"))?;
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
                let Some(sample) = sample else { continue };
                let buffer = sample
                    .ConvertToContiguousBuffer()
                    .map_err(|error| error.to_string())?;
                let mut pointer = std::ptr::null_mut();
                let mut max_length = 0;
                let mut current_length = 0;
                buffer
                    .Lock(
                        &mut pointer,
                        Some(&mut max_length),
                        Some(&mut current_length),
                    )
                    .map_err(|error| error.to_string())?;
                let bytes = std::slice::from_raw_parts(pointer, current_length as usize).to_vec();
                let _ = buffer.Unlock();
                let expected = (self.info.width * self.info.height * 4) as usize;
                if bytes.len() >= expected {
                    // RGB32 from Media Foundation is BGRA, usually bottom-up
                    // when stride is negative; contiguous buffer is top-down
                    // for progressive camera/screen files in practice.
                    return ImageBuffer::from_bgra_top_down(
                        self.info.width,
                        self.info.height,
                        &bytes[..expected],
                    )
                    .map_err(|error| error.to_string());
                }
            }
        }
        Err("Frame preview tidak tersedia".to_string())
    }
}
