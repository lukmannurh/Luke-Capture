//! SAFETY convention (RC8): blok `unsafe` di berkas ini hanya
//! memanggil Media Foundation dengan antarmuka COM yang dimiliki
//! lokal; buffer sample dikunci, disalin, lalu dibuka kuncinya
//! sebelum dipakai; tidak ada pointer yang hidup melewati
//! pemanggilan.

//! Pipeline rekam MP4 Media Foundation (`IMFSinkWriter`) untuk rc5.
//!
//! Jaminan yang ditegakkan di sini, bukan diserahkan ke pemanggil:
//! - H.264 Main Profile, input NV12 rapat stride = lebar genap, frame rate
//!   24/1 atau 30/1, PAR 1:1, `MF_MT_AVG_BITRATE` wajar, metadata warna
//!   BT.709 limited-range yang cocok dengan konversi di `encode::mod`.
//! - Timestamp video dikanonikkan per slot fps dan monotonik; frame
//!   duplikat/mundur dibuang, durasi sample eksak (333.333/333.334 bergantian
//!   pada 30 fps). Setiap `WriteSample` dan `Finalize` memeriksa HRESULT.
//! - Audio AAC 48 kHz stereo selalu sinkron: gap WASAPI kosong/sunyi/tidak
//!   tersedia diisi silence PCM; stream audio tidak pernah setengah rusak.
//!   Tanpa audio berarti tanpa stream audio sama sekali.
//! - Encoder hardware (Quick Sync/vendor) di-probe lewat `MFTEnumEx` dan
//!   hanya diizinkan bila benar-benar terdaftar. Bila pembuatan writer atau
//!   sample video pertama gagal di mode hardware, writer dibuat ulang
//!   seketika dengan encoder software Microsoft dan audio yang tertahan
//!   diputar ulang; tidak ada frame yang hilang diam-diam.
//! - `Finalize` selalu diikuti validasi buka-ulang lewat MF Source Reader
//!   (durasi > 0, stream video H.264 valid, frame pertama ter-decode).
//!   Kegagalan mengembalikan error bertahap + HRESULT untuk dialog UI.
//!
//! `Mp4Writer` sengaja `!Send`: objek COM dibuat, dipakai, dan difinalisasi
//! di thread encoder yang sama.

use super::{
    EncodeTestRequest, EncodeTestScenario, EncoderDimensions, EncoderMode, HNS_PER_SECOND,
    Mp4FinalizeReport, Mp4Validation, Mp4ValidationError, Mp4WriterDropAction, VideoAssignment,
    VideoTimeline, format_hresult, format_stage_hresult_error, mp4_writer_drop_action,
    normalize_aac_bitrate_bps, normalize_encoder_dimensions, normalize_record_fps,
    normalize_video_bitrate_bps, sample_len_u32, sample_pool_slot, video_timestamp_for_slot,
};
use crate::audio::{
    audio_sample_duration_hns, canonical_audio_timestamp_hns, silence_frames_before,
};
use crate::config::{tr, tr_format};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Variant::{VT_I8, VT_UI8};
use windows::core::{Interface, PCWSTR, PWSTR};

/// Batas audio PCM yang ditahan sebelum sample video pertama diterima mode
/// hardware (~5,4 detik 48 kHz stereo s16). Melewati batas ini writer
/// langsung beralih ke software agar memori tidak tumbuh tanpa batas.
const MAX_PENDING_AUDIO_BYTES: usize = 2 * 1024 * 1024;
/// Silence ditulis dalam potongan 100 ms agar sample AAC tidak raksasa.
const SILENCE_CHUNK_FRAMES: usize = 4_800;
/// Gap audio yang memicu pengisian silence saat frame video tiba.
const AUDIO_LAG_FILL_THRESHOLD_HNS: i64 = HNS_PER_SECOND;

fn mf_error(stage: &str, error: windows::core::Error) -> String {
    // S140: Display windows::core::Error sudah memuat "(0x...)";
    // format_stage_hresult_error membuang token lama dan
    // mencetak HRESULT tepat sekali.
    format_stage_hresult_error(stage, &error.to_string(), error.code().0)
}

fn validation_error(stage: &'static str, error: windows::core::Error) -> Mp4ValidationError {
    Mp4ValidationError::with_hresult(stage, error.to_string(), error.code().0)
}

/// Guard COM per thread. `RPC_E_CHANGED_MODE` berarti thread sudah STA;
/// pipeline tetap berjalan di apartment itu (tidak ada `CoUninitialize`
/// pasangan), error lain gagal terang dengan HRESULT.
struct ComGuard {
    needs_uninitialize: bool,
}

impl ComGuard {
    pub(crate) fn acquire() -> Result<Self, String> {
        // SAFETY: inisialisasi COM thread ini; pasangan
        // CoUninitialize di Drop guard yang sama.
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
            Err(tr_format(
                "CoInitializeEx gagal (HRESULT {})",
                "CoInitializeEx failed (HRESULT {})",
                &[&format_hresult(hr.0)],
            ))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.needs_uninitialize {
            // SAFETY: COM/Media Foundation di thread ini; interface dimiliki lokal dan dilepas (Drop/Release) pada jalur yang sama, pointer buffer valid selama pemanggilan sinkron.
            unsafe { CoUninitialize() };
        }
    }
}

/// Refcount proses untuk `MFStartup`/`MFShutdown`: shutdown hanya setelah
/// writer/reader terakhir dilepas, tidak pernah di tengah writer lain.
static MF_REFCOUNT: Mutex<usize> = Mutex::new(0);

pub(crate) struct MfGuard;

impl MfGuard {
    pub(crate) fn acquire() -> Result<Self, String> {
        let mut count = MF_REFCOUNT.lock().map_err(|_| {
            tr(
                "Kunci Media Foundation rusak",
                "Media Foundation lock is poisoned",
            )
            .to_string()
        })?;
        if *count == 0 {
            // SAFETY: COM/Media Foundation di thread ini; interface dimiliki lokal dan dilepas (Drop/Release) pada jalur yang sama, pointer buffer valid selama pemanggilan sinkron.
            unsafe {
                MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                    .map_err(|error| mf_error(tr("MFStartup gagal", "MFStartup failed"), error))?;
            }
        }
        *count += 1;
        Ok(Self)
    }
}

impl Drop for MfGuard {
    fn drop(&mut self) {
        if let Ok(mut count) = MF_REFCOUNT.lock() {
            *count = count.saturating_sub(1);
            if *count == 0 {
                // SAFETY: COM/Media Foundation di thread ini; interface dimiliki lokal dan dilepas (Drop/Release) pada jalur yang sama, pointer buffer valid selama pemanggilan sinkron.
                unsafe {
                    let _ = MFShutdown();
                }
            }
        }
    }
}

/// Hasil probe encoder H.264 hardware yang terdaftar di mesin ini.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HardwareEncoderProbe {
    /// Nama ramah semua MFT encoder H.264 hardware (NV12 -> H.264).
    pub encoders: Vec<String>,
    /// Ada encoder Intel Quick Sync di antara yang terdaftar.
    pub quick_sync: bool,
}

impl HardwareEncoderProbe {
    pub fn available(&self) -> bool {
        !self.encoders.is_empty()
    }
}

/// Probe aman: hanya enumerasi `MFTEnumEx`, tidak mengaktifkan transform
/// apa pun, tidak menyentuh device. Kegagalan enumerasi berarti daftar
/// kosong (mode software), bukan error fatal.
pub fn probe_hardware_h264_encoders() -> HardwareEncoderProbe {
    let mut probe = HardwareEncoderProbe::default();
    // SAFETY: COM/Media Foundation di thread ini; interface dimiliki lokal dan dilepas (Drop/Release) pada jalur yang sama, pointer buffer valid selama pemanggilan sinkron.
    unsafe {
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;
        let result = MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &mut activates,
            &mut count,
        );
        if result.is_err() || activates.is_null() {
            return probe;
        }
        for index in 0..count as usize {
            // Ambil kepemilikan tiap IMFActivate agar Release terpanggil.
            let activate = std::ptr::read(activates.add(index));
            if let Some(activate) = activate {
                let mut name_ptr = PWSTR::null();
                let mut name_len: u32 = 0;
                if activate
                    .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name_ptr, &mut name_len)
                    .is_ok()
                    && !name_ptr.is_null()
                {
                    let slice = std::slice::from_raw_parts(name_ptr.0, name_len as usize);
                    let name = String::from_utf16_lossy(slice);
                    let lower = name.to_ascii_lowercase();
                    if lower.contains("quick sync")
                        || (lower.contains("intel") && lower.contains("h.264"))
                    {
                        probe.quick_sync = true;
                    }
                    probe.encoders.push(name);
                    CoTaskMemFree(Some(name_ptr.0 as *const _));
                } else {
                    probe.encoders.push(
                        tr("encoder hardware tanpa nama", "unnamed hardware encoder").to_string(),
                    );
                }
            }
        }
        CoTaskMemFree(Some(activates as *const _));
    }
    probe
}

#[derive(Debug, Clone, Copy)]
struct WriterConfig {
    dimensions: EncoderDimensions,
    fps: u32,
    video_bitrate_bps: u32,
    audio_bitrate_bps: Option<u32>,
}

struct WriterInner {
    writer: IMFSinkWriter,
    video_stream: u32,
    audio_stream: Option<u32>,
}

struct WriterState {
    inner: Option<WriterInner>,
    mode: EncoderMode,
    timeline: VideoTimeline,
    first_video_written: bool,
    video_frames_written: u64,
    audio_frames_written: u64,
    silence_frames_written: u64,
    pending_audio: VecDeque<(Vec<u8>, i64)>,
    pending_audio_bytes: usize,
    last_nv12: Option<Arc<Vec<u8>>>,
    sample_pool: SamplePool,
}

