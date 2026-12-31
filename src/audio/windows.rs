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
    AudioFormat, AudioRead, PcmSampleFormat, StatefulResampler, classify_wasapi_format,
    decode_pcm_bytes_to_f32,
};
use crate::config::{tr, tr_format};
use crate::encode::{format_hresult, format_stage_hresult_error};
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
    // S140: HRESULT tepat sekali per pesan.
    format_stage_hresult_error(stage, &error.to_string(), error.code().0)
}

/// Kepemilikan format mix WASAPI; selalu `CoTaskMemFree` di semua jalur.
struct MixFormat(*mut WAVEFORMATEX);

impl Drop for MixFormat {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: COM/Media Foundation di thread ini; interface dimiliki lokal dan dilepas (Drop/Release) pada jalur yang sama, pointer buffer valid selama pemanggilan sinkron.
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
    /// Resampler stateful RC8: fase kontinu antar-paket WASAPI
    /// (stateless lama = diskontinuitas berkala = kresek).
    /// RefCell karena `read_normalized_status` meminjam &self dan
    /// capture ini memang hanya dipakai satu thread.
    resampler: std::cell::RefCell<StatefulResampler>,
    /// Channel mask from WAVEFORMATEXTENSIBLE, when reported.
    channel_mask: Option<u32>,
    /// B08-N3: guard COM thread audio; dideklarasikan terakhir
    /// agar drop sesudah client/capture (urutan field).
    _com: ComGuard,
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
}

/// Satu perangkat audio aktif untuk dropdown Pre-Record (RC8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    /// ID endpoint WASAPI stabil (disimpan di config.toml).
    pub id: String,
    /// Nama ramah, mis. "Microphone (Realtek(R) Audio)".
    pub name: String,
    pub is_default: bool,
}

/// Guard COM RAII per thread (B08-N3): tiap `CoInitializeEx`
/// yang sukses berpasangan tepat satu `CoUninitialize` saat
/// guard drop, di semua jalur termasuk error `?`. Dulu
/// `init_com()` dipanggil polling level mic tiap 2 detik dan
/// enumerasi perangkat tanpa pasangan uninit, sehingga
/// refcount COM thread UI naik tanpa batas. `RPC_E_CHANGED_MODE`
/// berarti thread sudah STA (mis. thread UI eframe): apartment
/// itu dipakai apa adanya dan TIDAK di-uninitialize.
struct ComGuard {
    needs_uninitialize: bool,
}

impl ComGuard {
    fn acquire() -> Result<Self, String> {
        // SAFETY: inisialisasi COM thread ini; pasangan
        // CoUninitialize di Drop guard yang sama.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self {
                needs_uninitialize: true,
            })
        } else if hr == windows::Win32::Foundation::RPC_E_CHANGED_MODE {
            Ok(Self {
                needs_uninitialize: false,
            })
        } else {
            Err(tr_format(
                "CoInitializeEx audio gagal (HRESULT {})",
                "Audio CoInitializeEx failed (HRESULT {})",
                &[&format_hresult(hr.0)],
            ))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.needs_uninitialize {
            // SAFETY: berpasangan dengan CoInitializeEx sukses
            // di thread ini; antarmuka COM yang dibuat selama
            // guard hidup sudah dilepas sebelum guard drop
            // (urutan deklarasi field/lokal).
            unsafe { CoUninitialize() };
        }
    }
}

/// Kompatibilitas pemanggil lama (app/record, app/windows):
/// sejak B08-N3 semua jalur audio memakai `ComGuard` RAII yang
/// berpasangan sendiri, jadi uninit manual tambahan justru
/// akan meng-uninitialize apartment milik pemanggil. Fungsi
/// ini sengaja no-op; pemanggil boleh menghapusnya.
pub fn uninit_com() {}

fn device_enumerator() -> Result<IMMDeviceEnumerator, String> {
    // SAFETY: CLSID enumerator MMDevice standar Windows.
    unsafe {
        CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            None::<&windows::core::IUnknown>,
            CLSCTX_ALL,
        )
        .map_err(|error| {
            wasapi_error(
                tr("Enumerator audio gagal", "Audio enumerator failed"),
                error,
            )
        })
    }
}

