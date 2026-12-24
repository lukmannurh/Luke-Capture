//! WASAPI capture (system loopback + mikrofon) untuk rc5.
//!
//! Aturan kegagalan yang tegas: device/format yang tidak dapat didecode
//! dengan pasti membuat `open` gagal dengan sebab + HRESULT, sehingga
//! pemanggil memperlakukannya sebagai tidak tersedia dan writer mengisi
//! silence sinkron. Tidak ada jalur "format tidak dikenal -> sample sunyi
//! tanpa penjelasan" dan tidak ada panic karena `block_align` aneh.
//! Paket sunyi loopback tetap menghasilkan silence berdurasi benar, dan
//! status paket (sunyi/diskontinuitas) dilaporkan lewat `AudioRead`.

use crate::audio::{
    AudioFormat, AudioRead, PcmSampleFormat, classify_wasapi_format, decode_pcm_bytes_to_f32,
    resample_linear_to_target,
};
use crate::encode::format_hresult;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::core::GUID;

const CLSID_MM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xbcde0395_e52f_467c_8e3d_c4579291692e);
/// GUID SubFormat PCM/float pada WAVEFORMATEXTENSIBLE: Data1 adalah format
/// tag (1 = PCM, 3 = IEEE float), sisa GUID tetap
/// `{0000-0010-8000-00AA00389B71}`.
const SUBFORMAT_TAIL: (u16, u16, [u8; 8]) = (
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
);

fn wasapi_error(stage: &str, error: windows::core::Error) -> String {
    format!(
        "{stage}: {error} (HRESULT {})",
        format_hresult(error.code().0)
    )
}

/// Kepemilikan format mix WASAPI; selalu `CoTaskMemFree` di semua jalur.
struct MixFormat(*mut WAVEFORMATEX);

impl Drop for MixFormat {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0 as *const _)) };
        }
    }
}