/// One reusable IMFSample + IMFMediaBuffer pair. The buffer only
/// grows; a slot created for a video frame also serves audio.
struct PooledSample {
    sample: IMFSample,
    buffer: IMFMediaBuffer,
    capacity: u32,
}

/// Ring pool of sample/buffer pairs (S0301/S0302): creating both
/// COM objects per frame cost two allocations per frame on the
/// encoder thread. Slots cycle through SAMPLE_POOL_SLOTS, so a
/// pair is not rewritten until eight further samples were sent.
#[derive(Default)]
struct SamplePool {
    slots: Vec<Option<PooledSample>>,
    sequence: u64,
}

impl SamplePool {
    fn clear(&mut self) {
        // Dropping our references only; a sample still queued in
        // the sink writer keeps its own reference and is never
        // mutated after this point.
        self.slots.clear();
        self.sequence = 0;
    }
}

pub struct Mp4Writer {
    path: PathBuf,
    config: WriterConfig,
    probe: HardwareEncoderProbe,
    state: RefCell<WriterState>,
    // Urutan drop: state (writer COM) lebih dulu, lalu MF, lalu COM.
    _mf: MfGuard,
    _com: ComGuard,
    _not_send: PhantomData<Rc<()>>,
}

impl Mp4Writer {
    /// Membuat writer MP4. Dimensi dibulatkan ke bawah genap, fps dijepit
    /// 24/30, bitrate dinormalisasi; baca kembali lewat `width()`/`height()`/
    /// `fps()` karena frame yang ditulis harus mengikuti nilai itu.
    /// `audio_bitrate: None` atau `Some(0)` berarti tanpa stream audio.
    pub fn new(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        video_bitrate: u32,
        audio_bitrate: Option<u32>,
    ) -> Result<Self, String> {
        let dimensions = normalize_encoder_dimensions(width, height).ok_or_else(|| {
            tr_format(
                "Dimensi rekam tidak valid untuk H.264: {}x{}",
                "Recording dimensions are not valid for H.264: {}x{}",
                &[&width.to_string(), &height.to_string()],
            )
        })?;
        let fps = normalize_record_fps(fps);
        let config = WriterConfig {
            dimensions,
            fps,
            video_bitrate_bps: normalize_video_bitrate_bps(video_bitrate, dimensions, fps),
            audio_bitrate_bps: normalize_aac_bitrate_bps(audio_bitrate),
        };
        let com = ComGuard::acquire()?;
        let mf = MfGuard::acquire()?;
        let probe = probe_hardware_h264_encoders();
        let mut mode = if probe.available() {
            EncoderMode::HardwarePreferred
        } else {
            EncoderMode::Software
        };
        // Audit rc6: profil H.264 Main, input NV12 rapat (stride = lebar),
        // timestamp kanonis per slot + SampleDuration eksak per slot
        // (video_duration_for_slot); semua ditegakkan di media_type_video
        // dan write_sample, dicatat di sini agar log membuktikannya.
        crate::logging::log(&format!(
            "mp4-writer profile=H264-Main input=NV12 {}x{} stride={} fps={}/1 sample_duration_hns={}..{} video_bitrate={} audio_bitrate={:?}",
            dimensions.width,
            dimensions.height,
            dimensions.stride,
            fps,
            super::video_duration_for_slot(0, fps),
            super::video_duration_for_slot(1, fps),
            config.video_bitrate_bps,
            config.audio_bitrate_bps,
        ));
        crate::logging::log(&format!(
            "mp4-writer mode={} hardware=[{}] path={}",
            mode.name(),
            probe.encoders.join(", "),
            path.display()
        ));
        let inner = match create_inner(path, config, mode) {
            Ok(inner) => inner,
            Err(error) if mode == EncoderMode::HardwarePreferred => {
                // Setup hardware gagal (SetInputMediaType/BeginWriting):
                // fallback software seketika, file parsial dibuang dulu.
                mode = EncoderMode::Software;
                let _ = std::fs::remove_file(path);
                create_inner(path, config, mode).map_err(|software_error| {
                    // S140: satu HRESULT per pesan; detail hardware
                    // disebut tanpa token 0x kedua.
                    format!(
                        "{software_error} (hardware sebelumnya: {})",
                        super::strip_hresult_tokens(&error)
                    )
                })?
            }
            Err(error) => {
                // Software juga gagal (atau mode HardwareOnly): berkas
                // parsial yang sudah dibuka create_inner tidak boleh
                // tertinggal di folder hasil pengguna.
                let _ = std::fs::remove_file(path);
                return Err(error);
            }
        };
        Ok(Self {
            path: path.to_path_buf(),
            config,
            probe,
            state: RefCell::new(WriterState {
                inner: Some(inner),
                mode,
                timeline: VideoTimeline::new(fps),
                first_video_written: false,
                video_frames_written: 0,
                audio_frames_written: 0,
                silence_frames_written: 0,
                pending_audio: VecDeque::new(),
                pending_audio_bytes: 0,
                last_nv12: None,
                sample_pool: SamplePool::default(),
            }),
            _mf: mf,
            _com: com,
            _not_send: PhantomData,
        })
    }

    pub fn width(&self) -> u32 {
        self.config.dimensions.width
    }

    pub fn height(&self) -> u32 {
        self.config.dimensions.height
    }

    pub fn fps(&self) -> u32 {
        self.config.fps
    }

    pub fn video_bitrate_bps(&self) -> u32 {
        self.config.video_bitrate_bps
    }

    pub fn audio_bitrate_bps(&self) -> Option<u32> {
        self.config.audio_bitrate_bps
    }

    pub fn encoder_mode(&self) -> EncoderMode {
        self.state.borrow().mode
    }

    pub fn hardware_probe(&self) -> &HardwareEncoderProbe {
        &self.probe
    }

