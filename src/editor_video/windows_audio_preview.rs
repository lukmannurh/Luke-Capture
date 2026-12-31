//! Audio preview nyata untuk Video Editor dan Review (RC11).
//!
//! Root cause RC10: preview hanya mendekode frame video; stream
//! audio tidak pernah diputar ke output Windows (tooltip lama
//! bahkan menulis "pratinjau tanpa suara"), jadi Play selalu
//! bisu walau berkas punya AAC 48 kHz.
//!
//! Modul ini menjalankan satu thread latar yang membuka
//! `IMFSourceReader` sendiri, meminta PCM 16-bit interleaved
//! 48 kHz stereo dari stream audio pertama, menerapkan gain
//! volume 0–200% (+ soft clamp) pada sampel, lalu memutarnya
//! lewat `waveOut` (winmm). FFI winmm dinyatakan manual seperti
//! pola comdlg32 di `app/windows.rs` karena fitur
//! `Win32_Media_Audio` pada windows crate tidak mencakup
//! waveOut; Cargo.toml tidak diubah.
//!
//! Pause/resume/seek/stop dikirim lewat channel ke thread
//! latar; seek menghentikan antrean waveOut (`waveOutReset`)
//! dan memulai decode dari posisi baru. `position()` adalah
//! posisi audio terakhir yang dijadwalkan ke waveOut (ujung
//! chunk terakhir yang ditulis), bukan posisi yang sedang
//! terdengar persis — selisihnya paling banyak panjang antrean
//! (~170 ms).

use crate::app::windows::tr;
use crate::audio::soft_limit;
use crate::encode::format_hresult;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Duration;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Variant::VT_I8;
use windows::core::{GUID, PCWSTR};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u32 = 2;
const BYTES_PER_FRAME: usize = 4; // stereo s16
/// Short queue (~64 ms of scheduled audio): volume/mute and
/// pause take effect almost immediately instead of after the
/// old ~170 ms of already-gained buffers.
const CHUNK_BYTES: usize = 1_024 * BYTES_PER_FRAME;
const MAX_QUEUED_BUFFERS: usize = 3;
/// Start/stop never block the UI thread without a bound: a
/// stuck Media Foundation call must not hang the editor.
const START_TIMEOUT: Duration = Duration::from_secs(3);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);
const HNS_PER_SECOND: i64 = 10_000_000;

// --- FFI winmm (waveOut) ---------------------------------------------------
// Layout WAVEFORMATEX/WAVEHDR sesuai dokumentasi Win32 x64.

#[repr(C)]
struct WaveFormatEx {
    w_format_tag: u16,
    n_channels: u16,
    n_samples_per_sec: u32,
    n_avg_bytes_per_sec: u32,
    n_block_align: u16,
    w_bits_per_sample: u16,
    cb_size: u16,
}

#[repr(C)]
struct WaveHdr {
    lp_data: *mut u8,
    dw_buffer_length: u32,
    dw_bytes_recorded: u32,
    dw_user: usize,
    dw_flags: u32,
    dw_loops: u32,
    lp_next: *mut c_void,
    reserved: usize,
}

const WAVE_MAPPER: u32 = 0xFFFF_FFFF;
const WHDR_DONE: u32 = 0x0000_0001;
const MMSYSERR_NOERROR: u32 = 0;