pub struct WasapiCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    format: AudioFormat,
    sample_format: PcmSampleFormat,
    block_align: u16,
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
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
            // Thread audio menginisialisasi COM sendiri; RPC_E_CHANGED_MODE
            // berarti apartment sudah ada dan tetap dapat dipakai.
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            if hr.is_err() && hr != windows::Win32::Foundation::RPC_E_CHANGED_MODE {
                return Err(format!(
                    "CoInitializeEx audio gagal (HRESULT {})",
                    format_hresult(hr.0)
                ));
            }
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(
                &CLSID_MM_DEVICE_ENUMERATOR,
                None::<&windows::core::IUnknown>,
                CLSCTX_ALL,
            )
            .map_err(|error| wasapi_error("Enumerator audio gagal", error))?;
            let device = enumerator
                .GetDefaultAudioEndpoint(flow, eConsole)
                .map_err(|error| wasapi_error("Perangkat audio default tidak tersedia", error))?;
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|error| wasapi_error("Audio client gagal", error))?;
            let mix = MixFormat(
                client
                    .GetMixFormat()
                    .map_err(|error| wasapi_error("Format audio gagal", error))?,
            );
            if mix.0.is_null() {
                return Err("Format audio kosong dari WASAPI".to_string());
            }
            // WAVEFORMATEX packed: baca field lewat read_unaligned.
            let base = std::ptr::read_unaligned(mix.0);
            // Salin field packed ke lokal; referensi ke field packed ilegal.
            let format_tag = base.wFormatTag;
            let container_bits = base.wBitsPerSample;
            let cb_size = base.cbSize;
            let format = AudioFormat::new(base.nSamplesPerSec, base.nChannels);
            if !format.is_valid()
                || format.sample_rate < 8_000
                || format.sample_rate > 192_000
                || format.channels > 8
            {
                return Err(format!(
                    "Format audio tidak wajar: {} Hz, {} channel",
                    format.sample_rate, format.channels
                ));
            }
            // WAVEFORMATEXTENSIBLE: SubFormat + valid bits sesudah cbSize.
            let (subformat_tag, valid_bits) = if format_tag == 0xFFFE && cb_size >= 22 {
                let extensible = std::ptr::read_unaligned(mix.0 as *const WAVEFORMATEXTENSIBLE);
                let sub = extensible.SubFormat;
                let tag = if (sub.data2, sub.data3, sub.data4) == SUBFORMAT_TAIL {
                    Some(sub.data1)
                } else {
                    None
                };
                (tag, extensible.Samples.wValidBitsPerSample)
            } else {
                (None, container_bits)
            };
            let sample_format =
                classify_wasapi_format(format_tag, subformat_tag, container_bits, valid_bits)
            .ok_or_else(|| {
                format!(
                    "Format audio tidak didukung (tag 0x{:04X}, {} bit); device dianggap tidak tersedia",
                    format_tag, container_bits
                )
            })?;
            let block_align = base.nBlockAlign;
            if (block_align as usize) < format.channels as usize * sample_format.bytes_per_sample()
            {
                return Err(format!(
                    "Block align audio tidak valid: {block_align} byte untuk {} channel",
                    format.channels
                ));
            }
            // Buffer 200 ms. Bila device menuntut ukuran selaras, ulangi
            // sekali dengan durasi dari GetBufferSize sesuai dokumentasi.
            let initialize = |duration_hns: i64| {
                client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    duration_hns,
                    0,
                    mix.0,
                    None,
                )
            };
            if let Err(error) = initialize(2_000_000) {
                if error.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED {
                    let frames = client.GetBufferSize().map_err(|size_error| {
                        wasapi_error("Ukuran buffer audio gagal", size_error)
                    })?;
                    let aligned = frames as i64 * 10_000_000 / format.sample_rate.max(1) as i64;
                    initialize(aligned).map_err(|retry_error| {
                        wasapi_error("WASAPI gagal diinisialisasi", retry_error)
                    })?;
                } else {
                    return Err(wasapi_error("WASAPI gagal diinisialisasi", error));
                }
            }
            drop(mix);
            let capture: IAudioCaptureClient = client
                .GetService()
                .map_err(|error| wasapi_error("Capture client audio gagal", error))?;
            client
                .Start()
                .map_err(|error| wasapi_error("WASAPI gagal mulai", error))?;
            Ok(Self {
                client,
                capture,
                format,
                sample_format,
                block_align,
                _not_send: std::marker::PhantomData,
            })
        }
    }

    pub fn format(&self) -> AudioFormat {
        self.format
    }

    pub fn sample_format(&self) -> PcmSampleFormat {
        self.sample_format
    }

    /// Sample ternormalisasi 48 kHz stereo f32. Kosong berarti belum ada
    /// paket (loopback sunyi): pemanggil/writer mengisi silence sinkron.
    pub fn read_normalized(&self) -> Result<Vec<f32>, String> {
        Ok(self.read_normalized_status()?.samples)
    }

    /// Seperti `read_normalized`, ditambah status paket untuk log/UI.
    /// Error device (mis. `AUDCLNT_E_DEVICE_INVALIDATED`) dikembalikan
    /// sebagai Err ber-HRESULT agar pemanggil berhenti memakai device ini
    /// dan beralih ke silence, bukan membaca paket rusak berulang kali.
    pub fn read_normalized_status(&self) -> Result<AudioRead, String> {
        unsafe {
            let mut read = AudioRead::default();
            loop {
                let packet = self
                    .capture
                    .GetNextPacketSize()
                    .map_err(|error| wasapi_error("Paket audio gagal dibaca", error))?;
                if packet == 0 {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                let mut device_position = 0u64;
                let mut qpc_position = 0u64;
                self.capture
                    .GetBuffer(
                        &mut data,
                        &mut frames,
                        &mut flags,
                        Some(&mut device_position),
                        Some(&mut qpc_position),
                    )
                    .map_err(|error| wasapi_error("Buffer audio gagal", error))?;
                read.packets += 1;
                if flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
                    read.discontinuities += 1;
                }
                if flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 {
                    read.timestamp_errors += 1;
                }
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                // Decode dulu, ReleaseBuffer selalu dipanggil sesudahnya
                // walau decode gagal, agar paket tidak menggantung.
                let decoded = if frames == 0 {
                    Some(Vec::new())
                } else if silent || data.is_null() {
                    read.silent_packets += 1;
                    Some(vec![0.0; frames as usize * self.format.channels as usize])
                } else {
                    let Some(byte_len) = (frames as usize).checked_mul(self.block_align as usize)
                    else {
                        let _ = self.capture.ReleaseBuffer(frames);
                        return Err(
                            "Paket audio terlalu besar; device dianggap tidak tersedia".to_string()
                        );
                    };
                    let bytes = std::slice::from_raw_parts(data, byte_len);
                    decode_pcm_bytes_to_f32(
                        bytes,
                        self.sample_format,
                        self.format.channels,
                        self.block_align,
                    )
                };
                let release = self.capture.ReleaseBuffer(frames);
                let samples = decoded.ok_or_else(|| {
                    "Paket audio tidak dapat didecode dengan aman; device dianggap tidak tersedia"
                        .to_string()
                })?;
                release.map_err(|error| wasapi_error("Buffer audio gagal dilepas", error))?;
                read.samples
                    .extend(resample_linear_to_target(&samples, self.format));
            }
            Ok(read)
        }
    }
}

impl Drop for WasapiCapture {
    fn drop(&mut self) {
        unsafe {
            if let Err(error) = self.client.Stop() {
                crate::logging::log(&format!(
                    "WASAPI gagal berhenti: {}",
                    wasapi_error("Stop", error)
                ));
            }
        }
    }
}