    /// Sample video pertama sudah diterima encoder. Pemanggil rekam
    /// memakai ini (bersama kesiapan writer) untuk me-reset counter
    /// drop pasca-init (rc6 T6).
    pub fn first_video_written(&self) -> bool {
        self.state.borrow().first_video_written
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Menulis satu frame NV12 rapat (`width*height*3/2` byte).
    /// Timestamp dikanonikkan ke slot fps; frame duplikat/mundur dibuang
    /// diam-diam sebagai drop (bukan error) agar pacing tetap sinkron.
    pub fn write_video_nv12(&self, nv12: &[u8], timestamp_hns: i64) -> Result<(), String> {
        self.write_video_inner(nv12, None, timestamp_hns)
    }

    /// Varian tanpa copy untuk cache idle: frame `Arc` yang sama dapat
    /// dikirim ulang saat desktop idle dan dipakai writer untuk mengisi
    /// slot kosong / menutup akhir audio yang lebih panjang.
    pub fn write_video_nv12_arc(
        &self,
        nv12: Arc<Vec<u8>>,
        timestamp_hns: i64,
    ) -> Result<(), String> {
        self.write_video_inner(&nv12, Some(nv12.clone()), timestamp_hns)
    }

    fn write_video_inner(
        &self,
        nv12: &[u8],
        shared: Option<Arc<Vec<u8>>>,
        timestamp_hns: i64,
    ) -> Result<(), String> {
        let expected = self.config.dimensions.nv12_len();
        if nv12.len() != expected {
            return Err(tr_format(
                "Frame NV12 tidak valid: {} byte, perlu {} ({}x{})",
                "Invalid NV12 frame: {} bytes, expected {} ({}x{})",
                &[
                    &nv12.len().to_string(),
                    &expected.to_string(),
                    &self.width().to_string(),
                    &self.height().to_string(),
                ],
            ));
        }
        let mut state = self.state.borrow_mut();
        let Some(assignment) = state.timeline.plan(timestamp_hns) else {
            state.timeline.note_dropped_duplicate();
            return Ok(());
        };
        // Isi slot kosong dengan frame terakhir yang sudah dikonversi,
        // dibatasi 5 detik agar lompatan timestamp rusak tidak meledak.
        if assignment.gap_slots > 0
            && let Some(last) = state.last_nv12.clone()
        {
            let fill = assignment.gap_slots.min(self.config.fps as u64 * 5);
            let first_fill_slot = assignment.slot - fill;
            for slot in first_fill_slot..assignment.slot {
                let fill_assignment = VideoAssignment {
                    slot,
                    timestamp_hns: video_timestamp_for_slot(slot, self.config.fps),
                    duration_hns: super::video_duration_for_slot(slot, self.config.fps),
                    gap_slots: 0,
                };
                self.write_video_sample(&mut state, &last, fill_assignment)?;
                state.timeline.commit(fill_assignment);
                state.video_frames_written += 1;
            }
        }
        match self.write_video_sample(&mut state, nv12, assignment) {
            Ok(()) => {}
            Err(error)
                if !state.first_video_written && state.mode == EncoderMode::HardwarePreferred =>
            {
                // Sample pertama hardware gagal: buat ulang software,
                // putar ulang audio tertahan, lalu coba frame ini sekali lagi.
                self.recreate_software(&mut state)
                    .map_err(|recreate_error| {
                        format!(
                            "{recreate_error} (hardware sebelumnya: {})",
                            super::strip_hresult_tokens(&error)
                        )
                    })?;
                self.write_video_sample(&mut state, nv12, assignment)?;
            }
            Err(error) => {
                // S050: kegagalan hardware SESUDAH frame pertama
                // tidak dapat di-fallback ke software tanpa
                // membuang frame yang sudah tertulis (file yang
                // sama akan ditimpa). Jalur aman: berhenti dengan
                // pesan jelas; Drop Mp4Writer memfinalisasi file
                // parsial agar rekaman sampai titik ini tetap
                // dapat diputar, bukan hilang diam-diam.
                if state.mode == EncoderMode::HardwarePreferred && state.first_video_written {
                    crate::logging::log(&format!(
                        "mp4-writer: encoder hardware gagal sesudah {} frame ({error}); berhenti aman, file parsial difinalisasi",
                        state.video_frames_written
                    ));
                    return Err(tr_format(
                        "Encoder hardware gagal di tengah rekaman sesudah {} frame; rekaman dihentikan aman dan file parsial dipertahankan. Detail: {}",
                        "Hardware encoder failed mid-recording after {} frames; recording stopped safely and the partial file was kept. Detail: {}",
                        &[&state.video_frames_written.to_string(), &error.to_string()],
                    ));
                }
                return Err(error);
            }
        }
        state.timeline.commit(assignment);
        state.video_frames_written += 1;
        state.first_video_written = true;
        if let Some(shared) = shared {
            state.last_nv12 = Some(shared);
        }
        // Audio yang tertahan sebelum frame pertama dialirkan bertahap
        // mengikuti timestamp video (+200 ms), agar antrean muxer tidak
        // dipenuhi audio jauh di depan video (risiko stall throttling).
        self.drain_pending_audio(&mut state, Some(assignment.timestamp_hns + 2_000_000))?;
        // Audio tertinggal jauh (WASAPI kosong/device hilang): isi silence
        // sampai timestamp video ini agar AAC tidak berlubang.
        if state
            .inner
            .as_ref()
            .is_some_and(|inner| inner.audio_stream.is_some())
        {
            let audio_end = canonical_audio_timestamp_hns(state.audio_frames_written);
            if assignment.timestamp_hns - audio_end > AUDIO_LAG_FILL_THRESHOLD_HNS {
                let target = assignment.timestamp_hns;
                self.fill_silence_until(&mut state, target)?;
            }
        }
        Ok(())
    }

    fn write_video_sample(
        &self,
        state: &mut WriterState,
        nv12: &[u8],
        assignment: VideoAssignment,
    ) -> Result<(), String> {
        let inner = state.inner.as_ref().ok_or_else(|| {
            tr("Writer MP4 sudah ditutup", "MP4 writer is already closed").to_string()
        })?;
        write_sample(
            &mut state.sample_pool,
            &inner.writer,
            inner.video_stream,
            nv12,
            assignment.timestamp_hns,
            assignment.duration_hns,
        )
        .map_err(|error| {
            tr_format(
                "WriteSample video gagal: {}",
                "Video WriteSample failed: {}",
                &[&error],
            )
        })
    }

    /// Menulis PCM16 48 kHz stereo. Tanpa stream audio: no-op bersih.
    /// Gap sebelum timestamp diisi silence; timestamp mundur digeser ke
    /// akhir media audio. Panjang harus kelipatan 4 byte (satu frame).
    pub fn write_audio_pcm16(&self, pcm: &[u8], timestamp_hns: i64) -> Result<(), String> {
        if self.config.audio_bitrate_bps.is_none() || pcm.is_empty() {
            return Ok(());
        }
        if !pcm.len().is_multiple_of(4) {
            return Err(tr_format(
                "PCM16 stereo tidak valid: {} byte bukan kelipatan 4",
                "Invalid stereo PCM16: {} bytes is not a multiple of 4",
                &[&pcm.len().to_string()],
            ));
        }
        let mut state = self.state.borrow_mut();
        if !state.first_video_written {
            // Tahan sampai sample video pertama membuktikan encoder
            // (hardware/software) bekerja; bila hardware gagal, audio ini
            // diputar ulang ke writer software tanpa hilang. Melewati batas
            // berarti video tidak kunjung tiba: beralih ke software dan
            // tulis langsung daripada memori tumbuh tanpa batas.
            if state.pending_audio_bytes + pcm.len() > MAX_PENDING_AUDIO_BYTES {
                if state.mode == EncoderMode::HardwarePreferred {
                    self.recreate_software(&mut state)?;
                }
                self.drain_pending_audio(&mut state, None)?;
                return self.write_audio_now(&mut state, pcm, timestamp_hns);
            }
            state.pending_audio_bytes += pcm.len();
            state.pending_audio.push_back((pcm.to_vec(), timestamp_hns));
            return Ok(());
        }
        self.write_audio_now(&mut state, pcm, timestamp_hns)
    }

    /// Menulis audio tertahan dengan timestamp <= `up_to_hns`
    /// (`None` = semuanya, untuk finalisasi).
    fn drain_pending_audio(
        &self,
        state: &mut WriterState,
        up_to_hns: Option<i64>,
    ) -> Result<(), String> {
        while let Some((_, timestamp_hns)) = state.pending_audio.front() {
            if up_to_hns.is_some_and(|limit| *timestamp_hns > limit) {
                break;
            }
            let (pcm, timestamp_hns) = state.pending_audio.pop_front().unwrap_or_default();
            state.pending_audio_bytes = state.pending_audio_bytes.saturating_sub(pcm.len());
            self.write_audio_now(state, &pcm, timestamp_hns)?;
        }
        Ok(())
    }

    fn write_audio_now(
        &self,
        state: &mut WriterState,
        pcm: &[u8],
        timestamp_hns: i64,
    ) -> Result<(), String> {
        let silence = silence_frames_before(timestamp_hns, state.audio_frames_written);
        if silence > 0 {
            self.write_silence_frames(state, silence)?;
        }
        let frames = pcm.len() / 4;
        let start_frame = state.audio_frames_written;
        let inner = state.inner.as_ref().ok_or_else(|| {
            tr("Writer MP4 sudah ditutup", "MP4 writer is already closed").to_string()
        })?;
        let Some(stream) = inner.audio_stream else {
            return Ok(());
        };
        write_sample(
            &mut state.sample_pool,
            &inner.writer,
            stream,
            pcm,
            canonical_audio_timestamp_hns(start_frame),
            audio_sample_duration_hns(start_frame, frames),
        )
        .map_err(|error| {
            tr_format(
                "WriteSample audio gagal: {}",
                "Audio WriteSample failed: {}",
                &[&error],
            )
        })?;
        state.audio_frames_written += frames as u64;
        Ok(())
    }

    fn write_silence_frames(
        &self,
        state: &mut WriterState,
        mut frames: usize,
    ) -> Result<(), String> {
        static SILENCE: [u8; SILENCE_CHUNK_FRAMES * 4] = [0; SILENCE_CHUNK_FRAMES * 4];
        let silence = &SILENCE;
        while frames > 0 {
            let chunk = frames.min(SILENCE_CHUNK_FRAMES);
            let start_frame = state.audio_frames_written;
            let inner = state.inner.as_ref().ok_or_else(|| {
                tr("Writer MP4 sudah ditutup", "MP4 writer is already closed").to_string()
            })?;
            let Some(stream) = inner.audio_stream else {
                return Ok(());
            };
            write_sample(
                &mut state.sample_pool,
                &inner.writer,
                stream,
                &silence[..chunk * 4],
                canonical_audio_timestamp_hns(start_frame),
                audio_sample_duration_hns(start_frame, chunk),
            )
            .map_err(|error| {
                tr_format(
                    "WriteSample silence gagal: {}",
                    "Silence WriteSample failed: {}",
                    &[&error],
                )
            })?;
            state.audio_frames_written += chunk as u64;
            state.silence_frames_written += chunk as u64;
            frames -= chunk;
        }
        Ok(())
    }

    /// Mengisi silence sampai akhir media audio mencapai `target_hns`.
    fn fill_silence_until(&self, state: &mut WriterState, target_hns: i64) -> Result<(), String> {
        let silence = silence_frames_before(target_hns, state.audio_frames_written);
        if silence > 0 {
            self.write_silence_frames(state, silence)?;
        }
        Ok(())
    }

    /// Membuang writer hardware dan membuat ulang writer software di path
    /// yang sama. Audio yang tertahan tetap di antrean untuk dialirkan
    /// mengikuti timestamp video ke writer software.
    fn recreate_software(&self, state: &mut WriterState) -> Result<(), String> {
        // Samples queued in the failed hardware writer must never
        // be rewritten for the software writer.
        state.sample_pool.clear();
        state.inner = None; // Release writer lama sebelum file dihapus.
        let _ = std::fs::remove_file(&self.path);
        state.inner = Some(
            create_inner(&self.path, self.config, EncoderMode::Software).inspect_err(|_| {
                // RC12 B06-N1: retry software gagal tidak boleh
                // meninggalkan berkas parsial.
                let _ = std::fs::remove_file(&self.path);
            })?,
        );
        state.mode = EncoderMode::Software;
        // Audio tertahan tetap di antrean dan dialirkan mengikuti video.
        Ok(())
    }

    /// Finalisasi + validasi buka-ulang. Kompatibel dengan pemanggil lama.
    pub fn finalize(self) -> Result<(), String> {
        self.finalize_validated()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Finalisasi dengan laporan lengkap untuk dialog UI/log.
    ///
    /// Sebelum `Finalize`: audio yang lebih pendek dari video ditutup
    /// silence (termasuk kasus WASAPI tidak pernah memberi sample), video
    /// yang lebih pendek dari audio ditutup pengulangan frame terakhir
    /// bila tersedia. Sesudah `Finalize`, file dibuka ulang lewat Source
    /// Reader; kegagalan validasi adalah error, bukan sukses diam-diam.
    pub fn finalize_validated(self) -> Result<Mp4FinalizeReport, Mp4ValidationError> {
        // RC12 B06-N1: setiap cabang gagal membuang berkas setengah jadi,
        // supaya `*.mp4` rusak tidak tampak seperti rekaman sah.
        let path = self.path.clone();
        let result = self.finalize_inner();
        // RC14: bitrate rata-rata hasil rekaman dicatat di log.
        // Pertanyaan "kenapa berkas kecil / kenapa burik" jadi bisa
        // dijawab dari log sendiri, tanpa hitung manual.
        if let Ok(report) = &result {
            let seconds = report.validation.duration_seconds();
            if seconds > 0.1 {
                let mbps = report.validation.file_bytes as f64 * 8.0 / seconds / 1_000_000.0;
                crate::logging::log(&format!(
                    "mp4-writer hasil path={} durasi={seconds:.2} dtk ukuran={:.2} MB rata-rata={mbps:.2} Mbps",
                    path.display(),
                    report.validation.file_bytes as f64 / 1_000_000.0
                ));
            }
        }
        if let Err(error) = &result {
            if std::fs::remove_file(&path).is_ok() {
                crate::logging::log(&format!(
                    "mp4-writer: berkas gagal finalisasi dihapus: {} ({error})",
                    path.display()
                ));
            } else {
                crate::logging::log(&format!(
                    "mp4-writer: gagal hapus berkas finalisasi {} ({error})",
                    path.display()
                ));
            }
        }
        result
    }

    fn finalize_inner(self) -> Result<Mp4FinalizeReport, Mp4ValidationError> {
        let mut state = self.state.borrow_mut();
        if state.video_frames_written == 0 {
            return Err(Mp4ValidationError::new(
                tr("finalisasi MP4", "MP4 finalization"),
                tr(
                    "tidak ada frame video yang berhasil ditulis",
                    "no video frame was written successfully",
                ),
            ));
        }
        if !state.first_video_written {
            return Err(Mp4ValidationError::new(
                tr("finalisasi MP4", "MP4 finalization"),
                tr(
                    "sample video pertama tidak pernah diterima encoder",
                    "first video sample was never accepted by the encoder",
                ),
            ));
        }
        // Semua audio tertahan harus masuk sebelum silence penutup dihitung.
        self.drain_pending_audio(&mut state, None)
            .map_err(|message| {
                Mp4ValidationError::new(tr("menulis audio tertahan", "writing held audio"), message)
            })?;
        let video_end = state.timeline.end_hns();
        if state
            .inner
            .as_ref()
            .is_some_and(|inner| inner.audio_stream.is_some())
        {
            self.fill_silence_until(&mut state, video_end)
                .map_err(|message| {
                    Mp4ValidationError::new(
                        tr("mengisi silence akhir", "filling trailing silence"),
                        message,
                    )
                })?;
            // Audio lebih panjang dari video: ulangi frame terakhir agar
            // kedua stream berakhir bersama (maksimal 5 detik).
            let audio_end = canonical_audio_timestamp_hns(state.audio_frames_written);
            if audio_end > video_end
                && let Some(last) = state.last_nv12.clone()
                && let Some(last_slot) = state.timeline.last_slot()
            {
                let extra_slots = ((audio_end - video_end) as i128 * self.config.fps as i128
                    / HNS_PER_SECOND as i128) as u64;
                for slot in last_slot + 1..=last_slot + extra_slots.min(self.config.fps as u64 * 5)
                {
                    let assignment = VideoAssignment {
                        slot,
                        timestamp_hns: video_timestamp_for_slot(slot, self.config.fps),
                        duration_hns: super::video_duration_for_slot(slot, self.config.fps),
                        gap_slots: 0,
                    };
                    self.write_video_sample(&mut state, &last, assignment)
                        .map_err(|message| {
                            Mp4ValidationError::new(
                                tr("menutup akhir video", "closing the video tail"),
                                message,
                            )
                        })?;
                    state.timeline.commit(assignment);
                    state.video_frames_written += 1;
                }
            }
        }
        state.sample_pool.clear();
        let inner = state.inner.take().ok_or_else(|| {
            Mp4ValidationError::new(
                tr("finalisasi MP4", "MP4 finalization"),
                tr("writer sudah ditutup", "writer is already closed"),
            )
        })?;
        let report = Mp4FinalizeReport {
            validation: Mp4Validation {
                path: self.path.clone(),
                file_bytes: 0,
                duration_hns: 0,
                video_width: self.width(),
                video_height: self.height(),
                has_audio: self.config.audio_bitrate_bps.is_some(),
                audio_sample_rate: None,
                audio_channels: None,
                first_frame_timestamp_hns: 0,
                first_frame_bytes: 0,
            },
            encoder_mode: state.mode,
            video_frames_written: state.video_frames_written,
            dropped_duplicate_video_frames: state.timeline.dropped_duplicates(),
            silence_frames_written: state.silence_frames_written,
            hardware_encoders_found: self.probe.encoders.clone(),
        };
        // SAFETY: pemanggilan Win32/COM dengan handle milik proses ini; argumen pointer/string valid selama pemanggilan sinkron dan handle dibebaskan berpasangan pada jalur yang sama.
        unsafe {
            inner.writer.Finalize().map_err(|error| {
                validation_error(tr("Finalize MP4 gagal", "MP4 finalize failed"), error)
            })?;
        }
        drop(inner);
        drop(state);
        let validation = validate_mp4(&self.path)?;
        Ok(Mp4FinalizeReport {
            validation,
            ..report
        })
    }
}

impl Mp4Writer {
    /// Finalize darurat untuk `Drop` (rc6 T1): aliran audio tertahan dan
    /// silence penutup dicoba, lalu `Finalize` tetap dipanggil walau
    /// langkah sebelumnya gagal, agar file parsial sebisa mungkin tetap
    /// dapat diputar. Error pertama dikembalikan untuk log; file tidak
    /// pernah dihapus di sini.
    fn finalize_best_effort(&self, state: &mut WriterState) -> Result<(), String> {
        let mut first_error: Option<String> = None;
        if let Err(error) = self.drain_pending_audio(state, None) {
            first_error = Some(error);
        }
        let video_end = state.timeline.end_hns();
        if state
            .inner
            .as_ref()
            .is_some_and(|inner| inner.audio_stream.is_some())
            && let Err(error) = self.fill_silence_until(state, video_end)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        state.sample_pool.clear();
        let Some(inner) = state.inner.take() else {
            return Err(first_error.unwrap_or_else(|| {
                tr("writer sudah ditutup", "writer is already closed").to_string()
            }));
        };
        // SAFETY: pemanggilan Win32/COM dengan handle milik proses ini; argumen pointer/string valid selama pemanggilan sinkron dan handle dibebaskan berpasangan pada jalur yang sama.
        let finalize_result = unsafe {
            inner.writer.Finalize().map_err(|error| {
                mf_error(
                    tr(
                        "Finalize darurat MP4 gagal",
                        "Emergency MP4 finalize failed",
                    ),
                    error,
                )
            })
        };
        drop(inner); // Release COM + file lock sebelum pemanggil menyentuh file.
        match (finalize_result, first_error) {
            (Ok(()), None) => Ok(()),
            (Ok(()), Some(error)) => Err(error),
            (Err(error), _) => Err(error),
        }
    }
}

/// rc6 T1: rantai `?` di thread encoder (disk penuh, lock antivirus,
/// WriteSample gagal) keluar tanpa `finalize_validated()`; Drop ini
/// memastikan rekaman tidak hilang diam-diam. Catatan jujur: profil
/// release memakai `panic = "abort"`, jadi Drop tidak berjalan saat
/// panic/abort — hanya pada keluar normal termasuk jalur error `?`.
impl Drop for Mp4Writer {
    fn drop(&mut self) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            crate::logging::log(&format!(
                "Mp4Writer drop: state sedang dipinjam, file parsial dipertahankan {}",
                self.path.display()
            ));
            return;
        };
        match mp4_writer_drop_action(
            state.inner.is_some(),
            state.video_frames_written,
            state.first_video_written,
        ) {
            Mp4WriterDropAction::NoOp => {}
            Mp4WriterDropAction::ReleaseOnly => {
                state.inner = None;
                crate::logging::log(&format!(
                    "Mp4Writer drop tanpa frame video: writer dilepas, file parsial dipertahankan {}",
                    self.path.display()
                ));
            }
            Mp4WriterDropAction::FinalizeBestEffort => {
                let frames = state.video_frames_written;
                match self.finalize_best_effort(&mut state) {
                    Ok(()) => crate::logging::log(&format!(
                        "Mp4Writer drop: finalize darurat berhasil frames={frames} path={}",
                        self.path.display()
                    )),
                    Err(error) => crate::logging::log(&format!(
                        "Mp4Writer drop: finalize darurat gagal ({error}), file parsial dipertahankan {}",
                        self.path.display()
                    )),
                }
            }
        }
    }
}