#[link(name = "winmm")]
// SAFETY: deklarasi FFI Win32; tanda tangan sesuai dokumentasi
// OS, pemanggil wajib memenuhi invariant tiap fungsi (handle
// valid, header/data hidup sampai WHDR_DONE + unprepare).
unsafe extern "system" {
    fn waveOutOpen(
        phwo: *mut *mut c_void,
        u_device_id: u32,
        pwfx: *const WaveFormatEx,
        dw_callback: usize,
        dw_instance: usize,
        fdw_open: u32,
    ) -> u32;
    fn waveOutPrepareHeader(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
    fn waveOutWrite(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
    fn waveOutUnprepareHeader(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
    fn waveOutPause(hwo: *mut c_void) -> u32;
    fn waveOutRestart(hwo: *mut c_void) -> u32;
    fn waveOutReset(hwo: *mut c_void) -> u32;
    fn waveOutClose(hwo: *mut c_void) -> u32;
}

/// Satu buffer waveOut yang sedang diantre. `data` dan `header`
/// di heap (Vec/Box) sehingga alamatnya stabil saat struct
/// berpindah di VecDeque; keduanya hanya dilepas sesudah
/// `waveOutUnprepareHeader` sukses.
struct WaveBuffer {
    header: Box<WaveHdr>,
    /// PCM yang ditunjuk header.lp_data; hanya ditahan hidup.
    _data: Vec<u8>,
}

impl WaveBuffer {
    fn is_done(&self) -> bool {
        self.header.dw_flags & WHDR_DONE != 0
    }
}

enum Command {
    Pause,
    Resume,
    Seek(Duration),
    Stop,
}

struct Shared {
    volume_percent: AtomicU32,
    position_hns: AtomicI64,
    /// Playback speed x1000 (500/1000/1500/2000 from the UI).
    speed_milli: AtomicU32,
    /// Stream ended or failed; the UI stops drift-seeking and
    /// surfaces the failure instead of seeking forever.
    ended: AtomicBool,
}

/// Pemutar audio preview. Thread latar dimiliki struct ini;
/// `stop()`/`Drop` menghentikannya bersih (antrean waveOut
/// di-reset, header di-unprepare, device ditutup, COM/MF
/// dilepas berpasangan di thread yang sama).
pub struct AudioPreview {
    commands: Sender<Command>,
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl AudioPreview {
    /// Mulai memutar audio `path` dari `start` dengan volume
    /// `volume_percent` (0–200, dijepit). Gagal jujur (Err
    /// dwibahasa) bila berkas tidak punya stream audio, decoder
    /// PCM ditolak, atau output audio Windows tidak terbuka;
    /// pemanggil tetap boleh menjalankan preview video.
    pub fn start(path: &Path, start: Duration, volume_percent: u32) -> Result<Self, String> {
        Self::start_with_speed(path, start, volume_percent, 1.0)
    }

    pub fn start_with_speed(
        path: &Path,
        start: Duration,
        volume_percent: u32,
        speed: f64,
    ) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            volume_percent: AtomicU32::new(volume_percent.min(200)),
            position_hns: AtomicI64::new(duration_to_hns(start)),
            speed_milli: AtomicU32::new(speed_to_milli(speed)),
            ended: AtomicBool::new(false),
        });
        let (command_tx, command_rx) = mpsc::channel::<Command>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let worker_path: PathBuf = path.to_path_buf();
        let worker_shared = shared.clone();
        let worker = std::thread::spawn(move || {
            run_worker(worker_path, start, worker_shared, command_rx, ready_tx);
        });
        match ready_rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(())) => Ok(Self {
                commands: command_tx,
                shared,
                worker: Some(worker),
            }),
            Ok(Err(error)) => {
                join_with_timeout(worker, STOP_TIMEOUT);
                Err(error)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Do not join: the worker may be stuck inside a
                // Media Foundation call. Detaching it keeps the
                // UI responsive; when the call returns, its
                // ready-send fails and it exits on its own.
                drop(command_tx);
                Err(format!(
                    "{}: {}",
                    tr(
                        "Audio preview tidak merespons saat dimulai",
                        "Audio preview did not respond while starting"
                    ),
                    path.display()
                ))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                join_with_timeout(worker, STOP_TIMEOUT);
                Err(format!(
                    "{}: {}",
                    tr(
                        "Audio preview gagal dimulai",
                        "Audio preview failed to start"
                    ),
                    path.display()
                ))
            }
        }
    }

    pub fn pause(&mut self) {
        let _ = self.commands.send(Command::Pause);
    }

    pub fn resume(&mut self) {
        let _ = self.commands.send(Command::Resume);
    }

    /// Lompat ke posisi sumber baru; decode dimulai ulang dari
    /// sana (antrean lama dibuang). Bekerja saat pause maupun
    /// sesudah stream habis.
    pub fn seek(&mut self, position: Duration) {
        self.shared
            .position_hns
            .store(duration_to_hns(position), Ordering::Relaxed);
        let _ = self.commands.send(Command::Seek(position));
    }

    /// Set preview playback speed (pitch-preserving stretch in
    /// the worker), so non-1x preview audio stays in sync
    /// instead of drifting and being seek-corrected.
    pub fn set_speed(&mut self, speed: f64) {
        self.shared
            .speed_milli
            .store(speed_to_milli(speed), Ordering::Relaxed);
    }

    /// True once the stream ended or failed. `position()` then
    /// stays at the last scheduled point; callers must not
    /// drift-seek a finished preview.
    pub fn ended(&self) -> bool {
        self.shared.ended.load(Ordering::Relaxed)
    }

    pub fn set_volume(&mut self, volume_percent: u32) {
        self.shared
            .volume_percent
            .store(volume_percent.min(200), Ordering::Relaxed);
    }

    pub fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = self.commands.send(Command::Stop);
            join_with_timeout(worker, STOP_TIMEOUT);
        }
    }

    /// Posisi audio terakhir yang dijadwalkan ke waveOut.
    pub fn position(&self) -> Duration {
        hns_to_duration(self.shared.position_hns.load(Ordering::Relaxed))
    }
}

