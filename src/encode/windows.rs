use std::path::Path;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::PCWSTR;

pub struct Mp4Writer {
    writer: IMFSinkWriter,
    video_stream: u32,
    audio_stream: Option<u32>,
    width: u32,
    height: u32,
    fps: u32,
}

impl Mp4Writer {
    pub fn new(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        video_bitrate: u32,
        audio_bitrate: Option<u32>,
    ) -> Result<Self, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                .map_err(|error| format!("Media Foundation gagal mulai: {error}"))?;
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 2)
                .map_err(|error| format!("Atribut Media Foundation gagal: {error}"))?;
            let attributes = attributes.ok_or_else(|| "Atribut kosong".to_string())?;
            // Hardware transforms are preferred when a vendor encoder exists;
            // Media Foundation falls back to its software H.264 encoder.
            let _ = attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0);
            let _ = attributes.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);
            let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
            let writer = MFCreateSinkWriterFromURL(
                PCWSTR(wide.as_ptr()),
                None::<&IMFByteStream>,
                &attributes,
            )
            .map_err(|error| format!("MP4 writer gagal dibuat: {error}"))?;

            let video_type = media_type_video(width, height, fps, video_bitrate, true)?;
            let video_stream = writer
                .AddStream(&video_type)
                .map_err(|error| format!("Stream video gagal: {error}"))?;
            let input_type = media_type_video(width, height, fps, video_bitrate, false)?;
            writer
                .SetInputMediaType(video_stream, &input_type, None)
                .map_err(|error| format!("Input NV12 ditolak encoder: {error}"))?;

            let audio_stream = if let Some(bitrate) = audio_bitrate {
                let output = media_type_audio(bitrate, true)?;
                let stream = writer
                    .AddStream(&output)
                    .map_err(|error| format!("Stream audio gagal: {error}"))?;
                let input = media_type_audio(bitrate, false)?;
                writer
                    .SetInputMediaType(stream, &input, None)
                    .map_err(|error| format!("Input PCM ditolak encoder AAC: {error}"))?;
                Some(stream)
            } else {
                None
            };
            writer
                .BeginWriting()
                .map_err(|error| format!("Penulisan MP4 gagal mulai: {error}"))?;
            Ok(Self {
                writer,
                video_stream,
                audio_stream,
                width,
                height,
                fps,
            })
        }
    }

    pub fn write_video_nv12(&self, nv12: &[u8], timestamp_hns: i64) -> Result<(), String> {
        let expected = (self.width * self.height * 3 / 2) as usize;
        if nv12.len() != expected {
            return Err(format!(
                "Frame NV12 tidak valid: {} byte, perlu {}",
                nv12.len(),
                expected
            ));
        }
        let duration = 10_000_000 / self.fps.max(1) as i64;
        self.write_sample(self.video_stream, nv12, timestamp_hns, duration)
    }

    pub fn write_audio_pcm16(&self, pcm: &[u8], timestamp_hns: i64) -> Result<(), String> {
        let Some(stream) = self.audio_stream else {
            return Ok(());
        };
        // 48 kHz stereo s16: 4 bytes per frame.
        let frames = pcm.len() / 4;
        let duration = frames as i64 * 10_000_000 / 48_000;
        self.write_sample(stream, pcm, timestamp_hns, duration)
    }

    fn write_sample(
        &self,
        stream: u32,
        bytes: &[u8],
        timestamp_hns: i64,
        duration_hns: i64,
    ) -> Result<(), String> {
        unsafe {
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32)
                .map_err(|error| format!("Buffer sample gagal: {error}"))?;
            let mut pointer = std::ptr::null_mut();
            let mut max_length = 0;
            let mut current_length = 0;
            buffer
                .Lock(
                    &mut pointer,
                    Some(&mut max_length),
                    Some(&mut current_length),
                )
                .map_err(|error| format!("Buffer sample gagal dikunci: {error}"))?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, bytes.len());
            buffer
                .SetCurrentLength(bytes.len() as u32)
                .map_err(|error| format!("Panjang sample gagal: {error}"))?;
            buffer
                .Unlock()
                .map_err(|error| format!("Buffer sample gagal dibuka: {error}"))?;
            let sample = MFCreateSample()
                .map_err(|error| format!("Sample Media Foundation gagal: {error}"))?;
            sample
                .AddBuffer(&buffer)
                .map_err(|error| format!("Buffer gagal ditambah: {error}"))?;
            sample
                .SetSampleTime(timestamp_hns)
                .map_err(|error| format!("Timestamp sample gagal: {error}"))?;
            sample
                .SetSampleDuration(duration_hns)
                .map_err(|error| format!("Durasi sample gagal: {error}"))?;
            self.writer
                .WriteSample(stream, &sample)
                .map_err(|error| format!("Sample gagal ditulis: {error}"))
        }
    }

    pub fn finalize(self) -> Result<(), String> {
        unsafe {
            self.writer
                .Finalize()
                .map_err(|error| format!("Finalisasi MP4 gagal: {error}"))?;
            let _ = MFShutdown();
        }
        Ok(())
    }
}

fn media_type_video(
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u32,
    output: bool,
) -> Result<IMFMediaType, String> {
    unsafe {
        let media =
            MFCreateMediaType().map_err(|error| format!("Media type video gagal: {error}"))?;
        media
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|error| error.to_string())?;
        media
            .SetGUID(
                &MF_MT_SUBTYPE,
                if output {
                    &MFVideoFormat_H264
                } else {
                    &MFVideoFormat_NV12
                },
            )
            .map_err(|error| error.to_string())?;
        media
            .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
            .map_err(|error| error.to_string())?;
        media
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|error| error.to_string())?;
        media
            .SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)
            .map_err(|error| error.to_string())?;
        media
            .SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)
            .map_err(|error| error.to_string())?;
        media
            .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)
            .map_err(|error| error.to_string())?;
        Ok(media)
    }
}

fn media_type_audio(bitrate: u32, output: bool) -> Result<IMFMediaType, String> {
    unsafe {
        let media =
            MFCreateMediaType().map_err(|error| format!("Media type audio gagal: {error}"))?;
        media
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(|error| error.to_string())?;
        media
            .SetGUID(
                &MF_MT_SUBTYPE,
                if output {
                    &MFAudioFormat_AAC
                } else {
                    &MFAudioFormat_PCM
                },
            )
            .map_err(|error| error.to_string())?;
        media
            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)
            .map_err(|error| error.to_string())?;
        media
            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)
            .map_err(|error| error.to_string())?;
        media
            .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
            .map_err(|error| error.to_string())?;
        media
            .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)
            .map_err(|error| error.to_string())?;
        media
            .SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                if output { bitrate / 8 } else { 48_000 * 4 },
            )
            .map_err(|error| error.to_string())?;
        Ok(media)
    }
}