fn create_inner(
    path: &Path,
    config: WriterConfig,
    mode: EncoderMode,
) -> Result<WriterInner, String> {
    // SAFETY: COM/Media Foundation di thread ini; interface dimiliki lokal dan dilepas (Drop/Release) pada jalur yang sama, pointer buffer valid selama pemanggilan sinkron.
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 4).map_err(|error| {
            mf_error(
                tr("Atribut sink writer gagal", "Sink writer attributes failed"),
                error,
            )
        })?;
        let attributes = attributes.ok_or_else(|| {
            tr(
                "Atribut sink writer kosong",
                "Sink writer attributes were empty",
            )
            .to_string()
        })?;
        // Hardware hanya bila probe menemukan encoder hardware terdaftar;
        // selain itu software eksplisit agar tidak ada tebakan driver lama.
        attributes
            .SetUINT32(
                &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
                u32::from(mode == EncoderMode::HardwarePreferred),
            )
            .map_err(|error| {
                mf_error(
                    tr(
                        "Atribut hardware transform gagal",
                        "Hardware transform attribute failed",
                    ),
                    error,
                )
            })?;
        // Throttling AKTIF (0): WriteSample memberi backpressure saat encoder
        // i3 tertinggal, antrean internal tidak tumbuh tanpa batas dan drop
        // terjadi terkendali di antrean capture, bukan di memori MF.
        attributes
            .SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 0)
            .map_err(|error| {
                mf_error(
                    tr("Atribut throttling gagal", "Throttling attribute failed"),
                    error,
                )
            })?;
        // MF_MPEG4SINK_MOOV_BEFORE_MDAT sengaja TIDAK dipakai: sink harus
        // menyalin/remux seluruh file saat Finalize (IO ganda di laptop
        // lama) dan jalur itu gagal E_ACCESSDENIED di runner Windows
        // Server CI. moov di akhir file tetap diputar normal oleh
        // pemutar lokal; faststart hanya penting untuk streaming web.
        let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
        let writer =
            MFCreateSinkWriterFromURL(PCWSTR(wide.as_ptr()), None::<&IMFByteStream>, &attributes)
                .map_err(|error| {
                mf_error(
                    tr("MP4 writer gagal dibuat", "MP4 writer could not be created"),
                    error,
                )
            })?;

        let video_output = media_type_video(config, true)?;
        let video_stream = writer.AddStream(&video_output).map_err(|error| {
            mf_error(
                tr(
                    "Stream video gagal ditambah",
                    "Video stream could not be added",
                ),
                error,
            )
        })?;
        let video_input = media_type_video(config, false)?;
        // RC11 anti-burik (uji fisik ~1,5 Mbps): PeakConstrainedVBR
        // dengan MeanBitRate eksplisit + MaxBitRate puncak 1,5x +
        // GOP 2 detik. Akar kegagalan lama yang terbukti dari kode:
        // (1) HRESULT semua SetUINT32 rate-control dibuang
        // (`let _ =`), (2) AVEncCommonMeanBitRate tidak pernah
        // diset — hanya MF_MT_AVG_BITRATE di tipe output, yang
        // dapat diabaikan encoder VBR/Quick Sync begitu mode
        // PeakConstrainedVBR aktif tanpa mean, (3) penolakan
        // SetInputMediaType dicoba ulang TANPA parameter sama
        // sekali (rate control default encoder), dan (4) tidak ada
        // baca-balik nilai aktual, jadi semuanya tak terlihat di
        // log. Sekarang: tiap SetUINT32 diperiksa + dicatat,
        // penolakan dicoba ulang dengan parameter inti saja
        // sebelum tanpa parameter, dan nilai aktual dibaca balik
        // sesudah BeginWriting (log_encoder_readback).
        let mut params_applied = "penuh";
        let encoding_params = encoder_parameters(config, EncoderParamTier::Full);
        let set_input =
            writer.SetInputMediaType(video_stream, &video_input, encoding_params.as_ref());
        if let Err(error) = set_input {
            crate::logging::log(&format!(
                "mp4-writer: parameter encoder penuh ditolak ({}), mencoba parameter inti rate-control",
                mf_error("SetInputMediaType", error)
            ));
            params_applied = "inti";
            let core_params = encoder_parameters(config, EncoderParamTier::Core);
            if let Err(core_error) =
                writer.SetInputMediaType(video_stream, &video_input, core_params.as_ref())
            {
                crate::logging::log(&format!(
                    "mp4-writer: parameter inti ditolak ({}), mencoba tanpa parameter (rate control default encoder)",
                    mf_error("SetInputMediaType", core_error)
                ));
                // Last parameter tier before none: mean bitrate
                // only, so even a picky encoder keeps the target
                // instead of its own default (S0359).
                params_applied = "mean-saja";
                let mean_params = encoder_parameters(config, EncoderParamTier::MeanOnly);
                if let Err(mean_error) =
                    writer.SetInputMediaType(video_stream, &video_input, mean_params.as_ref())
                {
                    crate::logging::log(&format!(
                        "mp4-writer: parameter mean-saja ditolak ({}), mencoba tanpa parameter (rate control default encoder)",
                        mf_error("SetInputMediaType", mean_error)
                    ));
                    params_applied = "tanpa-parameter";
                    writer
                        .SetInputMediaType(video_stream, &video_input, None)
                        .map_err(|error| {
                            mf_error(
                                tr(
                                    "Input NV12 ditolak encoder H.264",
                                    "H.264 encoder rejected NV12 input",
                                ),
                                error,
                            )
                        })?;
                }
            }
        }

        let audio_stream = if let Some(bitrate) = config.audio_bitrate_bps {
            let audio_output = media_type_audio(bitrate, true)?;
            let stream = writer.AddStream(&audio_output).map_err(|error| {
                mf_error(
                    tr(
                        "Stream audio gagal ditambah",
                        "Audio stream could not be added",
                    ),
                    error,
                )
            })?;
            let audio_input = media_type_audio(bitrate, false)?;
            writer
                .SetInputMediaType(stream, &audio_input, None)
                .map_err(|error| {
                    mf_error(
                        tr(
                            "Input PCM ditolak encoder AAC",
                            "AAC encoder rejected PCM input",
                        ),
                        error,
                    )
                })?;
            Some(stream)
        } else {
            None
        };
        writer.BeginWriting().map_err(|error| {
            mf_error(
                tr("Penulisan MP4 gagal mulai", "MP4 writing could not start"),
                error,
            )
        })?;
        // RC11: baca balik nilai aktual encoder sesudah
        // BeginWriting dan catat — bukti rate control benar-benar
        // aktif, bukan sekadar diminta.
        log_encoder_readback(&writer, video_stream, config, params_applied);
        Ok(WriterInner {
            writer,
            video_stream,
            audio_stream,
        })
    }
}