impl Drop for AudioPreview {
    fn drop(&mut self) {
        self.stop();
    }
}

fn duration_to_hns(duration: Duration) -> i64 {
    (duration.as_nanos() / 100).min(i64::MAX as u128) as i64
}

fn hns_to_duration(hns: i64) -> Duration {
    Duration::from_nanos((hns.max(0) as u64).saturating_mul(100))
}

fn speed_to_milli(speed: f64) -> u32 {
    if speed.is_finite() && speed > 0.0 {
        (speed.clamp(0.25, 4.0) * 1000.0).round() as u32
    } else {
        1000
    }
}

/// Join a worker with a bound. On timeout the handle is
/// detached (the thread exits when its blocking call returns
/// and finds the command channel closed) instead of hanging
/// Drop / window close forever.
fn join_with_timeout(worker: std::thread::JoinHandle<()>, timeout: Duration) {
    let deadline = std::time::Instant::now() + timeout;
    while !worker.is_finished() {
        if std::time::Instant::now() >= deadline {
            crate::logging::log(
                "audio preview: worker tidak berhenti dalam batas waktu, dilepas",
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = worker.join();
}

fn mf_error(stage: &str, error: windows::core::Error) -> String {
    format!(
        "{stage}: {error} (HRESULT {})",
        format_hresult(error.code().0)
    )
}

/// Guard COM per thread latar (pasangan CoInitializeEx /
/// CoUninitialize; RPC_E_CHANGED_MODE = apartment sudah ada,
/// tidak di-uninitialize).
struct ComGuard {
    needs_uninitialize: bool,
}

impl ComGuard {
    fn acquire() -> Result<Self, String> {
        // SAFETY: dipanggil sekali di awal thread latar; guard
        // dilepas di thread yang sama sesudah semua antarmuka
        // COM/MF thread ini dilepas.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self {
                needs_uninitialize: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                needs_uninitialize: false,
            })
        } else {
            Err(format!(
                "{} (HRESULT {})",
                tr("COM gagal dimulai", "COM failed to initialize"),
                format_hresult(hr.0)
            ))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.needs_uninitialize {
            // SAFETY: berpasangan dengan CoInitializeEx sukses
            // di thread ini; antarmuka MF sudah dilepas sebelum
            // guard ini (urutan deklarasi di run_worker).
            unsafe { CoUninitialize() };
        }
    }
}

/// Buka Source Reader khusus audio: tanpa video processing,
/// hanya stream audio pertama yang dipilih, output PCM
/// 48 kHz stereo 16-bit. Err jelas bila tidak ada audio.
fn open_audio_reader(path: &Path) -> Result<(IMFSourceReader, u32), String> {
    // SAFETY: antarmuka MF dimiliki lokal; path UTF-16
    // null-terminated hidup selama pemanggilan.
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1).map_err(|error| {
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
        let _ = attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0);
        let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
        let reader =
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
            })?;
        // Cari stream audio pertama dari native media type.
        let mut audio_index: Option<u32> = None;
        for index in 0..64u32 {
            // Sparse stream numbering: an error on one index
            // does not prove later indexes are empty.
            let Ok(media) = reader.GetNativeMediaType(index, 0) else {
                continue;
            };
            if let Ok(major) = media.GetGUID(&MF_MT_MAJOR_TYPE)
                && major == MFMediaType_Audio
            {
                audio_index = Some(index);
                break;
            }
        }
        let Some(audio_index) = audio_index else {
            return Err(format!(
                "{}: {}",
                tr(
                    "Berkas ini tidak punya stream audio",
                    "This file has no audio stream"
                ),
                path.display()
            ));
        };
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
        reader
            .SetStreamSelection(audio_index, true)
            .map_err(|error| {
                mf_error(
                    tr(
                        "Stream audio tidak dapat dipilih",
                        "Could not select the audio stream",
                    ),
                    error,
                )
            })?;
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
        let _ = media.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS);
        let _ = media.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE);
        let _ = media.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
        let _ = media.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, BYTES_PER_FRAME as u32);
        let _ = media.SetUINT32(
            &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            SAMPLE_RATE * BYTES_PER_FRAME as u32,
        );
        reader
            .SetCurrentMediaType(audio_index, None, &media)
            .map_err(|error| {
                mf_error(
                    tr(
                        "Konverter audio PCM ditolak decoder",
                        "PCM audio converter was rejected by the decoder",
                    ),
                    error,
                )
            })?;
        // Verifikasi format yang benar-benar diberikan decoder;
        // waveOut dibuka persis 48 kHz stereo s16, format lain
        // akan terdengar salah kecepatan/pitch.
        let current = reader.GetCurrentMediaType(audio_index).map_err(|error| {
            mf_error(
                tr(
                    "Format audio hasil decode tidak terbaca",
                    "Could not read the decoded audio format",
                ),
                error,
            )
        })?;
        let rate = current
            .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
            .unwrap_or(0);
        let channels = current.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(0);
        let bits = current.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(0);
        if rate != SAMPLE_RATE || channels != CHANNELS || bits != 16 {
            return Err(format!(
                "{}: {} Hz, {} {}, {} bit",
                tr(
                    "Format audio hasil decode tidak didukung untuk preview",
                    "Decoded audio format is not supported for preview"
                ),
                rate,
                channels,
                tr("kanal", "channels"),
                bits
            ));
        }
        Ok((reader, audio_index))
    }
}