/// Nama ramah perangkat dari property store
/// (PKEY_Device_FriendlyName); fallback ID bila tidak terbaca.
fn device_friendly_name(device: &IMMDevice, fallback: &str) -> String {
    // SAFETY: property store dibuka read-only; PROPVARIANT
    // dibersihkan dengan PropVariantClear di semua jalur.
    unsafe {
        let Ok(store) = device.OpenPropertyStore(STGM_READ) else {
            return fallback.to_string();
        };
        let key = windows::Win32::Foundation::PROPERTYKEY {
            fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
            pid: 14,
        };
        let Ok(mut value) = store.GetValue(&key) else {
            return fallback.to_string();
        };
        let variant = &value.Anonymous.Anonymous;
        let name = if variant.vt == windows::Win32::System::Variant::VT_LPWSTR {
            let pwstr = variant.Anonymous.pwszVal;
            if pwstr.is_null() {
                fallback.to_string()
            } else {
                pwstr.to_string().unwrap_or_else(|_| fallback.to_string())
            }
        } else {
            fallback.to_string()
        };
        let _ = windows::Win32::System::Com::StructuredStorage::PropVariantClear(&mut value);
        if name.trim().is_empty() {
            fallback.to_string()
        } else {
            name
        }
    }
}

/// Daftar perangkat aktif satu arah (capture=mikrofon,
/// render=loopback). Perangkat default ditandai. Kegagalan
/// enumerasi menghasilkan daftar kosong + log, bukan panic:
/// dropdown tetap menawarkan pilihan "Default Windows".
pub fn list_audio_devices(capture: bool) -> Vec<AudioDeviceInfo> {
    let flow = if capture { eCapture } else { eRender };
    // B08-N3: guard RAII; CoUninitialize berpasangan saat
    // fungsi kembali, enumerasi berulang tidak menaikkan
    // refcount COM thread pemanggil.
    let _com = match ComGuard::acquire() {
        Ok(guard) => guard,
        Err(error) => {
            crate::logging::log(&format!("Enumerasi perangkat audio gagal: {error}"));
            return Vec::new();
        }
    };
    // SAFETY: semua antarmuka COM dimiliki lokal; PWSTR dari
    // GetId dibebaskan dengan CoTaskMemFree sesudah disalin.
    unsafe {
        let Ok(enumerator) = device_enumerator() else {
            return Vec::new();
        };
        let default_id = enumerator
            .GetDefaultAudioEndpoint(flow, eConsole)
            .ok()
            .and_then(|device| device.GetId().ok())
            .map(|pwstr| {
                let text = pwstr.to_string().unwrap_or_default();
                CoTaskMemFree(Some(pwstr.0 as *const _));
                text
            })
            .unwrap_or_default();
        let Ok(collection) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else {
            return Vec::new();
        };
        let count = collection.GetCount().unwrap_or(0);
        let mut devices = Vec::new();
        for index in 0..count {
            let Ok(device) = collection.Item(index) else {
                continue;
            };
            let Ok(pwstr) = device.GetId() else {
                continue;
            };
            let id = pwstr.to_string().unwrap_or_default();
            CoTaskMemFree(Some(pwstr.0 as *const _));
            if id.is_empty() {
                continue;
            }
            let name = device_friendly_name(&device, &id);
            devices.push(AudioDeviceInfo {
                is_default: id == default_id,
                id,
                name,
            });
        }
        devices
    }
}

/// Level volume endpoint mikrofon di Windows (0.0..=1.0),
/// untuk petunjuk Pre-Record RC9 bila level mic Windows < 50%
/// (penyebab umum suara mic kecil walau slider aplikasi penuh).
/// `None` bila perangkat/endpoint tidak terbaca.
pub fn microphone_endpoint_volume(device_id: &str) -> Option<f32> {
    // B08-N3: polling tiap 2 detik memakai guard RAII, jadi
    // refcount COM tidak bertambah tiap polling.
    let _com = ComGuard::acquire().ok()?;
    // SAFETY: antarmuka COM dimiliki lokal.
    unsafe {
        let enumerator = device_enumerator().ok()?;
        let device = if device_id.trim().is_empty() {
            enumerator
                .GetDefaultAudioEndpoint(eCapture, eConsole)
                .ok()?
        } else {
            let wide: Vec<u16> = device_id.encode_utf16().chain([0]).collect();
            enumerator
                .GetDevice(windows::core::PCWSTR(wide.as_ptr()))
                .ok()?
        };
        let volume: windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume =
            device.Activate(CLSCTX_ALL, None).ok()?;
        volume.GetMasterVolumeLevelScalar().ok()
    }
}

impl WasapiCapture {
    pub fn system_loopback() -> Result<Self, String> {
        Self::open(eRender, AUDCLNT_STREAMFLAGS_LOOPBACK, "")
    }

    pub fn microphone() -> Result<Self, String> {
        Self::open(eCapture, 0, "")
    }

    /// Loopback dari perangkat render terpilih (ID kosong =
    /// default Windows). Perangkat virtual yang merebut default
    /// dapat dihindari pengguna lewat dropdown Pre-Record.
    pub fn system_loopback_device(device_id: &str) -> Result<Self, String> {
        Self::open(eRender, AUDCLNT_STREAMFLAGS_LOOPBACK, device_id)
    }