/// Parameter encoder H.264 sebagai IMFAttributes untuk
/// SetInputMediaType. `full=true`: RateControlMode
/// PeakConstrainedVBR + MeanBitRate (target rata-rata) +
/// MaxBitRate (puncak 1,5x) + GOP 2 detik. `full=false`:
/// parameter inti rate-control saja (tanpa GOP), untuk encoder
/// yang menolak set penuh. HRESULT TIAP SetUINT32 diperiksa dan
/// kegagalannya dicatat dengan nama parameter (RC11: dulu
/// dibuang diam-diam, akar bitrate ~1,5 Mbps tak terlihat).
#[derive(Clone, Copy, PartialEq, Eq)]
enum EncoderParamTier {
    /// Rate control + GOP + MaxQP + quality.
    Full,
    /// Rate control only.
    Core,
    /// Mean bitrate only (last tier before no parameters).
    MeanOnly,
}

fn encoder_parameters(config: WriterConfig, tier: EncoderParamTier) -> Option<IMFAttributes> {
    let mean_bitrate = config.video_bitrate_bps;
    // RC14: puncak 2x rata-rata, bukan 1,5x. Adegan bergerak
    // (geser jendela, scroll) boleh memakai bitrate jauh lebih
    // tinggi; bitrate tidak menambah beban CPU per frame, yang
    // menentukan beban adalah resolusi, fps, dan preset encoder.
    let max_bitrate = mean_bitrate.saturating_mul(2);
    // SAFETY: atribut COM dibuat lokal dan dikembalikan.
    let attributes = unsafe {
        let mut attributes = None;
        match MFCreateAttributes(&mut attributes, 4) {
            Ok(()) => attributes?,
            Err(error) => {
                crate::logging::log(&format!(
                    "mp4-writer: MFCreateAttributes parameter encoder gagal ({})",
                    mf_error("MFCreateAttributes", error)
                ));
                return None;
            }
        }
    };
    let set_checked = |name: &str, key: &windows::core::GUID, value: u32| {
        // SAFETY: atribut COM lokal; SetUINT32 sinkron.
        let result = unsafe { attributes.SetUINT32(key, value) };
        match result {
            Ok(()) => crate::logging::log(&format!(
                "mp4-writer: parameter {name}={value} diterima atribut"
            )),
            Err(error) => crate::logging::log(&format!(
                "mp4-writer: parameter {name}={value} DITOLAK ({})",
                mf_error("SetUINT32", error)
            )),
        }
    };
    if tier != EncoderParamTier::MeanOnly {
        set_checked(
            "AVEncCommonRateControlMode=PeakConstrainedVBR",
            &CODECAPI_AVEncCommonRateControlMode,
            eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32,
        );
    }
    set_checked(
        "AVEncCommonMeanBitRate",
        &CODECAPI_AVEncCommonMeanBitRate,
        mean_bitrate,
    );
    if tier != EncoderParamTier::MeanOnly {
        set_checked(
            "AVEncCommonMaxBitRate",
            &CODECAPI_AVEncCommonMaxBitRate,
            max_bitrate,
        );
    }
    if tier == EncoderParamTier::Full {
        // RC14: GOP 1 detik (dulu 2 detik). Pencarian di pemutar
        // dan pratinjau lebih cepat, dan kesalahan prediksi tidak
        // menumpuk selama 2 detik.
        set_checked("AVEncMPVGOPSize", &CODECAPI_AVEncMPVGOPSize, config.fps);
        // RC14: batas QP maksimum. PeakConstrainedVBR boleh
        // memakai bit lebih sedikit pada layar statis, tetapi tanpa
        // batas QP encoder software di i3 Gen 2 memilih QP tinggi
        // dan teks menjadi blok ("burik"). QP 30 masih di bawah
        // ambang blok untuk teks 768p.
        set_checked("AVEncVideoMaxQP", &CODECAPI_AVEncVideoMaxQP, 30);
        // RC14: petunjuk kualitas 0-100. Best-effort; kalau
        // ditolak, baris log di atas menyebut nama parameternya.
        set_checked("AVEncCommonQuality", &CODECAPI_AVEncCommonQuality, 70);
    }
    Some(attributes)
}