fn seek_reader(reader: &IMFSourceReader, position: Duration) -> Result<(), String> {
    // SAFETY: reader dimiliki thread latar ini.
    unsafe {
        let mut variant = PROPVARIANT::default();
        (*variant.Anonymous.Anonymous).vt = VT_I8;
        (*variant.Anonymous.Anonymous).Anonymous.hVal = duration_to_hns(position);
        reader
            .SetCurrentPosition(&GUID::zeroed(), &variant)
            .map_err(|error| mf_error(tr("Seek audio gagal", "Audio seek failed"), error))
    }
}

/// Baca satu sampel PCM. `Ok(None)` = akhir stream.
fn read_pcm_sample(
    reader: &IMFSourceReader,
    audio_index: u32,
) -> Result<Option<(i64, Vec<u8>)>, String> {
    // SAFETY: reader dimiliki thread latar; buffer sampel
    // dikunci, disalin penuh, lalu dibuka kuncinya.
    unsafe {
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
            .map_err(|error| {
                mf_error(
                    tr("Sampel audio gagal dibaca", "Failed to read audio sample"),
                    error,
                )
            })?;
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return Ok(None);
        }
        let Some(sample) = sample else {
            return Ok(Some((timestamp, Vec::new())));
        };
        let buffer = sample.ConvertToContiguousBuffer().map_err(|error| {
            mf_error(
                tr("Buffer audio gagal dibuat", "Failed to create audio buffer"),
                error,
            )
        })?;
        let mut pointer = std::ptr::null_mut();
        let mut max_length = 0u32;
        let mut current_length = 0u32;
        buffer
            .Lock(
                &mut pointer,
                Some(&mut max_length),
                Some(&mut current_length),
            )
            .map_err(|error| {
                mf_error(
                    tr("Buffer audio gagal dikunci", "Failed to lock audio buffer"),
                    error,
                )
            })?;
        if pointer.is_null() {
            let _ = buffer.Unlock();
            return Err(tr(
                "Buffer audio kosong dari Media Foundation",
                "Media Foundation returned an empty audio buffer",
            )
            .to_string());
        }
        let bytes = std::slice::from_raw_parts(pointer, current_length as usize).to_vec();
        let _ = buffer.Unlock();
        Ok(Some((timestamp, bytes)))
    }
}

/// PCM s16 interleaved to gained f32 stereo samples for the
/// time-stretch stage. Gain above 100% passes the soft clamp
/// so it does not hard-clip.
fn pcm_to_samples(pcm: &[u8], volume_percent: u32) -> Vec<f32> {
    let gain = volume_percent.min(200) as f32 / 100.0;
    let usable = pcm.len() - (pcm.len() % BYTES_PER_FRAME);
    pcm[..usable]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let sample = i16::from_le_bytes(*pair) as f32 / 32_768.0;
            soft_limit(sample * gain)
        })
        .collect()
}