    /// Mikrofon terpilih (ID kosong = default Windows).
    pub fn microphone_device(device_id: &str) -> Result<Self, String> {
        Self::open(eCapture, 0, device_id)
    }

    fn open(flow: EDataFlow, flags: u32, device_id: &str) -> Result<Self, String> {
        // B08-N3: guard hidup selama capture; jalur error di
        // bawah men-drop guard (CoUninitialize berpasangan),
        // jalur sukses memindahkannya ke Self.
        let com = ComGuard::acquire()?;
        // SAFETY: antarmuka COM dimiliki lokal; format mix
        // dibebaskan MixFormat; buffer paket selalu di-release.
        unsafe {
            let enumerator = device_enumerator()?;
            let device = if device_id.trim().is_empty() {
                enumerator
                    .GetDefaultAudioEndpoint(flow, eConsole)
                    .map_err(|error| {
                        wasapi_error(
                            tr(
                                "Perangkat audio default tidak tersedia",
                                "Default audio device is unavailable",
                            ),
                            error,
                        )
                    })?
            } else {
                let wide: Vec<u16> = device_id.encode_utf16().chain([0]).collect();
                enumerator
                    .GetDevice(windows::core::PCWSTR(wide.as_ptr()))
                    .map_err(|error| {
                        wasapi_error(
                            tr(
                                "Perangkat audio terpilih tidak ditemukan (mungkin dicabut)",
                                "Selected audio device not found (it may have been unplugged)",
                            ),
                            error,
                        )
                    })?
            };
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(|error| {
                wasapi_error(tr("Audio client gagal", "Audio client failed"), error)
            })?;
            let mix = MixFormat(client.GetMixFormat().map_err(|error| {
                wasapi_error(tr("Format audio gagal", "Audio format failed"), error)
            })?);
            if mix.0.is_null() {
                return Err(tr(
                    "Format audio kosong dari WASAPI",
                    "Empty audio format from WASAPI",
                )
                .to_string());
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
                return Err(tr_format(
                    "Format audio tidak wajar: {} Hz, {} channel",
                    "Unreasonable audio format: {} Hz, {} channels",
                    &[
                        &format.sample_rate.to_string(),
                        &format.channels.to_string(),
                    ],
                ));
            }
            // WAVEFORMATEXTENSIBLE: SubFormat, valid bits, and
            // the channel mask. The mask names each speaker
            // position, so the downmix does not guess the
            // layout from the channel count alone. A mask of
            // zero means the device did not specify positions.
            let (subformat_tag, valid_bits, channel_mask) =
                if format_tag == 0xFFFE && cb_size >= 22 {
                    let extensible =
                        std::ptr::read_unaligned(mix.0 as *const WAVEFORMATEXTENSIBLE);
                    let sub = extensible.SubFormat;
                    let tag = if (sub.data2, sub.data3, sub.data4) == SUBFORMAT_TAIL {
                        Some(sub.data1)
                    } else {
                        None
                    };
                    let mask = extensible.dwChannelMask;
                    (
                        tag,
                        extensible.Samples.wValidBitsPerSample,
                        if mask == 0 { None } else { Some(mask) },
                    )
                } else {
                    (None, container_bits, None)
                };
            if let Some(mask) = channel_mask {
                if mask.count_ones() as u16 != format.channels {
                    crate::logging::log(&tr_format(
                        "Mask channel audio 0x{} tidak cocok dengan {} channel; memakai urutan channel standar",
                        "Audio channel mask 0x{} does not match {} channels; using the standard channel order",
                        &[&format!("{mask:08X}"), &format.channels.to_string()],
                    ));
                }
            }
            let sample_format =
                classify_wasapi_format(format_tag, subformat_tag, container_bits, valid_bits)
            .ok_or_else(|| {
                tr_format(
                    "Format audio tidak didukung (tag 0x{}, {} bit); device dianggap tidak tersedia",
                    "Unsupported audio format (tag 0x{}, {} bit); device treated as unavailable",
                    &[
                        &format!("{format_tag:04X}"),
                        &container_bits.to_string(),
                    ],
                )
            })?;
            let block_align = base.nBlockAlign;
            // RC12 B08-N2: aturan sama dengan `audio::frames_to_f32`.
            // Dulu di sini hanya `<` sehingga frame berpadding diterima
            // lalu dibaca dengan offset yang salah. Layout frame yang
            // tidak persis channels * bytes_per_sample tidak dipercaya.
            let expected_align = format.channels as usize * sample_format.bytes_per_sample();
            if block_align as usize != expected_align {
                return Err(tr_format(
                    "Block align audio tidak valid: {} byte, harus {} byte untuk {} channel",
                    "Invalid audio block align: {} bytes, expected {} for {} channels",
                    &[
                        &block_align.to_string(),
                        &expected_align.to_string(),
                        &format.channels.to_string(),
                    ],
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
                        wasapi_error(
                            tr("Ukuran buffer audio gagal", "Audio buffer size failed"),
                            size_error,
                        )
                    })?;
                    let aligned = frames as i64 * 10_000_000 / format.sample_rate.max(1) as i64;
                    initialize(aligned).map_err(|retry_error| {
                        wasapi_error(
                            tr(
                                "WASAPI gagal diinisialisasi",
                                "WASAPI could not be initialised",
                            ),
                            retry_error,
                        )
                    })?;
                } else {
                    return Err(wasapi_error(
                        tr(
                            "WASAPI gagal diinisialisasi",
                            "WASAPI could not be initialised",
                        ),
                        error,
                    ));
                }
            }
            drop(mix);
            let capture: IAudioCaptureClient = client.GetService().map_err(|error| {
                wasapi_error(
                    tr("Capture client audio gagal", "Audio capture client failed"),
                    error,
                )
            })?;
            client.Start().map_err(|error| {
                wasapi_error(tr("WASAPI gagal mulai", "WASAPI could not start"), error)
            })?;
            Ok(Self {
                client,
                capture,
                format,
                sample_format,
                block_align,
                resampler: std::cell::RefCell::new(StatefulResampler::with_channel_mask(
                    format,
                    channel_mask,
                )),
                channel_mask,
                _com: com,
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

    pub fn channel_mask(&self) -> Option<u32> {
        self.channel_mask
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
        // SAFETY: WASAPI: interface COM dimiliki thread audio ini; buffer perangkat hanya diakses antara GetBuffer/ReleaseBuffer.
        unsafe {
            let mut read = AudioRead::default();
            loop {
                let packet = self.capture.GetNextPacketSize().map_err(|error| {
                    wasapi_error(
                        tr("Paket audio gagal dibaca", "Audio packet could not be read"),
                        error,
                    )
                })?;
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
                    .map_err(|error| {
                        wasapi_error(tr("Buffer audio gagal", "Audio buffer failed"), error)
                    })?;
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
                        return Err(tr(
                            "Paket audio terlalu besar; device dianggap tidak tersedia",
                            "Audio packet too large; device treated as unavailable",
                        )
                        .to_string());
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
                    tr("Paket audio tidak dapat didecode dengan aman; device dianggap tidak tersedia", "Audio packet could not be decoded safely; device treated as unavailable")
                        .to_string()
                })?;
                release.map_err(|error| {
                    wasapi_error(
                        tr(
                            "Buffer audio gagal dilepas",
                            "Audio buffer could not be released",
                        ),
                        error,
                    )
                })?;
                // Stateful: fase resampling kontinu antar-paket,
                // tidak ada lompatan di batas paket (RC8 kresek).
                let resampled = self.resampler.borrow_mut().process(&samples);
                read.samples.extend(resampled);
            }
            Ok(read)
        }
    }

    /// Jalur Stop produksi (B08-N2): baca paket terakhir yang
    /// masih antre di WASAPI lalu kuras ekor resampler dengan
    /// `StatefulResampler::flush()`, agar ekor rekaman 44,1 kHz
    /// (frame target terakhir yang menunggu frame sumber
    /// berikutnya) tidak hilang. Pemanggil thread audio
    /// mendorong hasil ini ke antrean sampel sebelum encoder
    /// difinalisasi. Dulu `flush()` hanya dipanggil unit test.
    pub fn stop_and_flush(&self) -> Vec<f32> {
        let mut samples = self
            .read_normalized_status()
            .map(|read| read.samples)
            .unwrap_or_default();
        samples.extend(self.resampler.borrow_mut().flush());
        samples
    }
}

impl Drop for WasapiCapture {
    fn drop(&mut self) {
        // SAFETY: WASAPI: interface COM dimiliki thread audio ini; buffer perangkat hanya diakses antara GetBuffer/ReleaseBuffer.
        unsafe {
            if let Err(error) = self.client.Stop() {
                crate::logging::log(&format!(
                    "WASAPI gagal berhenti: {}",
                    wasapi_error("Stop", error)
                ));
            }
        }
        // B08-N2 jaring pengaman jalur Stop: flush ekor resampler
        // selalu dipanggil di produksi. Bila pemanggil sudah
        // memakai stop_and_flush(), ekor ini kosong. Bila belum,
        // frame ekor tidak dapat lagi dikirim ke encoder dari
        // Drop, jadi jumlahnya dicatat terang, bukan hilang
        // diam-diam.
        let tail = self.resampler.borrow_mut().flush();
        if !tail.is_empty() {
            crate::logging::log(&format!(
                "WASAPI drop: ekor resampler {} frame tidak terkirim (pemanggil belum memakai stop_and_flush)",
                tail.len() / 2
            ));
        }
    }
}