/// Baca balik nilai AKTUAL encoder sesudah BeginWriting (RC11):
/// AVEncCommonMaxBitRate/MeanBitRate/RateControlMode lewat
/// ICodecAPI transform encoder + MF_MT_AVG_BITRATE tipe output
/// ternegosiasi. Semua best-effort: kegagalan baca dicatat apa
/// adanya, tidak menggagalkan rekaman yang sudah mulai.
fn log_encoder_readback(
    writer: &IMFSinkWriter,
    video_stream: u32,
    config: WriterConfig,
    params_applied: &str,
) {
    let mut avg_bitrate: Option<u32> = None;
    let mut mean_bitrate: Option<u32> = None;
    let mut max_bitrate: Option<u32> = None;
    let mut rate_control: Option<u32> = None;
    let mut max_qp: Option<u32> = None;
    let mut quality: Option<u32> = None;
    // S148: unsafe per pemanggilan COM, bukan satu blok raksasa.
    // SAFETY: antarmuka COM dimiliki writer lokal; pemanggilan
    // sinkron di thread encoder ini.
    let transform = writer.cast::<IMFSinkWriterEx>().ok().and_then(|writer_ex| {
        let mut transform: Option<IMFTransform> = None;
        // SAFETY: writer_ex valid selama pemanggilan.
        unsafe {
            writer_ex
                .GetTransformForStream(video_stream, 0, None, &mut transform)
                .ok()?;
        }
        transform
    });
    if let Some(transform) = transform {
        // SAFETY: transform encoder valid selama pemanggilan.
        if let Ok(output_type) = unsafe { transform.GetOutputCurrentType(0) } {
            // SAFETY: media type valid selama pemanggilan.
            avg_bitrate = unsafe { output_type.GetUINT32(&MF_MT_AVG_BITRATE) }.ok();
        }
        if let Ok(codec_api) = transform.cast::<ICodecAPI>() {
            let read_u32 = |key: &windows::core::GUID| -> Option<u32> {
                // SAFETY: ICodecAPI valid selama pemanggilan.
                let value = unsafe { codec_api.GetValue(key) }.ok()?;
                // VT_UI4=19, VT_I4=3: skalar tanpa alokasi,
                // tidak perlu VariantClear.
                // SAFETY: union dibaca sesuai vt yang diperiksa.
                unsafe {
                    let variant = &value.Anonymous.Anonymous;
                    match variant.vt.0 {
                        19 => Some(variant.Anonymous.ulVal),
                        3 => u32::try_from(variant.Anonymous.lVal).ok(),
                        _ => None,
                    }
                }
            };
            mean_bitrate = read_u32(&CODECAPI_AVEncCommonMeanBitRate);
            max_bitrate = read_u32(&CODECAPI_AVEncCommonMaxBitRate);
            rate_control = read_u32(&CODECAPI_AVEncCommonRateControlMode);
            max_qp = read_u32(&CODECAPI_AVEncVideoMaxQP);
            quality = read_u32(&CODECAPI_AVEncCommonQuality);
        }
    }
    crate::logging::log(&format!(
        "mp4-writer readback params={params_applied} target_mean={} target_max={} aktual: MF_MT_AVG_BITRATE={avg_bitrate:?} AVEncCommonMeanBitRate={mean_bitrate:?} AVEncCommonMaxBitRate={max_bitrate:?} AVEncCommonRateControlMode={rate_control:?} AVEncVideoMaxQP={max_qp:?} AVEncCommonQuality={quality:?} (1=PeakConstrainedVBR)",
        config.video_bitrate_bps,
        config.video_bitrate_bps.saturating_mul(2),
    ));
    // Peringatan terang bila encoder jelas tidak menahan target:
    // mean aktual di bawah separuh target = jalur burik lama.
    if let Some(actual_mean) = mean_bitrate.or(avg_bitrate)
        && actual_mean < config.video_bitrate_bps / 2
    {
        crate::logging::log(&format!(
            "mp4-writer PERINGATAN: bitrate aktual {actual_mean} jauh di bawah target {} — encoder tidak menahan rate control",
            config.video_bitrate_bps
        ));
    }
}

fn set_u32(media: &IMFMediaType, key: &windows::core::GUID, value: u32) -> Result<(), String> {
    // SAFETY: COM/Media Foundation di thread ini; interface dimiliki lokal dan dilepas (Drop/Release) pada jalur yang sama, pointer buffer valid selama pemanggilan sinkron.
    unsafe {
        media.SetUINT32(key, value).map_err(|error| {
            mf_error(
                tr("Atribut media type gagal", "Media type attribute failed"),
                error,
            )
        })
    }
}

fn set_u64(media: &IMFMediaType, key: &windows::core::GUID, value: u64) -> Result<(), String> {
    // SAFETY: COM/Media Foundation di thread ini; interface dimiliki lokal dan dilepas (Drop/Release) pada jalur yang sama, pointer buffer valid selama pemanggilan sinkron.
    unsafe {
        media.SetUINT64(key, value).map_err(|error| {
            mf_error(
                tr("Atribut media type gagal", "Media type attribute failed"),
                error,
            )
        })
    }
}

fn set_guid(
    media: &IMFMediaType,
    key: &windows::core::GUID,
    value: &windows::core::GUID,
) -> Result<(), String> {
    // SAFETY: COM/Media Foundation di thread ini; interface dimiliki lokal dan dilepas (Drop/Release) pada jalur yang sama, pointer buffer valid selama pemanggilan sinkron.
    unsafe {
        media.SetGUID(key, value).map_err(|error| {
            mf_error(
                tr("Atribut media type gagal", "Media type attribute failed"),
                error,
            )
        })
    }
}