/// Push samples through the stretch stage, or straight to
/// staging at 1x (no WSOLA latency or artefacts when the
/// editor speed is normal).
fn push_samples(
    staging: &mut Vec<u8>,
    stretch: &mut crate::audio::StereoTimeStretch,
    speed: f64,
    samples: &[f32],
) {
    if (speed - 1.0).abs() < f64::EPSILON {
        for sample in samples {
            let value = (crate::audio::clamp_sample(*sample) * 32_767.0)
                .round()
                .clamp(-32_768.0, 32_767.0) as i16;
            staging.extend_from_slice(&value.to_le_bytes());
        }
    } else {
        stretch.push(samples);
        drain_stretch(staging, stretch);
    }
}

/// Move finished stretch output into the byte staging buffer.
fn drain_stretch(staging: &mut Vec<u8>, stretch: &mut crate::audio::StereoTimeStretch) {
    for sample in stretch.take_output() {
        let value = (crate::audio::clamp_sample(sample) * 32_767.0)
            .round()
            .clamp(-32_768.0, 32_767.0) as i16;
        staging.extend_from_slice(&value.to_le_bytes());
    }
}

/// Antre waveOut milik thread latar. Semua fungsi unsafe
/// dibungkus di sini dengan invariant: header/data hidup di
/// `queue` sampai unprepare sukses.
struct WaveOut {
    handle: *mut c_void,
    queue: VecDeque<WaveBuffer>,
}

impl WaveOut {
    fn open() -> Result<Self, String> {
        let format = WaveFormatEx {
            w_format_tag: 1, // WAVE_FORMAT_PCM
            n_channels: CHANNELS as u16,
            n_samples_per_sec: SAMPLE_RATE,
            n_avg_bytes_per_sec: SAMPLE_RATE * BYTES_PER_FRAME as u32,
            n_block_align: BYTES_PER_FRAME as u16,
            w_bits_per_sample: 16,
            cb_size: 0,
        };
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: format hidup selama panggilan; callback null
        // (CALLBACK_NULL) sehingga tidak ada callback ke Rust.
        let result = unsafe {
            waveOutOpen(
                &mut handle,
                WAVE_MAPPER,
                &format,
                0,
                0,
                0, // CALLBACK_NULL
            )
        };
        if result != MMSYSERR_NOERROR || handle.is_null() {
            return Err(format!(
                "{} (waveOutOpen {})",
                tr(
                    "Output audio Windows tidak dapat dibuka",
                    "Could not open the Windows audio output"
                ),
                result
            ));
        }
        Ok(Self {
            handle,
            queue: VecDeque::new(),
        })
    }

