use crate::audio::{AudioFormat, resample_linear_to_target};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::core::GUID;

const CLSID_MM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xbcde0395_e52f_467c_8e3d_c4579291692e);

pub struct WasapiCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    format: AudioFormat,
    bits_per_sample: u16,
    block_align: u16,
}

impl WasapiCapture {
    pub fn system_loopback() -> Result<Self, String> {
        Self::open(eRender, AUDCLNT_STREAMFLAGS_LOOPBACK)
    }

    pub fn microphone() -> Result<Self, String> {
        Self::open(eCapture, 0)
    }

    fn open(flow: EDataFlow, flags: u32) -> Result<Self, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(
                &CLSID_MM_DEVICE_ENUMERATOR,
                None::<&windows::core::IUnknown>,
                CLSCTX_ALL,
            )
            .map_err(|error| format!("Enumerator audio gagal: {error}"))?;
            let device = enumerator
                .GetDefaultAudioEndpoint(flow, eConsole)
                .map_err(|error| format!("Perangkat audio default tidak tersedia: {error}"))?;
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|error| format!("Audio client gagal: {error}"))?;
            let mix = client
                .GetMixFormat()
                .map_err(|error| format!("Format audio gagal: {error}"))?;
            if mix.is_null() {
                return Err("Format audio kosong".to_string());
            }
            let format = AudioFormat::new((*mix).nSamplesPerSec, (*mix).nChannels);
            let bits_per_sample = (*mix).wBitsPerSample;
            let block_align = (*mix).nBlockAlign;
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, mix, None)
                .map_err(|error| format!("WASAPI gagal diinisialisasi: {error}"))?;
            CoTaskMemFree(Some(mix as *const _));
            let capture: IAudioCaptureClient = client
                .GetService()
                .map_err(|error| format!("Capture client audio gagal: {error}"))?;
            client
                .Start()
                .map_err(|error| format!("WASAPI gagal mulai: {error}"))?;
            Ok(Self {
                client,
                capture,
                format,
                bits_per_sample,
                block_align,
            })
        }
    }

    /// Returns normalized 48 kHz stereo f32 samples. Empty means no packet yet.
    pub fn read_normalized(&self) -> Result<Vec<f32>, String> {
        unsafe {
            let mut output = Vec::new();
            loop {
                let packet = self
                    .capture
                    .GetNextPacketSize()
                    .map_err(|error| format!("Paket audio gagal dibaca: {error}"))?;
                if packet == 0 {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut frames = 0;
                let mut flags = 0;
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                    .map_err(|error| format!("Buffer audio gagal: {error}"))?;
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                let mut samples =
                    Vec::with_capacity(frames as usize * self.format.channels as usize);
                if silent || data.is_null() {
                    samples.resize(frames as usize * self.format.channels as usize, 0.0);
                } else {
                    let bytes = std::slice::from_raw_parts(
                        data,
                        frames as usize * self.block_align as usize,
                    );
                    let channels = self.format.channels.max(1) as usize;
                    for frame in 0..frames as usize {
                        for channel in 0..channels {
                            let sample = match self.bits_per_sample {
                                32 => {
                                    let offset = frame * self.block_align as usize + channel * 4;
                                    f32::from_le_bytes(
                                        bytes[offset..offset + 4].try_into().unwrap(),
                                    )
                                }
                                16 => {
                                    let offset = frame * self.block_align as usize + channel * 2;
                                    i16::from_le_bytes(
                                        bytes[offset..offset + 2].try_into().unwrap(),
                                    ) as f32
                                        / 32768.0
                                }
                                _ => 0.0,
                            };
                            samples.push(sample.clamp(-1.0, 1.0));
                        }
                    }
                }
                self.capture
                    .ReleaseBuffer(frames)
                    .map_err(|error| format!("Buffer audio gagal dilepas: {error}"))?;
                output.extend(resample_linear_to_target(&samples, self.format));
            }
            Ok(output)
        }
    }
}

impl Drop for WasapiCapture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}