fn media_type_video(config: WriterConfig, output: bool) -> Result<IMFMediaType, String> {
    // SAFETY: COM/Media Foundation di thread ini; interface dimiliki lokal dan dilepas (Drop/Release) pada jalur yang sama, pointer buffer valid selama pemanggilan sinkron.
    // S148: hanya MFCreateMediaType yang unsafe; set_*
    // adalah pembungkus aman dengan HRESULT terperiksa.
    let media = unsafe { MFCreateMediaType() }.map_err(|error| {
        mf_error(
            tr(
                "Media type video gagal dibuat",
                "Video media type could not be created",
            ),
            error,
        )
    })?;
    let dims = config.dimensions;
    set_guid(&media, &MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    set_guid(
        &media,
        &MF_MT_SUBTYPE,
        if output {
            &MFVideoFormat_H264
        } else {
            &MFVideoFormat_NV12
        },
    )?;
    set_u32(
        &media,
        &MF_MT_INTERLACE_MODE,
        MFVideoInterlace_Progressive.0 as u32,
    )?;
    set_u64(
        &media,
        &MF_MT_FRAME_SIZE,
        ((dims.width as u64) << 32) | dims.height as u64,
    )?;
    // Frame rate eksak 24/1 atau 30/1, PAR 1:1.
    set_u64(&media, &MF_MT_FRAME_RATE, ((config.fps as u64) << 32) | 1)?;
    set_u64(&media, &MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
    if output {
        set_u32(&media, &MF_MT_AVG_BITRATE, config.video_bitrate_bps)?;
        // Main Profile: kompatibel luas, lebih efisien dari Baseline
        // untuk teks layar. Level sengaja tidak ditetapkan; encoder
        // memilih level yang sah untuk dimensi/bitrate ini.
        set_u32(
            &media,
            &MF_MT_MPEG2_PROFILE,
            eAVEncH264VProfile_Main.0 as u32,
        )?;
        // Sample H.264 tidak independen (P/B-frame).
        set_u32(&media, &MF_MT_ALL_SAMPLES_INDEPENDENT, 0)?;
    } else {
        // Stride NV12 rapat positif: baris pertama adalah baris atas,
        // bidang UV tepat sesudah bidang Y tanpa padding.
        set_u32(&media, &MF_MT_DEFAULT_STRIDE, dims.stride)?;
        set_u32(&media, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        // Metadata warna cocok dengan konversi BT.709 limited-range.
        set_u32(
            &media,
            &MF_MT_YUV_MATRIX,
            MFVideoTransferMatrix_BT709.0 as u32,
        )?;
        set_u32(
            &media,
            &MF_MT_VIDEO_PRIMARIES,
            MFVideoPrimaries_BT709.0 as u32,
        )?;
        set_u32(
            &media,
            &MF_MT_TRANSFER_FUNCTION,
            MFVideoTransFunc_709.0 as u32,
        )?;
        set_u32(
            &media,
            &MF_MT_VIDEO_NOMINAL_RANGE,
            MFNominalRange_16_235.0 as u32,
        )?;
    }
    Ok(media)
}

fn media_type_audio(bitrate_bps: u32, output: bool) -> Result<IMFMediaType, String> {
    // SAFETY: COM/Media Foundation di thread ini; interface dimiliki lokal dan dilepas (Drop/Release) pada jalur yang sama, pointer buffer valid selama pemanggilan sinkron.
    // S148: hanya MFCreateMediaType yang unsafe; set_*
    // adalah pembungkus aman dengan HRESULT terperiksa.
    let media = unsafe { MFCreateMediaType() }.map_err(|error| {
        mf_error(
            tr(
                "Media type audio gagal dibuat",
                "Audio media type could not be created",
            ),
            error,
        )
    })?;
    set_guid(&media, &MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
    set_guid(
        &media,
        &MF_MT_SUBTYPE,
        if output {
            &MFAudioFormat_AAC
        } else {
            &MFAudioFormat_PCM
        },
    )?;
    set_u32(&media, &MF_MT_AUDIO_NUM_CHANNELS, 2)?;
    set_u32(&media, &MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
    set_u32(&media, &MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
    // Mask stereo standar: front-left | front-right.
    set_u32(&media, &MF_MT_AUDIO_CHANNEL_MASK, 0x3)?;
    set_u32(&media, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
    if output {
        // Bitrate sudah disnap ke nilai yang diterima encoder AAC
        // Microsoft (96/128/160/192 kbit/s) oleh normalisasi.
        set_u32(&media, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bitrate_bps / 8)?;
        // Payload raw AAC (tanpa header ADTS) untuk kontainer MP4.
        set_u32(&media, &MF_MT_AAC_PAYLOAD_TYPE, 0)?;
    } else {
        set_u32(&media, &MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
        set_u32(&media, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * 4)?;
    }
    Ok(media)
}

/// One MF sample from packed bytes, reusing a ring-pool slot
/// (S0301/S0302). Every HRESULT is checked, including
/// `WriteSample`; the buffer is always unlocked even when
/// `SetCurrentLength` fails. A slot whose buffer is too small
/// for this sample is recreated at the larger capacity, so the
/// pool converges to the largest (video) sample size.
fn write_sample(
    pool: &mut SamplePool,
    writer: &IMFSinkWriter,
    stream: u32,
    bytes: &[u8],
    timestamp_hns: i64,
    duration_hns: i64,
) -> Result<(), String> {
    if bytes.is_empty() || duration_hns <= 0 {
        return Err(tr_format(
            "Sample tidak valid: {} byte, durasi {}",
            "Invalid sample: {} bytes, duration {}",
            &[&bytes.len().to_string(), &duration_hns.to_string()],
        ));
    }
    // Reject instead of truncating above 4 GiB (S0171).
    let byte_len = sample_len_u32(bytes.len()).ok_or_else(|| {
        tr_format(
            "Sample terlalu besar: {} byte",
            "Sample is too large: {} bytes",
            &[&bytes.len().to_string()],
        )
    })?;
    let slot_index = sample_pool_slot(pool.sequence);
    pool.sequence = pool.sequence.wrapping_add(1);
    if pool.slots.len() <= slot_index {
        pool.slots.resize_with(slot_index + 1, || None);
    }
    // SAFETY: COM/Media Foundation on this thread; the pooled
    // interfaces are owned by the writer state, the locked buffer
    // pointer is only used between Lock and Unlock, and the copy
    // length was checked against the buffer capacity.
    // SAFETY: see the invariant directly above.
    unsafe {
        let needs_create = pool.slots[slot_index]
            .as_ref()
            .is_none_or(|pooled| pooled.capacity < byte_len);
        if needs_create {
            let buffer = MFCreateMemoryBuffer(byte_len).map_err(|error| {
                mf_error(
                    tr(
                        "Buffer sample gagal dibuat",
                        "Sample buffer could not be created",
                    ),
                    error,
                )
            })?;
            let sample = MFCreateSample().map_err(|error| {
                mf_error(
                    tr("Sample MF gagal dibuat", "MF sample could not be created"),
                    error,
                )
            })?;
            pool.slots[slot_index] = Some(PooledSample {
                sample,
                buffer,
                capacity: byte_len,
            });
        }
        let pooled = pool.slots[slot_index].as_ref().ok_or_else(|| {
            tr("Slot pool sample kosong", "Sample pool slot is empty").to_string()
        })?;
        let mut pointer = std::ptr::null_mut();
        let mut max_length = 0u32;
        let mut current_length = 0u32;
        pooled
            .buffer
            .Lock(
                &mut pointer,
                Some(&mut max_length),
                Some(&mut current_length),
            )
            .map_err(|error| {
                mf_error(
                    tr(
                        "Buffer sample gagal dikunci",
                        "Sample buffer could not be locked",
                    ),
                    error,
                )
            })?;
        if pointer.is_null() || max_length < byte_len {
            let _ = pooled.buffer.Unlock();
            return Err(tr(
                "Buffer sample MF terlalu kecil",
                "MF sample buffer is too small",
            )
            .to_string());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, bytes.len());
        let length_result = pooled.buffer.SetCurrentLength(byte_len);
        let unlock_result = pooled.buffer.Unlock();
        length_result
            .map_err(|error| mf_error(tr("Panjang sample gagal", "Sample length failed"), error))?;
        unlock_result.map_err(|error| {
            mf_error(
                tr(
                    "Buffer sample gagal dibuka",
                    "Sample buffer could not be unlocked",
                ),
                error,
            )
        })?;
        // Reused sample: drop the previous buffer reference, then
        // attach this slot's buffer at the new length.
        pooled.sample.RemoveAllBuffers().map_err(|error| {
            mf_error(
                tr(
                    "Buffer lama gagal dilepas dari sample",
                    "Old buffer could not be removed from sample",
                ),
                error,
            )
        })?;
        pooled.sample.AddBuffer(&pooled.buffer).map_err(|error| {
            mf_error(
                tr(
                    "Buffer gagal ditambah ke sample",
                    "Buffer could not be added to sample",
                ),
                error,
            )
        })?;
        pooled
            .sample
            .SetSampleTime(timestamp_hns)
            .map_err(|error| {
                mf_error(
                    tr("Timestamp sample gagal", "Sample timestamp failed"),
                    error,
                )
            })?;
        pooled
            .sample
            .SetSampleDuration(duration_hns)
            .map_err(|error| {
                mf_error(tr("Durasi sample gagal", "Sample duration failed"), error)
            })?;
        writer
            .WriteSample(stream, &pooled.sample)
            .map_err(|error| mf_error(tr("WriteSample ditolak", "WriteSample was rejected"), error))
    }
}

/// Validasi buka-ulang MP4 lewat MF Source Reader: durasi presentasi > 0,
/// ada stream video H.264 berdimensi genap valid, stream audio (bila ada)
/// terbaca, dan frame video pertama benar-benar ter-decode menjadi NV12.
/// Decode memakai jalur software (hardware transform dimatikan) agar
/// validasi deterministik di iGPU lama.
pub fn validate_mp4(path: &Path) -> Result<Mp4Validation, Mp4ValidationError> {
    let file_bytes = std::fs::metadata(path)
        .map_err(|error| {
            Mp4ValidationError::new(
                tr("validasi MP4", "MP4 validation"),
                tr_format(
                    "file tidak terbaca: {}",
                    "file could not be read: {}",
                    &[&error.to_string()],
                ),
            )
        })?
        .len();
    if file_bytes == 0 {
        return Err(Mp4ValidationError::new(
            tr("validasi MP4", "MP4 validation"),
            tr("file MP4 kosong (0 byte)", "MP4 file is empty (0 byte)"),
        ));
    }
    let _com = ComGuard::acquire().map_err(|message| {
        Mp4ValidationError::new(tr("validasi MP4", "MP4 validation"), message)
    })?;
    let _mf = MfGuard::acquire().map_err(|message| {
        Mp4ValidationError::new(tr("validasi MP4", "MP4 validation"), message)
    })?;
    // SAFETY: COM/Media Foundation di thread ini; interface dimiliki lokal dan dilepas (Drop/Release) pada jalur yang sama, pointer buffer valid selama pemanggilan sinkron.
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 2).map_err(|error| {
            validation_error(
                tr(
                    "atribut source reader gagal",
                    "source reader attributes failed",
                ),
                error,
            )
        })?;
        let attributes = attributes.ok_or_else(|| {
            Mp4ValidationError::new(
                tr("validasi MP4", "MP4 validation"),
                tr(
                    "atribut source reader kosong",
                    "source reader attributes were empty",
                ),
            )
        })?;
        let _ = attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
        let _ = attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0);
        let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
        let reader =
            MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), &attributes).map_err(|error| {
                validation_error(
                    tr("MP4 gagal dibuka ulang", "MP4 could not be reopened"),
                    error,
                )
            })?;

        // Durasi presentasi.
        let duration_hns: i64;
        match reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
        {
            Ok(mut value) => {
                let variant = &value.Anonymous.Anonymous;
                duration_hns = if variant.vt == VT_UI8 {
                    variant.Anonymous.uhVal.min(i64::MAX as u64) as i64
                } else if variant.vt == VT_I8 {
                    variant.Anonymous.hVal
                } else {
                    0
                };
                let _ = PropVariantClear(&mut value as *mut PROPVARIANT);
            }
            Err(error) => {
                return Err(validation_error(
                    tr("durasi MP4 tidak terbaca", "MP4 duration could not be read"),
                    error,
                ));
            }
        }
        if duration_hns <= 0 {
            return Err(Mp4ValidationError::new(
                tr("validasi MP4", "MP4 validation"),
                tr_format(
                    "durasi MP4 tidak valid: {} (100 ns)",
                    "invalid MP4 duration: {} (100 ns)",
                    &[&duration_hns.to_string()],
                ),
            ));
        }

        // Inventaris stream native.
        let mut video: Option<(u32, u32, u32)> = None; // (index, width, height)
        let mut audio: Option<(u32, u32)> = None; // (sample rate, channels)
        for index in 0..64u32 {
            let media = match reader.GetNativeMediaType(index, 0) {
                Ok(media) => media,
                Err(error) => {
                    if index == 0 {
                        return Err(validation_error(
                            tr("stream MP4 tidak terbaca", "MP4 stream could not be read"),
                            error,
                        ));
                    }
                    break;
                }
            };
            let major = media.GetGUID(&MF_MT_MAJOR_TYPE).map_err(|error| {
                validation_error(
                    tr(
                        "tipe stream MP4 tidak terbaca",
                        "MP4 stream type could not be read",
                    ),
                    error,
                )
            })?;
            let subtype = media.GetGUID(&MF_MT_SUBTYPE).map_err(|error| {
                validation_error(
                    tr(
                        "subtipe stream MP4 tidak terbaca",
                        "MP4 stream subtype could not be read",
                    ),
                    error,
                )
            })?;
            if major == MFMediaType_Video {
                if subtype != MFVideoFormat_H264 {
                    return Err(Mp4ValidationError::new(
                        tr("validasi MP4", "MP4 validation"),
                        tr("stream video bukan H.264", "video stream is not H.264"),
                    ));
                }
                let size = media.GetUINT64(&MF_MT_FRAME_SIZE).map_err(|error| {
                    validation_error(
                        tr(
                            "ukuran frame MP4 tidak terbaca",
                            "MP4 frame size could not be read",
                        ),
                        error,
                    )
                })?;
                let width = (size >> 32) as u32;
                let height = (size & 0xFFFF_FFFF) as u32;
                if normalize_encoder_dimensions(width, height)
                    .is_none_or(|dims| dims.width != width || dims.height != height)
                {
                    return Err(Mp4ValidationError::new(
                        tr("validasi MP4", "MP4 validation"),
                        tr_format(
                            "dimensi video tidak valid/genap: {}x{}",
                            "invalid/even video dimensions: {}x{}",
                            &[&width.to_string(), &height.to_string()],
                        ),
                    ));
                }
                // Audit rc6: catat profil H.264 + frame rate nyata dari
                // file (Main=77, Baseline=66, High=100 bila atribut ada).
                // Tidak menggagalkan validasi: encoder hardware sah bisa
                // menulis profil lain yang tetap dapat diputar.
                let profile = media.GetUINT32(&MF_MT_MPEG2_PROFILE).ok();
                let frame_rate = media.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0);
                crate::logging::log(&format!(
                    "mp4-validate path={} profile={profile:?} frame_rate={}/{} {}x{}",
                    path.display(),
                    frame_rate >> 32,
                    frame_rate & 0xFFFF_FFFF,
                    width,
                    height
                ));
                video = Some((index, width, height));
            } else if major == MFMediaType_Audio {
                let rate = media
                    .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
                    .unwrap_or(0);
                let channels = media.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(0);
                audio = Some((rate, channels));
            }
        }
        let Some((video_index, width, height)) = video else {
            return Err(Mp4ValidationError::new(
                tr("validasi MP4", "MP4 validation"),
                tr("tidak ada stream video H.264", "no H.264 video stream"),
            ));
        };

        // Decode frame pertama sebagai NV12.
        reader
            .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
            .map_err(|error| {
                validation_error(
                    tr(
                        "pemilihan stream validasi gagal",
                        "validation stream selection failed",
                    ),
                    error,
                )
            })?;
        reader
            .SetStreamSelection(video_index, true)
            .map_err(|error| {
                validation_error(
                    tr(
                        "stream video validasi gagal dipilih",
                        "validation video stream could not be selected",
                    ),
                    error,
                )
            })?;
        let decode_type = MFCreateMediaType().map_err(|error| {
            validation_error(
                tr("media type decode gagal", "decode media type failed"),
                error,
            )
        })?;
        let _ = decode_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
        let _ = decode_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12);
        let _ = decode_type.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64);
        let _ = decode_type.SetUINT32(&MF_MT_DEFAULT_STRIDE, width);
        let _ = decode_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32);
        reader
            .SetCurrentMediaType(video_index, None, &decode_type)
            .map_err(|error| {
                validation_error(
                    tr(
                        "decoder NV12 validasi ditolak",
                        "validation NV12 decoder was rejected",
                    ),
                    error,
                )
            })?;

        let mut first_frame: Option<(i64, u32)> = None;
        for _ in 0..240 {
            let mut actual_stream = 0u32;
            let mut flags = 0u32;
            let mut timestamp: i64 = 0;
            let mut sample: Option<IMFSample> = None;
            reader
                .ReadSample(
                    video_index,
                    0,
                    Some(&mut actual_stream),
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )
                .map_err(|error| {
                    validation_error(
                        tr(
                            "frame pertama gagal dibaca",
                            "first frame could not be read",
                        ),
                        error,
                    )
                })?;
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                return Err(Mp4ValidationError::new(
                    tr("validasi MP4", "MP4 validation"),
                    format!("source reader melaporkan error (flags 0x{flags:08X})"),
                ));
            }
            if let Some(sample) = sample {
                let bytes = sample.GetTotalLength().map_err(|error| {
                    validation_error(
                        tr(
                            "panjang frame pertama tidak terbaca",
                            "first frame length could not be read",
                        ),
                        error,
                    )
                })?;
                if bytes == 0 {
                    return Err(Mp4ValidationError::new(
                        tr("validasi MP4", "MP4 validation"),
                        tr(
                            "frame pertama ter-decode tetapi kosong",
                            "first frame decoded but was empty",
                        ),
                    ));
                }
                first_frame = Some((timestamp, bytes));
                break;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
            // STREAMTICK / belum ada sample: coba lagi terbatas.
        }
        let Some((first_frame_timestamp_hns, first_frame_bytes)) = first_frame else {
            return Err(Mp4ValidationError::new(
                tr("validasi MP4", "MP4 validation"),
                tr(
                    "frame video pertama tidak ter-decode sebelum akhir stream",
                    "first video frame did not decode before end of stream",
                ),
            ));
        };

        Ok(Mp4Validation {
            path: path.to_path_buf(),
            file_bytes,
            duration_hns,
            video_width: width,
            video_height: height,
            has_audio: audio.is_some(),
            audio_sample_rate: audio.map(|(rate, _)| rate),
            audio_channels: audio.map(|(_, channels)| channels),
            first_frame_timestamp_hns,
            first_frame_bytes,
        })
    }
}