    fn write(&mut self, mut data: Vec<u8>) -> Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }
        let mut buffer = WaveBuffer {
            header: Box::new(WaveHdr {
                lp_data: data.as_mut_ptr(),
                dw_buffer_length: data.len() as u32,
                dw_bytes_recorded: 0,
                dw_user: 0,
                dw_flags: 0,
                dw_loops: 0,
                lp_next: std::ptr::null_mut(),
                reserved: 0,
            }),
            _data: data,
        };
        let header_size = std::mem::size_of::<WaveHdr>() as u32;
        // SAFETY: handle valid; header/data di heap dan
        // dipindah ke queue sebelum fungsi kembali, jadi
        // alamatnya stabil sampai unprepare.
        let prepared =
            unsafe { waveOutPrepareHeader(self.handle, &mut *buffer.header, header_size) };
        if prepared != MMSYSERR_NOERROR {
            return Err(format!(
                "{} (waveOutPrepareHeader {})",
                tr(
                    "Buffer audio gagal disiapkan",
                    "Failed to prepare audio buffer"
                ),
                prepared
            ));
        }
        // SAFETY: header sudah di-prepare; buffer masuk queue
        // dan tidak dilepas sebelum WHDR_DONE + unprepare.
        let written = unsafe { waveOutWrite(self.handle, &mut *buffer.header, header_size) };
        if written != MMSYSERR_NOERROR {
            // SAFETY: write gagal berarti device tidak memakai
            // buffer; unprepare aman sebelum buffer dilepas.
            let _ =
                unsafe { waveOutUnprepareHeader(self.handle, &mut *buffer.header, header_size) };
            return Err(format!(
                "{} (waveOutWrite {})",
                tr(
                    "Audio gagal dikirim ke output",
                    "Failed to send audio to output"
                ),
                written
            ));
        }
        self.queue.push_back(buffer);
        Ok(())
    }

    /// Lepas buffer yang sudah selesai diputar (WHDR_DONE).
    fn reclaim_done(&mut self) {
        let header_size = std::mem::size_of::<WaveHdr>() as u32;
        while self.queue.front().is_some_and(WaveBuffer::is_done) {
            let Some(mut buffer) = self.queue.pop_front() else {
                break;
            };
            // SAFETY: WHDR_DONE berarti device selesai memakai
            // buffer; unprepare sebelum header/data dilepas.
            let result =
                unsafe { waveOutUnprepareHeader(self.handle, &mut *buffer.header, header_size) };
            if result != MMSYSERR_NOERROR {
                // Jangan lepas memori yang mungkin masih dipakai
                // device: bocorkan buffer ini (terbatas satu
                // chunk) dan catat, bukan use-after-free.
                crate::logging::log(&format!(
                    "audio preview: waveOutUnprepareHeader gagal ({result}), buffer dibocorkan aman"
                ));
                std::mem::forget(buffer);
            }
        }
    }

    /// Hentikan semua suara terantre dan lepas buffernya.
    fn flush(&mut self) {
        // SAFETY: handle valid; reset menandai semua buffer
        // terantre WHDR_DONE dan menghentikan pemutaran.
        let _ = unsafe { waveOutReset(self.handle) };
        for _ in 0..20 {
            self.reclaim_done();
            if self.queue.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // Reset seharusnya mengembalikan semua buffer; bila
        // masih ada yang belum done, bocorkan agar tidak ada
        // use-after-free (terbatas MAX_QUEUED_BUFFERS chunk).
        while let Some(buffer) = self.queue.pop_front() {
            crate::logging::log(
                "audio preview: buffer waveOut belum done sesudah reset, dibocorkan aman",
            );
            std::mem::forget(buffer);
        }
    }

    fn pause(&mut self) {
        // SAFETY: handle valid selama struct hidup.
        let _ = unsafe { waveOutPause(self.handle) };
    }

    fn resume(&mut self) {
        // SAFETY: handle valid selama struct hidup.
        let _ = unsafe { waveOutRestart(self.handle) };
    }

    fn close(mut self) {
        self.flush();
        // SAFETY: antrean kosong sesudah flush; handle ditutup
        // tepat sekali di sini.
        let _ = unsafe { waveOutClose(self.handle) };
        self.handle = std::ptr::null_mut();
    }
}