/// Laporan satu skenario encode-test.
#[derive(Debug, Clone)]
pub struct EncodeTestReport {
    pub scenario: EncodeTestScenario,
    pub report: Mp4FinalizeReport,
}

/// Menjalankan satu skenario encode-test sintetis 3 detik (640x360, 30 fps,
/// 90 frame gradien bergerak; skenario audio menambah sine 440 Hz 48 kHz
/// stereo) lewat pipeline `Mp4Writer` yang sama dengan rekaman asli,
/// termasuk probe hardware/fallback dan validasi Source Reader.
pub fn run_encode_test(
    path: &Path,
    scenario: EncodeTestScenario,
) -> Result<EncodeTestReport, String> {
    let result = run_encode_test_inner(path, scenario);
    if result.is_err() {
        // RC7 1.4: inisialisasi/encode gagal tidak meninggalkan
        // output 0 byte; output berisi dipertahankan untuk diagnosis.
        let _ = super::remove_file_if_empty(path);
    }
    result
}

fn run_encode_test_inner(
    path: &Path,
    scenario: EncodeTestScenario,
) -> Result<EncodeTestReport, String> {
    let (width, height) = match scenario {
        EncodeTestScenario::VideoAudio1366 => (1366, 768),
        _ => (640, 360),
    };
    const FPS: u32 = 30;
    const FRAMES: i64 = 90; // 3 detik
    let audio_bitrate = match scenario {
        EncodeTestScenario::VideoOnly => None,
        _ => Some(128_000),
    };
    let bitrate = super::estimate_bitrate_bps(width, height, FPS, 5_600_000.0);
    let writer = Mp4Writer::new(path, width, height, FPS, bitrate, audio_bitrate)?;
    let mut nv12 = vec![128u8; (width * height * 3 / 2) as usize];
    let mut pcm = vec![0u8; (48_000 / FPS * 4) as usize];
    for frame in 0..FRAMES {
        for y in 0..height as usize {
            for x in 0..width as usize {
                nv12[y * width as usize + x] = if scenario == EncodeTestScenario::VideoAudio1366 {
                    // Belah vertikal tajam: diagonal stride akan
                    // menggeser batas tiap baris (uji piksel CI).
                    if x < width as usize / 2 { 235 } else { 16 }
                } else {
                    (16 + ((x + y + frame as usize * 4) % 220)) as u8
                };
            }
        }
        let timestamp = video_timestamp_for_slot(frame as u64, FPS);
        writer.write_video_nv12(&nv12, timestamp)?;
        if scenario != EncodeTestScenario::VideoOnly {
            let samples_per_frame = (48_000 / FPS) as usize;
            for i in 0..samples_per_frame {
                let t = (frame as usize * samples_per_frame + i) as f64 / 48_000.0;
                let value = (t * 440.0 * std::f64::consts::TAU).sin() * 0.25;
                let sample = (value * 32_767.0) as i16;
                pcm[i * 4..i * 4 + 2].copy_from_slice(&sample.to_le_bytes());
                pcm[i * 4 + 2..i * 4 + 4].copy_from_slice(&sample.to_le_bytes());
            }
            writer.write_audio_pcm16(&pcm, timestamp)?;
        }
    }
    let report = writer
        .finalize_validated()
        .map_err(|error| error.to_string())?;
    let validation = &report.validation;
    let expected_audio = scenario != EncodeTestScenario::VideoOnly;
    if validation.has_audio != expected_audio {
        return Err(tr_format(
            "Encode test {}: has_audio={} tidak sesuai skenario",
            "Encode test {}: has_audio={} does not match the scenario",
            &[scenario.name(), &validation.has_audio.to_string()],
        ));
    }
    if !(29_000_000..=32_000_000).contains(&validation.duration_hns) {
        return Err(tr_format(
            "Encode test {}: durasi {} detik, perlu sekitar 3 detik",
            "Encode test {}: duration {} seconds, expected about 3 seconds",
            &[
                scenario.name(),
                &format!("{:.3}", validation.duration_seconds()),
            ],
        ));
    }
    Ok(EncodeTestReport { scenario, report })
}

/// Menjalankan permintaan CLI encode-test (satu atau dua skenario).
/// Pemanggil app/main cukup meneruskan hasil `parse_encode_test_args`.
pub fn run_encode_test_request(
    request: &EncodeTestRequest,
) -> Result<Vec<EncodeTestReport>, String> {
    let mut reports = Vec::new();
    for (scenario, path) in request.jobs() {
        reports.push(run_encode_test(&path, scenario)?);
    }
    Ok(reports)
}