fn run_worker(
    path: PathBuf,
    start: Duration,
    shared: Arc<Shared>,
    commands: Receiver<Command>,
    ready: Sender<Result<(), String>>,
) {
    // Urutan deklarasi = urutan lepas terbalik: reader dan
    // waveOut dilepas sebelum MfGuard, MfGuard sebelum
    // ComGuard, sehingga MFShutdown/CoUninitialize berpasangan.
    let com = match ComGuard::acquire() {
        Ok(com) => com,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let _mf = match crate::encode::windows::MfGuard::acquire() {
        Ok(mf) => mf,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let (reader, audio_index) = match open_audio_reader(&path) {
        Ok(opened) => opened,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let mut wave = match WaveOut::open() {
        Ok(wave) => wave,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    if ready.send(Ok(())).is_err() {
        wave.close();
        return;
    }

    let mut paused = false;
    let mut ended = false;
    let mut pending_seek: Option<Duration> = Some(start);
    let mut skip_until_hns: i64 = duration_to_hns(start);
    let mut staging: Vec<u8> = Vec::with_capacity(CHUNK_BYTES * 2);
    // Ujung waktu (hns) PCM yang ada di staging/antrean.
    let mut staged_until_hns: i64 = skip_until_hns;
    // Pitch-preserving stretch so preview speed matches the
    // editor speed; recreated when the speed changes.
    let mut speed = shared.speed_milli.load(Ordering::Relaxed) as f64 / 1000.0;
    let mut stretch = crate::audio::StereoTimeStretch::new(speed);
    // Silence owed for a timestamp gap, streamed chunk by
    // chunk instead of one giant staging allocation.
    let mut pending_silence_frames: u64 = 0;
    // Decoded sample held behind owed silence so playback
    // order stays silence first, sample second.
    let mut pending_sample: Option<(Vec<f32>, i64)> = None;

    'outer: loop {
        // Perintah: saat idle (pause/habis) tunggu sebentar
        // agar thread tidak busy-loop; saat memutar, cek tanpa
        // menunggu di antara sampel.
        let first = if paused || ended {
            match commands.recv_timeout(Duration::from_millis(50)) {
                Ok(command) => Some(command),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break 'outer,
            }
        } else {
            match commands.try_recv() {
                Ok(command) => Some(command),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => break 'outer,
            }
        };
        let mut pending = first;
        while let Some(command) = pending.take() {
            match command {
                Command::Stop => break 'outer,
                Command::Pause => {
                    if !paused {
                        paused = true;
                        wave.pause();
                    }
                }
                Command::Resume => {
                    if paused {
                        paused = false;
                        wave.resume();
                    }
                }
                Command::Seek(position) => {
                    pending_seek = Some(position);
                }
            }
            pending = match commands.try_recv() {
                Ok(command) => Some(command),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => break 'outer,
            };
        }

        if let Some(position) = pending_seek.take() {
            wave.flush();
            staging.clear();
            pending_silence_frames = 0;
            pending_sample = None;
            stretch = crate::audio::StereoTimeStretch::new(speed);
            skip_until_hns = duration_to_hns(position);
            staged_until_hns = skip_until_hns;
            shared.position_hns.store(skip_until_hns, Ordering::Relaxed);
            ended = false;
            shared.ended.store(false, Ordering::Relaxed);
            if let Err(error) = seek_reader(&reader, position) {
                crate::logging::log(&format!("audio preview {}: {error}", path.display()));
                ended = true;
                shared.ended.store(true, Ordering::Relaxed);
            }
            // waveOutReset dapat membatalkan keadaan pause di
            // device; pasang lagi agar seek saat pause tetap
            // diam sampai Resume.
            if paused {
                wave.pause();
            }
        }

        if paused || ended {
            continue;
        }

        // Speed changed from the UI: rebuild the stretch stage
        // (queued audio is only ~64 ms, so no flush needed).
        let wanted_speed = shared.speed_milli.load(Ordering::Relaxed) as f64 / 1000.0;
        if (wanted_speed - speed).abs() > f64::EPSILON {
            speed = wanted_speed;
            stretch = crate::audio::StereoTimeStretch::new(speed);
        }

        wave.reclaim_done();
        if wave.queue.len() >= MAX_QUEUED_BUFFERS {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }

        // Drain staged audio / owed silence before decoding
        // more, so neither grows without bound and silence for
        // a long gap streams in chunks at playback pace.
        if staging.len() >= CHUNK_BYTES {
            let chunk: Vec<u8> = staging.drain(..CHUNK_BYTES).collect();
            if let Err(error) = wave.write(chunk) {
                crate::logging::log(&format!("audio preview {}: {error}", path.display()));
                ended = true;
                shared.ended.store(true, Ordering::Relaxed);
            }
            continue;
        }
        if pending_silence_frames > 0 && staging.is_empty() {
            let frames = pending_silence_frames.min((CHUNK_BYTES / BYTES_PER_FRAME) as u64);
            // Silence passes the stretch stage like real audio
            // so its output duration matches the source gap.
            push_samples(
                &mut staging,
                &mut stretch,
                speed,
                &vec![0.0f32; frames as usize * 2],
            );
            pending_silence_frames -= frames;
            staged_until_hns += frames as i64 * HNS_PER_SECOND / SAMPLE_RATE as i64;
            continue;
        }
        if pending_silence_frames == 0
            && let Some((samples, sample_end_hns)) = pending_sample.take()
        {
            push_samples(&mut staging, &mut stretch, speed, &samples);
            staged_until_hns = staged_until_hns.max(sample_end_hns);
            continue;
        }
        if pending_sample.is_some() {
            // Silence is still owed but staging holds pre-gap
            // audio: flush it (even as a short chunk) so the
            // silence can start; do not decode further ahead.
            if !staging.is_empty() {
                let chunk = std::mem::take(&mut staging);
                if let Err(error) = wave.write(chunk) {
                    crate::logging::log(&format!("audio preview {}: {error}", path.display()));
                    ended = true;
                    shared.ended.store(true, Ordering::Relaxed);
                }
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
            continue;
        }

        match read_pcm_sample(&reader, audio_index) {
            Ok(None) => {
                // Akhir stream: flush the stretch tail, send
                // the remaining staging, then idle (a later
                // seek is still served).
                stretch.finish();
                drain_stretch(&mut staging, &mut stretch);
                if !staging.is_empty() {
                    let chunk = std::mem::take(&mut staging);
                    if let Err(error) = wave.write(chunk) {
                        crate::logging::log(&format!("audio preview {}: {error}", path.display()));
                    } else {
                        shared
                            .position_hns
                            .store(staged_until_hns, Ordering::Relaxed);
                    }
                }
                ended = true;
                shared.ended.store(true, Ordering::Relaxed);
            }
            Ok(Some((timestamp, pcm))) => {
                if pcm.is_empty() {
                    continue;
                }
                let frames = (pcm.len() / BYTES_PER_FRAME) as i64;
                let sample_end_hns = timestamp + frames * HNS_PER_SECOND / SAMPLE_RATE as i64;
                if sample_end_hns <= skip_until_hns {
                    continue;
                }
                // Potong bagian sebelum posisi seek (seek MF
                // mendarat di keyframe/sampel sebelumnya).
                let skip_frames = if timestamp < skip_until_hns {
                    ((skip_until_hns - timestamp) * SAMPLE_RATE as i64 / HNS_PER_SECOND)
                        .clamp(0, frames) as usize
                } else {
                    0
                };
                // Stream yang mulai terlambat / celah di tengah:
                // isi silence agar audio tetap sejajar playhead
                // (tanpa ini posisi terjadwal melompat dan
                // penjaga drift UI akan seek berulang). Batas
                // 30 detik agar timestamp rusak tidak membuat
                // alokasi raksasa.
                let mut owed_silence = false;
                if timestamp > staged_until_hns + HNS_PER_SECOND / 20 {
                    // Owe silence for the gap, streamed above
                    // in chunks. Gaps over 10 minutes are
                    // treated as corrupt timestamps: jump the
                    // remainder instead of playing hours of
                    // silence.
                    let gap_frames = ((timestamp - staged_until_hns) * SAMPLE_RATE as i64
                        / HNS_PER_SECOND)
                        .max(0) as u64;
                    let owed = gap_frames.min(SAMPLE_RATE as u64 * 600);
                    pending_silence_frames += owed;
                    owed_silence = owed > 0;
                    let jumped = gap_frames - owed;
                    staged_until_hns += jumped as i64 * HNS_PER_SECOND / SAMPLE_RATE as i64;
                }
                let volume = shared.volume_percent.load(Ordering::Relaxed);
                let samples = pcm_to_samples(&pcm[skip_frames * BYTES_PER_FRAME..], volume);
                if owed_silence {
                    // Hold this sample behind the silence; the
                    // loop stages it once the gap is filled.
                    pending_sample = Some((samples, sample_end_hns));
                } else {
                    push_samples(&mut staging, &mut stretch, speed, &samples);
                    staged_until_hns = staged_until_hns.max(sample_end_hns);
                }
                // Kuras semua chunk yang muat antrean (sampel
                // decode besar / padding silence tidak boleh
                // menumpuk di staging tanpa batas).
                while staging.len() >= CHUNK_BYTES && wave.queue.len() < MAX_QUEUED_BUFFERS {
                    let chunk: Vec<u8> = staging.drain(..CHUNK_BYTES).collect();
                    match wave.write(chunk) {
                        Ok(()) => {
                            // Posisi terjadwal = ujung chunk
                            // terakhir; staging sisa belum
                            // terjadwal.
                            let remaining_frames = (staging.len() / BYTES_PER_FRAME) as i64;
                            // Staging holds stretched output;
                            // convert its length back to
                            // source time at the current speed.
                            let scheduled_until = staged_until_hns
                                - (remaining_frames as f64 * speed) as i64 * HNS_PER_SECOND
                                    / SAMPLE_RATE as i64;
                            shared
                                .position_hns
                                .store(scheduled_until, Ordering::Relaxed);
                        }
                        Err(error) => {
                            crate::logging::log(&format!(
                                "audio preview {}: {error}",
                                path.display()
                            ));
                            ended = true;
                            shared.ended.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
            }
            Err(error) => {
                crate::logging::log(&format!("audio preview {}: {error}", path.display()));
                ended = true;
                shared.ended.store(true, Ordering::Relaxed);
            }
        }
    }

    wave.close();
    drop(reader);
    drop(_mf);
    drop(com);
}
