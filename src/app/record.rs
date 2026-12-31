//! SAFETY convention (RC8): blok `unsafe` di berkas ini hanya
//! memanggil Win32 (event, timer, toolbar GDI) dengan handle
//! milik proses ini; state bersama lewat Arc atomik; objek GDI
//! paint dibuat dan dihapus dalam paint yang sama.

use super::windows::{
    ActionCopy, HubIcon, action_dialog, action_dialog_with_copy, apply_design, capture_gdi_cursor,
    centered_column, clear_zoom_markers, copy_text_to_clipboard, dpi_scale, dpi_scale_for,
    hub_button_state, last_save_dir_or, list_monitors, load_ui_prefs, move_file_with_fallback,
    read_zoom_markers, run_countdown, save_as_dialog, scaled, segoe_font, spawn_mode,
    spawn_mode_args_list, system_prefers_dark, toast, tr, ui_language, unix_ms_now,
    virtual_screen_rect, warning_color,
};
use crate::audio::windows::WasapiCapture;
use crate::audio::{
    MicAgc, SourceSettings, StereoSampleQueue, canonical_audio_timestamp_hns, f32_slice_to_i16,
    mix_system_and_microphone,
};
use crate::capture::windows::{VideoCaptureSession, windows_build_number};
use crate::capture::{FramePacer, RecordingPreset, supports_exclude_from_capture};
use crate::config::{Config, default_config_path};
use crate::encode::windows::{Mp4Writer, validate_mp4};
use crate::encode::{
    DropCounterGate, Mp4FinalizeReport, Mp4ValidationError, Nv12FrameCache, PartialFileAction,
    classify_partial_file, drop_badge_visible, format_record_timer, remove_empty_review_files,
    remove_file_if_empty, scale_bgra_sharp_into,
};
use crate::geometry::Rect;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

#[derive(Default)]
struct RecordState {
    stop: AtomicBool,
    discard: AtomicBool,
    paused: AtomicBool,
    /// RC10 S093: total jeda satu sumber kebenaran untuk
    /// capture, audio, dan timer toolbar (dulu tiap thread
    /// menghitung sendiri dan toolbar tidak mengurangi jeda).
    paused_total_ms: AtomicU64,
    /// Tick QPC saat jeda dimulai (0 = tidak jeda). QPC kebal
    /// lompatan jam dinding/NTP (RC11).
    pause_started_qpc: AtomicU64,
    system_audio: AtomicBool,
    microphone: AtomicBool,
    frames: AtomicU64,
    /// Counter drop bergate: baru menghitung setelah encoder siap dan
    /// frame pertama tertulis (akar "drop 231" rc6 T6).
    dropped: Mutex<DropCounterGate>,
    encoder_ready: AtomicBool,
    encoder_failed: AtomicBool,
    first_frame_written: AtomicBool,
    /// Set when the countdown ends and recording actually starts; capture,
    /// audio, and the toolbar timer all share this instant as t=0.
    gate_open: Mutex<Option<Instant>>,
    /// RC9: titik nol PTS dari QueryPerformanceCounter (jam
    /// monotonik resolusi tinggi Windows). Timestamp frame
    /// selalu waktu nyata sejak gate/frame pertama, bukan
    /// hitungan frame x durasi tetap — akar slow-mo bila FPS
    /// nyata di bawah target.
    gate_qpc: Mutex<Option<i64>>,
    gate_unix_ms: AtomicU64,
    mic_peak: AtomicU32,
    system_peak: AtomicU32,
    init_error: Mutex<Option<String>>,
    /// Peringatan mikrofon kosong/akses ditolak (RC8 1.2),
    /// ditampilkan di Review sesudah Stop.
    mic_warning: Mutex<Option<String>>,
    /// S065: badge toolbar saat mic aktif tetapi sinyal kosong
    /// >2 detik, terlihat SAAT merekam (bukan hanya Review).
    mic_silent: AtomicBool,
    /// Microphone could not be opened (or died with no
    /// fallback): toolbar must not show Mic ON (S0534).
    mic_failed: AtomicBool,
    system_failed: AtomicBool,
    /// Peringatan capture fatal (ACCESS_LOST gagal reopen):
    /// rekaman berhenti aman + finalize, pesan tampil di Review.
    capture_warning: Mutex<Option<String>>,
}

/// Frekuensi QPC (tick/detik), dibaca sekali.
fn qpc_frequency() -> i64 {
    static FREQUENCY: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let mut frequency: i64 = 0;
        // SAFETY: pointer lokal valid selama pemanggilan.
        let ok = unsafe {
            windows::Win32::System::Performance::QueryPerformanceFrequency(&mut frequency)
        };
        if ok.is_ok() && frequency > 0 {
            frequency
        } else {
            10_000_000
        }
    })
}

fn qpc_now() -> i64 {
    let mut counter: i64 = 0;
    // SAFETY: pointer lokal valid selama pemanggilan.
    let _ = unsafe { windows::Win32::System::Performance::QueryPerformanceCounter(&mut counter) };
    counter
}

fn qpc_ticks_to_ms(ticks: u64) -> u64 {
    (ticks as u128 * 1_000 / qpc_frequency().max(1) as u128) as u64
}

impl RecordState {
    fn wait_for_gate(&self) -> bool {
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return false;
            }
            if self
                .gate_open
                .lock()
                .map(|gate| gate.is_some())
                .unwrap_or(false)
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn note_drops(&self, count: u64) {
        if let Ok(mut gate) = self.dropped.lock() {
            gate.note_drops(count);
        }
    }

    fn dropped_count(&self) -> u64 {
        self.dropped.lock().map(|gate| gate.dropped()).unwrap_or(0)
    }

    /// Encoder + frame pertama siap: reset counter drop pasca-init.
    fn arm_drop_counter(&self) {
        if let Ok(mut gate) = self.dropped.lock() {
            gate.arm_after_first_frame();
        }
        crate::logging::log("record: encoder dan frame pertama siap, counter drop di-reset ke 0");
    }

    fn toggle_pause(&self) {
        // RC11: pause_started memakai QPC, bukan unix_ms_now,
        // agar lompatan jam NTP tidak menggeser timer/PTS.
        let now = qpc_now().max(0) as u64;
        if self.paused.load(Ordering::Relaxed) {
            let started = self.pause_started_qpc.swap(0, Ordering::Relaxed);
            if started > 0 {
                self.paused_total_ms.fetch_add(
                    qpc_ticks_to_ms(now.saturating_sub(started)),
                    Ordering::Relaxed,
                );
            }
            self.paused.store(false, Ordering::Relaxed);
        } else {
            self.pause_started_qpc.store(now, Ordering::Relaxed);
            self.paused.store(true, Ordering::Relaxed);
        }
    }

    fn paused_total(&self) -> Duration {
        let mut total = self.paused_total_ms.load(Ordering::Relaxed);
        let started = self.pause_started_qpc.load(Ordering::Relaxed);
        if started > 0 {
            let now = qpc_now().max(0) as u64;
            total += qpc_ticks_to_ms(now.saturating_sub(started));
        }
        Duration::from_millis(total)
    }

    fn active_elapsed(&self) -> Duration {
        let paused_total = self.paused_total();
        // PTS real-time QPC sejak gate dibuka; Instant hanya
        // fallback bila QPC tidak tersedia.
        if let Ok(gate) = self.gate_qpc.lock()
            && let Some(started) = *gate
        {
            let ticks = qpc_now().saturating_sub(started).max(0) as u128;
            let elapsed = Duration::from_nanos(
                (ticks * 1_000_000_000 / qpc_frequency().max(1) as u128) as u64,
            );
            return elapsed.saturating_sub(paused_total);
        }
        self.gate_open
            .lock()
            .ok()
            .and_then(|gate| *gate)
            .map(|started| started.elapsed().saturating_sub(paused_total))
            .unwrap_or_default()
    }
}

enum Packet {
    /// NV12 frame shared with the idle cache: resending an idle frame
    /// is an `Arc` clone, never a frame copy or reconversion.
    Video {
        nv12: Arc<Vec<u8>>,
        timestamp_hns: i64,
    },
    Audio {
        pcm: Vec<u8>,
        timestamp_hns: i64,
    },
}

/// Encoder thread outcome: a validated report, a finalisation/
/// validation failure (stage + HRESULT for the dialog, `.partial`
/// file kept), or an earlier setup/write failure.
enum EncodeFailure {
    Validation(Mp4ValidationError),
    Message(String),
}

impl std::fmt::Display for EncodeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(error) => write!(f, "{error}"),
            Self::Message(message) => write!(f, "{message}"),
        }
    }
}

/// `--record [x y width height] [--ask-save]`
pub fn run_record(args: &[String]) -> Result<(), String> {
    // SAFETY: objek kernel bernama Local\ milik sesi pengguna; handle ditutup pada jalur yang sama, tanpa berbagi pointer.
    unsafe {
        let event = CreateEventW(None, true, false, w!("Local\\LukeCapture.RecordStop"))
            .map_err(|error| error.to_string())?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Second invocation toggles recording off.
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
            return Ok(());
        }
        let result = run_record_inner(args);
        let _ = CloseHandle(event);
        result
    }
}

fn parse_record_args(args: &[String]) -> (Option<Rect>, bool) {
    let ask_save = args.iter().any(|arg| arg == "--ask-save");
    let numbers: Vec<i64> = args
        .iter()
        .filter_map(|arg| arg.parse::<i64>().ok())
        .collect();
    let rect = if numbers.len() >= 4 && numbers[2] >= 2 && numbers[3] >= 2 {
        Some(Rect::new(
            numbers[0] as i32,
            numbers[1] as i32,
            numbers[2] as u32,
            numbers[3] as u32,
        ))
    } else {
        None
    };
    (rect, ask_save)
}

fn run_record_inner(args: &[String]) -> Result<(), String> {
    let config = Config::load(&default_config_path()).unwrap_or_default();
    recover_partial_files(&config);
    clear_zoom_markers();
    let (requested_rect, ask_save_arg) = parse_record_args(args);
    let rect = match requested_rect {
        Some(rect) => rect,
        None => virtual_screen_rect()?,
    };
    let preset = RecordingPreset::parse(&config.recording.preset).unwrap_or(RecordingPreset::Hemat);
    // RC7 Tahap 2: FPS efektif disaring profil perangkat (layar
    // 60 Hz tidak merekam 120 FPS; laptop lama tetap boleh 60).
    let profile = crate::device_profile::DeviceProfile::detect();
    let effective_fps = profile.effective_fps(config.recording.fps);
    if effective_fps != config.recording.fps {
        crate::logging::log(&format!(
            "record: fps config {} di-snap ke {effective_fps} untuk perangkat ini ({})",
            config.recording.fps,
            profile.summary_line()
        ));
    }
    let resolved = preset.resolve(rect.width, rect.height, Some(effective_fps));
    let output_dir = config.resolved_output_directory();
    std::fs::create_dir_all(&output_dir).map_err(|error| error.to_string())?;
    // RC7 Tahap 2 (3.2): rekaman ditulis ke temp Review dulu, TIDAK
    // langsung permanen di folder hasil. Folder hasil hanya menerima
    // file sesudah pengguna menekan Simpan/Simpan Sebagai di Review.
    let review_dir = crate::paths::review_temp_dir();
    std::fs::create_dir_all(&review_dir).map_err(|error| error.to_string())?;
    let _ = remove_empty_review_files(&review_dir);
    let stamp = crate::utils::timestamp_stem("%Y-%m-%d_%H-%M-%S");
    let partial = review_dir.join(format!("recording-{stamp}.partial.mp4"));
    let final_path = output_dir.join(format!("recording-{stamp}.mp4"));
    let ask_save = ask_save_arg || load_ui_prefs().ask_save_location;

    let state = Arc::new(RecordState::default());
    state
        .system_audio
        .store(config.recording.system_audio, Ordering::Relaxed);
    state
        .microphone
        .store(config.recording.microphone, Ordering::Relaxed);

    // Capture, encoder, and WASAPI threads initialise immediately and wait
    // at the gate, so initialisation overlaps the countdown overlay.
    let (sender, receiver) = mpsc::sync_channel::<Packet>(4);
    let encoder_partial = partial.clone();
    let encoder_state = state.clone();
    let encoder = std::thread::spawn(move || -> Result<Mp4FinalizeReport, EncodeFailure> {
        let writer = match Mp4Writer::new(
            &encoder_partial,
            resolved.width,
            resolved.height,
            resolved.fps,
            resolved.video_bitrate_bps,
            Some(resolved.audio_bitrate_bps),
        ) {
            Ok(writer) => writer,
            Err(error) => {
                encoder_state.encoder_failed.store(true, Ordering::Relaxed);
                if let Ok(mut slot) = encoder_state.init_error.lock()
                    && slot.is_none()
                {
                    *slot = Some(format!(
                        "{}: {error}",
                        tr(
                            "Encoder MP4 gagal diinisialisasi",
                            "MP4 encoder failed to initialise"
                        )
                    ));
                }
                return Err(EncodeFailure::Message(error));
            }
        };
        // Gate rekam baru dibuka setelah writer benar-benar siap, agar
        // init MF/probe hardware di i3 lama tidak terhitung drop.
        encoder_state.encoder_ready.store(true, Ordering::Relaxed);
        let mut write_error: Option<String> = None;
        while let Ok(packet) = receiver.recv() {
            let is_video = matches!(packet, Packet::Video { .. });
            let result = match packet {
                Packet::Video {
                    nv12,
                    timestamp_hns,
                } => writer.write_video_nv12_arc(nv12, timestamp_hns),
                Packet::Audio { pcm, timestamp_hns } => {
                    writer.write_audio_pcm16(&pcm, timestamp_hns)
                }
            };
            match result {
                Ok(()) => {
                    if is_video
                        && writer.first_video_written()
                        && !encoder_state
                            .first_frame_written
                            .swap(true, Ordering::Relaxed)
                    {
                        // Tepat setelah encoder + frame pertama siap:
                        // artefak init tidak lagi mencemari counter.
                        encoder_state.arm_drop_counter();
                    }
                }
                Err(error) => {
                    write_error = Some(error);
                    break;
                }
            }
        }
        if let Some(error) = write_error {
            // T1: drop eksplisit memicu finalize best-effort Mp4Writer;
            // file parsial dipertahankan, tidak dihapus diam-diam.
            drop(writer);
            return Err(EncodeFailure::Message(format!(
                "{error}\nFile parsial dipertahankan dan dicoba difinalisasi: {}",
                encoder_partial.display()
            )));
        }
        // Finalize always reopens and validates the MP4; the report (or
        // the staged validation error) drives the result dialog.
        writer
            .finalize_validated()
            .map_err(EncodeFailure::Validation)
    });

    let capture_state = state.clone();
    let capture_sender = sender.clone();
    // RC8 2.2: kursor rekaman memakai toggle rekaman sendiri
    // (default ON), bukan lagi include_cursor screenshot yang
    // default-nya OFF (penyebab kursor hilang di rekaman).
    let include_cursor = config.recording.show_cursor;
    let capture = std::thread::spawn(move || -> Result<(), String> {
        let (mut session, _backend) =
            match VideoCaptureSession::open(rect, include_cursor, capture_gdi_cursor) {
                Ok(opened) => opened,
                Err(error) => {
                    if let Ok(mut slot) = capture_state.init_error.lock() {
                        *slot = Some(error.clone());
                    }
                    return Err(error);
                }
            };
        // RC5 pipeline: exact slot pacing (FramePacer), BGRA straight
        // from capture into a reused buffer, one NV12 conversion per
        // new frame (Nv12FrameCache), idle slots resend the cached Arc.
        let mut pacer = FramePacer::new(resolved.fps);
        let mut cache = Nv12FrameCache::new();
        let mut bgra: Vec<u8> = Vec::new();
        let mut scaled_bgra: Vec<u8> = Vec::new();
        // Pemanasan frame pertama SEBELUM gate dibuka (selama countdown):
        // sesi WGC/DXGI/GDI dan cache NV12 sudah siap saat t=0, sehingga
        // stall frame pertama tidak berubah menjadi ratusan skipped slot
        // ("drop 231" rc6). Frame pemanasan tidak dikirim; slot idle
        // pertama memakai ulang cache ini.
        match session.next_frame_bgra_into(&mut bgra) {
            Ok(Some(info)) => {
                let _ = convert_capture_frame(
                    &mut cache,
                    &bgra,
                    &mut scaled_bgra,
                    info.width,
                    info.height,
                    info.stride,
                    resolved.width,
                    resolved.height,
                );
            }
            Ok(None) => {}
            Err(error) => {
                crate::logging::log(&format!(
                    "Pemanasan frame capture gagal (dilanjutkan): {error}"
                ));
            }
        }
        if !capture_state.wait_for_gate() {
            return Ok(());
        }
        // Pacing dengan waitable timer presisi, bukan busy-spin/sleep
        // polling kasar. Bila timer gagal dibuat, fallback sleep singkat.
        // SAFETY: objek kernel bernama Local\ milik sesi pengguna; handle ditutup pada jalur yang sama, tanpa berbagi pointer.
        let pace_timer = unsafe { CreateWaitableTimerW(None, false, None).ok() };
        let mut drop_armed_seen = false;
        let mut pause_started: Option<i64> = None; // tick QPC (RC11)
        let mut capture_error_logged = false;
        let mut consecutive_errors: u32 = 0;
        // Epoch PTS: timestamp frame pertama yang benar-benar
        // terkirim menjadi 0, sehingga stall inisialisasi tidak
        // menggeser timeline/durasi hasil.
        let mut epoch_hns: Option<i64> = None;
        // RC11 B07-N2/N6: log berkala fps efektif + skipped +
        // reopen agar burik/patah-patah terdiagnosis dari log.
        let mut last_stats_log = Instant::now();
        let mut frames_at_last_log: u64 = 0;
        let mut active_at_last_log = Duration::ZERO;
        while !capture_state.stop.load(Ordering::Relaxed) {
            if capture_state.paused.load(Ordering::Relaxed) {
                if pause_started.is_none() {
                    pause_started = Some(qpc_now());
                }
                pace_wait(pace_timer, Duration::from_millis(50));
                continue;
            }
            if pause_started.take().is_some() {
                // No catch-up burst after pause: next slot starts now.
                pacer.reset();
            }
            if !drop_armed_seen && capture_state.first_frame_written.load(Ordering::Relaxed) {
                // Frame pertama sudah diterima encoder dan counter drop
                // baru di-reset: reset pacer sekali agar stall inisialisasi
                // sebelum titik ini tidak terhitung ulang sebagai skipped
                // slot pada poll berikutnya.
                drop_armed_seen = true;
                pacer.reset();
            }
            if last_stats_log.elapsed() >= Duration::from_secs(10) {
                let frames_now = capture_state.frames.load(Ordering::Relaxed);
                let active_now = capture_state.active_elapsed();
                let window = active_now.saturating_sub(active_at_last_log).as_secs_f64();
                let fps_efektif = if window > 0.0 {
                    frames_now.saturating_sub(frames_at_last_log) as f64 / window
                } else {
                    0.0
                };
                crate::logging::log(&format!(
                    "record stats fps_efektif={fps_efektif:.1} skipped_slots={} reopen_count={} frames={frames_now}",
                    pacer.skipped_total(),
                    session.reopen_count()
                ));
                last_stats_log = Instant::now();
                frames_at_last_log = frames_now;
                active_at_last_log = active_now;
            }
            let active = capture_state.active_elapsed();
            let active_hns = active.as_nanos() as i64 / 100;
            let Some(decision) = pacer.poll(active_hns) else {
                // Tidur tepat sampai slot berikutnya jatuh tempo.
                let next_slot_hns =
                    pacer.timestamp_for_slot(pacer.slot_at(active_hns).saturating_add(1));
                let wait_hns =
                    (next_slot_hns - active_hns).clamp(10_000, pacer.slot_duration_hns());
                pace_wait(pace_timer, Duration::from_nanos((wait_hns * 100) as u64));
                continue;
            };
            if decision.skipped_slots > 0 {
                capture_state.note_drops(decision.skipped_slots);
            }
            let frame: Option<Arc<Vec<u8>>> = match session.next_frame_bgra_into(&mut bgra) {
                Ok(Some(info)) => {
                    capture_error_logged = false;
                    consecutive_errors = 0;
                    convert_capture_frame(
                        &mut cache,
                        &bgra,
                        &mut scaled_bgra,
                        info.width,
                        info.height,
                        info.stride,
                        resolved.width,
                        resolved.height,
                    )
                }
                // Desktop idle: resend the last converted NV12 frame.
                // Before the first frame there is nothing to send; the
                // next slot retries instead of writing black.
                Ok(None) => cache.reuse_idle(),
                Err(error) => {
                    // ACCESS_LOST sudah dicoba reopen di sesi
                    // capture; error di sini berarti reopen gagal
                    // atau error beruntun. Berhenti aman +
                    // finalize + pesan jelas, bukan freeze frame
                    // selamanya (M1/S052).
                    consecutive_errors += 1;
                    if !capture_error_logged {
                        crate::logging::log(&format!(
                            "Capture frame gagal, memakai frame terakhir: {error}"
                        ));
                        capture_error_logged = true;
                    }
                    capture_state.note_drops(1);
                    // Sentinel ACCESS_LOST ada di kedua varian bahasa pesan
                    // capture; mencocokkan frasa Indonesia saja akan
                    // meleset di mode EN.
                    if error.contains("ACCESS_LOST") || consecutive_errors > 90 {
                        if let Ok(mut slot) = capture_state.capture_warning.lock() {
                            *slot = Some(format!(
                                "{}: {error}",
                                tr(
                                    "Layar berhenti dapat ditangkap (perangkat berubah/layar terkunci); rekaman dihentikan aman dan hasil sampai titik ini dipertahankan",
                                    "Screen capture stopped (device changed/screen locked); recording was stopped safely and the result up to this point was kept",
                                )
                            ));
                        }
                        capture_state.stop.store(true, Ordering::Relaxed);
                        break;
                    }
                    cache.reuse_idle()
                }
            };
            let Some(nv12) = frame else {
                if cache.dimensions().is_none() {
                    // No frame yet: do not burn slot 0, so the first
                    // real frame starts the video timeline at zero.
                    pacer.reset();
                    pace_wait(pace_timer, Duration::from_millis(5));
                }
                continue;
            };
            let epoch = *epoch_hns.get_or_insert(decision.timestamp_hns);
            let packet = Packet::Video {
                nv12,
                timestamp_hns: decision.timestamp_hns - epoch,
            };
            match capture_sender.try_send(packet) {
                Ok(()) => {
                    capture_state.frames.fetch_add(1, Ordering::Relaxed);
                }
                Err(mpsc::TrySendError::Full(_)) => {
                    capture_state.note_drops(1);
                }
                Err(mpsc::TrySendError::Disconnected(_)) => break,
            }
        }
        if let Some(timer) = pace_timer {
            // SAFETY: WASAPI: interface COM dimiliki thread audio ini; buffer perangkat hanya diakses antara GetBuffer/ReleaseBuffer.
            unsafe {
                let _ = CloseHandle(timer);
            }
        }
        let total_frames = capture_state.frames.load(Ordering::Relaxed);
        let total_active = capture_state.active_elapsed().as_secs_f64();
        let fps_efektif = if total_active > 0.0 {
            total_frames as f64 / total_active
        } else {
            0.0
        };
        crate::logging::log(&format!(
            "record capture done fps_efektif={fps_efektif:.1} conversions={} idle_reuses={} skipped_slots={} reopen_count={} dropped_counted={}",
            cache.conversions(),
            cache.reuses(),
            pacer.skipped_total(),
            session.reopen_count(),
            capture_state.dropped_count()
        ));
        Ok(())
    });

    let audio_state = state.clone();
    let audio_sender = sender.clone();
    // Gain slider Pre-Record: sistem 0-150%, mic 0-300% RC9,
    // diterapkan ke PCM WASAPI di mixer sebelum encoder.
    let system_settings = SourceSettings::from_volume_percent(
        config.recording.system_volume_percent,
        config.recording.system_muted,
    );
    let microphone_settings = SourceSettings::from_mic_volume_percent(
        config.recording.microphone_volume_percent,
        config.recording.microphone_muted,
    );
    let microphone_agc_enabled = config.recording.microphone_agc;
    crate::logging::log(&format!(
        "record: volume sistem {}%{} mikrofon {}%{} agc={}",
        config.recording.system_volume_percent,
        if config.recording.system_muted {
            " (mute)"
        } else {
            ""
        },
        config.recording.microphone_volume_percent,
        if config.recording.microphone_muted {
            " (mute)"
        } else {
            ""
        },
        microphone_agc_enabled,
    ));
    let loopback_device_id = config.recording.loopback_device_id.clone();
    let microphone_device_id = config.recording.microphone_device_id.clone();
    let audio = std::thread::spawn(move || {
        // WASAPI opens during the countdown too. Perangkat
        // terpilih dari dropdown Pre-Record (RC8 1.2); kegagalan
        // buka TIDAK lagi ditelan .ok() tanpa jejak: mikrofon
        // yang gagal dibuka menjadi peringatan jelas di Review.
        let system = match WasapiCapture::system_loopback_device(&loopback_device_id) {
            Ok(capture) => Some(capture),
            Err(error) => {
                crate::logging::log(&format!("record: loopback sistem gagal dibuka: {error}"));
                audio_state.system_failed.store(true, Ordering::Relaxed);
                None
            }
        };
        // M6: mic terpilih dicabut/tidak tersedia -> fallback ke
        // mikrofon default Windows + notifikasi, bukan diam
        // tanpa suara mic.
        let mut microphone = match WasapiCapture::microphone_device(&microphone_device_id) {
            Ok(capture) => Some(capture),
            Err(error) => {
                crate::logging::log(&format!("record: mikrofon gagal dibuka: {error}"));
                let fallback = if microphone_device_id.trim().is_empty() {
                    None
                } else {
                    match WasapiCapture::microphone_device("") {
                        Ok(capture) => {
                            crate::logging::log(
                                "record: memakai mikrofon default Windows sebagai fallback",
                            );
                            if audio_state.microphone.load(Ordering::Relaxed)
                                && let Ok(mut slot) = audio_state.mic_warning.lock()
                                && slot.is_none()
                            {
                                *slot = Some(
                                    tr(
                                        "Mikrofon terpilih tidak tersedia (mungkin dicabut); memakai mikrofon default Windows",
                                        "The selected microphone is unavailable (possibly unplugged); using the Windows default microphone",
                                    )
                                    .to_string(),
                                );
                            }
                            Some(capture)
                        }
                        Err(fallback_error) => {
                            crate::logging::log(&format!(
                                "record: fallback mikrofon default juga gagal: {fallback_error}"
                            ));
                            None
                        }
                    }
                };
                if fallback.is_none() {
                    audio_state.mic_failed.store(true, Ordering::Relaxed);
                }
                if fallback.is_none()
                    && audio_state.microphone.load(Ordering::Relaxed)
                    && let Ok(mut slot) = audio_state.mic_warning.lock()
                    && slot.is_none()
                {
                    *slot = Some(format!(
                        "{}: {error}",
                        tr(
                            "Mikrofon tidak dapat dibuka (akses ditolak atau perangkat tidak tersedia); rekaman tidak berisi suara mikrofon",
                            "The microphone could not be opened (access denied or device unavailable); the recording has no microphone audio",
                        )
                    ));
                }
                fallback
            }
        };
        let mut mic_fallback_tried = microphone_device_id.trim().is_empty();
        let mut mic_agc = MicAgc::new();
        if !audio_state.wait_for_gate() {
            return;
        }
        let mut pause_started: Option<i64> = None; // tick QPC (RC11)
        let mut frames_written: u64 = 0;
        // RC8 1.2: sampel hasil mix yang belum terkirim disimpan
        // untuk iterasi berikutnya, tidak dipotong/dibuang.
        let mut sample_queue = StereoSampleQueue::new();
        let mut mic_signal_seen = false;
        let mut mic_silent_since: Option<Instant> = None;
        while !audio_state.stop.load(Ordering::Relaxed) {
            if audio_state.paused.load(Ordering::Relaxed) {
                if pause_started.is_none() {
                    pause_started = Some(qpc_now());
                }
                // Kuras paket WASAPI selama jeda agar audio lama
                // tidak meledak masuk sesudah Resume.
                if let Some(capture) = &system {
                    let _ = capture.read_normalized();
                }
                if let Some(capture) = &microphone {
                    let _ = capture.read_normalized();
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            let _ = pause_started.take();
            let system_samples = if audio_state.system_audio.load(Ordering::Relaxed) {
                system
                    .as_ref()
                    .and_then(|capture| capture.read_normalized().ok())
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let mut mic_samples = if audio_state.microphone.load(Ordering::Relaxed) {
                match microphone.as_ref().map(|capture| capture.read_normalized()) {
                    Some(Ok(samples)) => samples,
                    Some(Err(error)) => {
                        // M6 tengah rekam: device dicabut
                        // (AUDCLNT_E_DEVICE_INVALIDATED). Coba
                        // default Windows sekali + notifikasi
                        // badge/Review, timeline tetap jalan.
                        crate::logging::log(&format!(
                            "record: baca mikrofon gagal ({error}), mencoba fallback default"
                        ));
                        microphone = None;
                        if mic_fallback_tried {
                            audio_state.mic_failed.store(true, Ordering::Relaxed);
                        }
                        if !mic_fallback_tried {
                            mic_fallback_tried = true;
                            match WasapiCapture::microphone_device("") {
                                Ok(capture) => {
                                    microphone = Some(capture);
                                    audio_state.mic_failed.store(false, Ordering::Relaxed);
                                    if let Ok(mut slot) = audio_state.mic_warning.lock()
                                        && slot.is_none()
                                    {
                                        *slot = Some(
                                            tr(
                                                "Mikrofon terputus di tengah rekaman; beralih ke mikrofon default Windows",
                                                "The microphone disconnected during recording; switched to the Windows default microphone",
                                            )
                                            .to_string(),
                                        );
                                    }
                                    toast(
                                        "Luke Capture",
                                        tr(
                                            "Mikrofon terputus; memakai mikrofon default Windows",
                                            "Microphone disconnected; using the Windows default microphone",
                                        ),
                                    );
                                }
                                Err(fallback_error) => {
                                    audio_state.mic_failed.store(true, Ordering::Relaxed);
                                    crate::logging::log(&format!(
                                        "record: fallback mikrofon default gagal: {fallback_error}"
                                    ));
                                    if let Ok(mut slot) = audio_state.mic_warning.lock()
                                        && slot.is_none()
                                    {
                                        *slot = Some(format!(
                                            "{}: {error}",
                                            tr(
                                                "Mikrofon terputus di tengah rekaman dan mikrofon default tidak tersedia; sisa rekaman tanpa suara mikrofon",
                                                "The microphone disconnected during recording and no default microphone is available; the rest has no microphone audio",
                                            )
                                        ));
                                    }
                                }
                            }
                        }
                        Vec::new()
                    }
                    None => Vec::new(),
                }
            } else {
                Vec::new()
            };
            // AGC ringan RC9 sebelum mixer (total gain dibatasi
            // 300% bersama slider; soft limiter di mixer).
            if microphone_agc_enabled && !microphone_settings.muted {
                mic_agc.process(&mut mic_samples, microphone_settings.effective_gain());
            }
            // Peak toolbar menunjukkan level sesudah gain/mute,
            // sama dengan yang benar-benar masuk encoder.
            audio_state.system_peak.store(
                (peak_of(&system_samples) * system_settings.effective_gain())
                    .clamp(0.0, 1.0)
                    .to_bits(),
                Ordering::Relaxed,
            );
            audio_state.mic_peak.store(
                (peak_of(&mic_samples) * microphone_settings.effective_gain())
                    .clamp(0.0, 1.0)
                    .to_bits(),
                Ordering::Relaxed,
            );
            // S065: mikrofon aktif tetapi sinyal kosong >2 detik
            // -> badge toolbar SAAT merekam + peringatan Review.
            // Berlaku juga sesudah sinyal pernah ada (mic dicabut
            // di tengah), bukan hanya sejak awal.
            if audio_state.microphone.load(Ordering::Relaxed) && microphone.is_some() {
                if peak_of(&mic_samples) > 0.000_1 {
                    mic_signal_seen = true;
                    mic_silent_since = None;
                    audio_state.mic_silent.store(false, Ordering::Relaxed);
                } else {
                    let since = *mic_silent_since.get_or_insert_with(Instant::now);
                    if since.elapsed() > Duration::from_secs(2) {
                        if !audio_state.mic_silent.swap(true, Ordering::Relaxed) {
                            crate::logging::log(
                                "record: sinyal mikrofon kosong >2 detik, badge toolbar ditampilkan",
                            );
                        }
                        if !mic_signal_seen
                            && let Ok(mut slot) = audio_state.mic_warning.lock()
                            && slot.is_none()
                        {
                            *slot = Some(
                                tr(
                                    "Mikrofon aktif tetapi sinyalnya kosong selama rekaman (mungkin perangkat virtual/salah pilih); periksa pilihan mikrofon di layar sebelum rekam",
                                    "The microphone was on but its signal stayed empty during recording (possibly a virtual/wrong device); check the microphone choice on the pre-record screen",
                                )
                                .to_string(),
                            );
                        }
                        // RC10: sempat bersinyal lalu mati >5 detik
                        // juga peringatan Review.
                        if mic_signal_seen
                            && since.elapsed() > Duration::from_secs(5)
                            && let Ok(mut slot) = audio_state.mic_warning.lock()
                            && slot.is_none()
                        {
                            *slot = Some(
                                tr(
                                    "Mikrofon sempat bersinyal lalu kosong lebih dari 5 detik di tengah rekaman (mungkin dicabut/dibisukan)",
                                    "The microphone had signal then went silent for over 5 seconds during recording (possibly unplugged/muted)",
                                )
                                .to_string(),
                            );
                        }
                    }
                }
            } else {
                audio_state.mic_silent.store(false, Ordering::Relaxed);
                mic_silent_since = None;
            }
            // Mix SEMUA sampel yang tiba lalu antrekan; iterasi
            // ini mengambil tepat sebanyak frame yang dibutuhkan
            // timeline, sisanya tetap untuk iterasi berikut
            // (memotong kelebihan = kresek + drift, RC8 1.2).
            let mixed = mix_system_and_microphone(
                Some(&system_samples),
                Some(&mic_samples),
                system_settings,
                microphone_settings,
            );
            sample_queue.push(&mixed);
            let active = audio_state.active_elapsed();
            let target_frames = (active.as_secs_f64() * 48_000.0) as u64;
            if target_frames > frames_written {
                let needed = (target_frames - frames_written).min(4_800) as usize;
                let stereo = sample_queue.take_frames(needed);
                let pcm16 = f32_slice_to_i16(&stereo);
                let mut pcm = Vec::with_capacity(pcm16.len() * 2);
                for sample in pcm16 {
                    pcm.extend_from_slice(&sample.to_le_bytes());
                }
                // Timestamp dari sampel kumulatif persis, bukan
                // jam dinding (RC8 1.2).
                let timestamp = canonical_audio_timestamp_hns(frames_written);
                if audio_sender
                    .try_send(Packet::Audio {
                        pcm,
                        timestamp_hns: timestamp,
                    })
                    .is_ok()
                {
                    frames_written += needed as u64;
                } else {
                    // Kanal encoder penuh: kembalikan sampel ke
                    // antrean, jangan hilangkan dari timeline.
                    sample_queue.push_front(&stereo);
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // RC11 B08-N2: Stop wajib menguras paket WASAPI terakhir
        // + ekor resampler (stop_and_flush) SEBELUM sender audio
        // drop, agar encoder menerima ekor itu sebelum finalize.
        // Hanya sumber yang aktif: sumber nonaktif tidak dibaca
        // selama rekam, ekornya basi dan tidak boleh masuk mix.
        let system_tail = if audio_state.system_audio.load(Ordering::Relaxed) {
            system
                .as_ref()
                .map(|capture| capture.stop_and_flush())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut mic_tail = if audio_state.microphone.load(Ordering::Relaxed) {
            microphone
                .as_ref()
                .map(|capture| capture.stop_and_flush())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if microphone_agc_enabled && !microphone_settings.muted {
            mic_agc.process(&mut mic_tail, microphone_settings.effective_gain());
        }
        let mixed_tail = mix_system_and_microphone(
            Some(&system_tail),
            Some(&mic_tail),
            system_settings,
            microphone_settings,
        );
        sample_queue.push(&mixed_tail);
        // Kirim sampai tepat akhir timeline aktif (jeda tidak
        // dihitung): ekor resampler + backlog antrean terkirim,
        // audio sesudah titik Stop/jeda tidak memanjangkan hasil.
        // take_frames mengisi silence bila antrean kurang, jadi
        // durasi audio = durasi aktif persis. Send memblokir
        // (bukan try_send): encoder masih hidup selama sender ini
        // ada; bila encoder sudah mati, send Err dan berhenti.
        let final_target_frames = (audio_state.active_elapsed().as_secs_f64() * 48_000.0) as u64;
        while frames_written < final_target_frames {
            let needed = (final_target_frames - frames_written).min(4_800) as usize;
            let stereo = sample_queue.take_frames(needed);
            let pcm16 = f32_slice_to_i16(&stereo);
            let mut pcm = Vec::with_capacity(pcm16.len() * 2);
            for sample in pcm16 {
                pcm.extend_from_slice(&sample.to_le_bytes());
            }
            let timestamp = canonical_audio_timestamp_hns(frames_written);
            if audio_sender
                .send(Packet::Audio {
                    pcm,
                    timestamp_hns: timestamp,
                })
                .is_err()
            {
                break;
            }
            frames_written += needed as u64;
        }
        crate::logging::log(&format!(
            "record audio stop: ekor sistem {} frame, ekor mic {} frame, total terkirim {frames_written} frame",
            system_tail.len() / 2,
            mic_tail.len() / 2
        ));
        // RC11 B08-N3: ComGuard RAII di dalam WasapiCapture yang
        // berpasangan sendiri; uninit manual lama dihapus (no-op
        // dan meng-uninitialize apartment pemanggil bila nyata).
        drop(system);
        drop(microphone);
    });

    let stop_event_state = state.clone();
    // SAFETY: thread baru memiliki data yang dipindah ke dalamnya; COM/Win32 diinisialisasi dan dilepas di thread itu sendiri.
    std::thread::spawn(move || unsafe {
        if let Ok(event) = OpenEventW(EVENT_ALL_ACCESS, false, w!("Local\\LukeCapture.RecordStop"))
        {
            let _ = WaitForSingleObject(event, INFINITE);
            stop_event_state.stop.store(true, Ordering::Relaxed);
            let _ = CloseHandle(event);
        }
    });

    // Countdown overlay (big numbers, Batal/Esc) while init runs above.
    let countdown = config.recording.countdown_seconds.min(10);
    let proceed = if countdown > 0 {
        run_countdown(countdown)
    } else {
        // No countdown: still give DWM time to remove the Hub.
        std::thread::sleep(Duration::from_millis(200));
        true
    };
    if !proceed || state.stop.load(Ordering::Relaxed) {
        state.stop.store(true, Ordering::Relaxed);
        drop(sender);
        let _ = capture.join();
        let _ = audio.join();
        let _ = encoder.join();
        if let Err(error) = std::fs::remove_file(&partial)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            crate::logging::log(&format!(
                "File parsial gagal dihapus setelah batal: {error}"
            ));
        }
        // RC7 Tahap 2: Cancel juga membersihkan sisa 0 byte folder
        // temp Review (berkas berisi tidak disentuh).
        let _ = remove_empty_review_files(&crate::paths::review_temp_dir());
        toast(
            "Luke Capture",
            tr("Rekaman dibatalkan.", "Recording cancelled."),
        );
        spawn_mode("--hub");
        return Ok(());
    }
    if let Ok(slot) = state.init_error.lock()
        && let Some(error) = slot.clone()
    {
        state.stop.store(true, Ordering::Relaxed);
        drop(sender);
        let _ = capture.join();
        let _ = audio.join();
        let _ = encoder.join();
        // RC7 1.4: error inisialisasi tidak meninggalkan parsial 0 byte.
        let _ = remove_file_if_empty(&partial);
        spawn_mode("--hub");
        return Err(format!(
            "{}: {error}",
            tr(
                "Capture gagal diinisialisasi",
                "Capture failed to initialise"
            )
        ));
    }

    // Gate hanya dibuka setelah encoder siap (maks 15 detik): init
    // MF/probe hardware selama countdown tidak boleh menjadi drop dan
    // timer toolbar mulai dari rekaman yang benar-benar berjalan.
    // Timeout tidak membatalkan rekaman; gate counter drop tetap
    // melindungi badge sampai frame pertama tertulis.
    {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !state.encoder_ready.load(Ordering::Relaxed)
            && !state.encoder_failed.load(Ordering::Relaxed)
            && !state.stop.load(Ordering::Relaxed)
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        if !state.encoder_ready.load(Ordering::Relaxed) {
            crate::logging::log(
                "record: encoder belum siap saat gate dibuka (timeout/gagal), counter drop tetap bergate",
            );
        }
        if state.encoder_failed.load(Ordering::Relaxed) {
            state.stop.store(true, Ordering::Relaxed);
            drop(sender);
            let _ = capture.join();
            let _ = audio.join();
            let _ = encoder.join();
            // RC7 1.4: parsial 0 byte dibersihkan; yang berisi tetap.
            let cleaned_empty = remove_file_if_empty(&partial);
            spawn_mode("--hub");
            let message = state
                .init_error
                .lock()
                .ok()
                .and_then(|slot| slot.clone())
                .unwrap_or_else(|| {
                    tr(
                        "Encoder MP4 gagal diinisialisasi",
                        "MP4 encoder failed to initialise",
                    )
                    .to_string()
                });
            return Err(if cleaned_empty {
                format!("{message}\nFile parsial 0 byte dibersihkan otomatis.")
            } else {
                format!(
                    "{message}\nFile parsial dipertahankan: {}",
                    partial.display()
                )
            });
        }
    }

    let toolbar_state = state.clone();
    let toolbar = std::thread::spawn(move || run_toolbar(toolbar_state));
    // Open the gate: recording starts now for every thread at once.
    state.gate_unix_ms.store(unix_ms_now(), Ordering::Relaxed);
    if let Ok(mut gate) = state.gate_qpc.lock() {
        *gate = Some(qpc_now());
    }
    if let Ok(mut gate) = state.gate_open.lock() {
        *gate = Some(Instant::now());
    }
    crate::logging::log(&format!(
        "record: gate dibuka, PTS QPC freq={} preset={} {}x{} fps={} bitrate={}",
        qpc_frequency(),
        preset.name(),
        resolved.width,
        resolved.height,
        resolved.fps,
        resolved.video_bitrate_bps
    ));

    drop(sender);
    let capture_result = capture
        .join()
        .unwrap_or_else(|_| Err("Thread capture panic".to_string()));
    let _ = audio.join();
    let encoder_result = encoder
        .join()
        .unwrap_or_else(|_| Err(EncodeFailure::Message("Thread encoder panic".to_string())));
    let ended_unix_ms = unix_ms_now();
    state.stop.store(true, Ordering::Relaxed);
    let _ = toolbar.join();

    if state.discard.load(Ordering::Relaxed) {
        if let Err(error) = std::fs::remove_file(&partial) {
            crate::logging::log(&format!("Rekaman buangan gagal dihapus: {error}"));
        }
        let _ = remove_empty_review_files(&crate::paths::review_temp_dir());
        clear_zoom_markers();
        toast("Luke Capture", tr("Rekaman dibuang", "Recording discarded"));
        spawn_mode("--hub");
        return Ok(());
    }
    if let Err(error) = &capture_result {
        crate::logging::log(&format!("Thread capture berakhir dengan error: {error}"));
    }
    let report = match encoder_result {
        Ok(report) => report,
        Err(EncodeFailure::Validation(error)) => {
            // RC7 1.4: parsial 0 byte sesudah Stop/Error dibersihkan
            // tanpa dialog pemulihan (tidak ada yang bisa dipulihkan).
            if remove_file_if_empty(&partial) {
                crate::logging::log(&format!(
                    "Validasi MP4 gagal dan file parsial 0 byte dibersihkan: {error}"
                ));
                clear_zoom_markers();
                toast(
                    tr("Rekaman gagal", "Recording failed"),
                    tr(
                        "File hasil kosong (0 byte) sudah dibersihkan otomatis.",
                        "The empty (0-byte) result file was cleaned up automatically.",
                    ),
                );
                spawn_mode("--hub");
                return Ok(());
            }
            // Validation failed after Finalize: the .partial file stays
            // exactly where it is for recovery; show stage + HRESULT
            // and offer the log instead of a generic failure box.
            crate::logging::log(&format!(
                "Validasi MP4 gagal, file parsial dipertahankan {}: {error}",
                partial.display()
            ));
            clear_zoom_markers();
            record_validation_failure_dialog(&partial, &error);
            spawn_mode("--hub");
            return Ok(());
        }
        Err(EncodeFailure::Message(message)) => {
            // RC7 1.4: parsial 0 byte dibersihkan; yang berisi tetap.
            let cleaned_empty = remove_file_if_empty(&partial);
            spawn_mode("--hub");
            return Err(if cleaned_empty {
                format!("{message}\nFile parsial 0 byte dibersihkan otomatis.")
            } else {
                format!(
                    "{message}\nFile parsial dipertahankan: {}",
                    partial.display()
                )
            });
        }
    };
    if capture_result.is_err() {
        // RC7 1.4: jalur error sesudah Stop juga bebas parsial 0 byte.
        let _ = remove_file_if_empty(&partial);
    }
    capture_result?;
    crate::logging::log(&format!(
        "record finalized path={} bytes={} duration_hns={} {}x{} audio={} encoder={} frames={} dropped_duplicates={} silence={}",
        report.validation.path.display(),
        report.validation.file_bytes,
        report.validation.duration_hns,
        report.validation.video_width,
        report.validation.video_height,
        report.validation.has_audio,
        report.encoder_mode.name(),
        report.video_frames_written,
        report.dropped_duplicate_video_frames,
        report.silence_frames_written,
    ));

    // Zoom markers from tray hotkey + toolbar button, monotonic relative
    // timestamps into the .lcmeta.json sidecar. Write errors go to the log.
    let markers = read_zoom_markers();
    clear_zoom_markers();
    let events = super::zoom_events_relative(
        &markers,
        state.gate_unix_ms.load(Ordering::Relaxed),
        ended_unix_ms,
    )
    .into_iter()
    .map(|(t_ms, x, y)| crate::telemetry::TelemetryEvent {
        t_ms,
        x,
        y,
        kind: "zoom".to_string(),
    })
    .collect();
    let telemetry = crate::telemetry::Telemetry {
        width: resolved.width,
        height: resolved.height,
        events,
    };

    // RC7 Tahap 2 (3.2): Stop membuka layar Review. Rekaman tetap
    // di temp (rename .partial -> .mp4 di folder review) sampai
    // pengguna menekan Simpan/Simpan Sebagai/Buang/Kembali.
    let review_path = partial.with_file_name(format!("recording-{stamp}.mp4"));
    if let Err(error) = move_file_with_fallback(&partial, &review_path) {
        crate::logging::log(&format!(
            "Rekaman gagal dipindah ke temp review {}: {error}",
            review_path.display()
        ));
        return Err(format!(
            "{}\n{}: {}\n{error}",
            tr(
                "Rekaman selesai tetapi gagal disiapkan untuk Review.",
                "Recording finished but could not be prepared for Review."
            ),
            tr("File parsial dipertahankan", "Partial file kept"),
            partial.display()
        ));
    }
    let _ = remove_empty_review_files(&crate::paths::review_temp_dir());
    let mic_warning = {
        let capture_warning = state
            .capture_warning
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        let mic_warning = state.mic_warning.lock().ok().and_then(|slot| slot.clone());
        match (capture_warning, mic_warning) {
            (Some(capture), Some(mic)) => Some(format!("{capture}\n{mic}")),
            (Some(capture), None) => Some(capture),
            (None, mic) => mic,
        }
    };
    review_recording(
        review_path,
        final_path,
        output_dir,
        ask_save,
        &telemetry,
        &report,
        mic_warning,
        true,
        None,
    );
    Ok(())
}

/// Konversi satu frame BGRA capture ke NV12 cache, dengan
/// downscale area-average tajam RC9 bila ukuran capture !=
/// ukuran encoder (nearest lama membuat teks patah/burik).
#[allow(clippy::too_many_arguments)]
fn convert_capture_frame(
    cache: &mut Nv12FrameCache,
    bgra: &[u8],
    scaled_bgra: &mut Vec<u8>,
    width: u32,
    height: u32,
    stride: usize,
    target_width: u32,
    target_height: u32,
) -> Option<Arc<Vec<u8>>> {
    if width == target_width && height == target_height {
        cache.convert_bgra(bgra, stride, width, height)
    } else if scale_bgra_sharp_into(
        bgra,
        stride,
        width,
        height,
        target_width,
        target_height,
        scaled_bgra,
    ) {
        cache.convert_bgra(
            scaled_bgra,
            target_width as usize * 4,
            target_width,
            target_height,
        )
    } else {
        None
    }
}

/// Tunggu pacing presisi memakai waitable timer Windows (due time
/// relatif negatif dalam 100 ns); fallback `sleep` bila timer tidak ada
/// atau gagal disetel. Tidak pernah busy-spin.
fn pace_wait(timer: Option<HANDLE>, wait: Duration) {
    if wait.is_zero() {
        return;
    }
    if let Some(timer) = timer {
        let due_hns = -((wait.as_nanos() / 100).max(1) as i64);
        // SAFETY: objek kernel bernama Local\ milik sesi pengguna; handle ditutup pada jalur yang sama, tanpa berbagi pointer.
        let set = unsafe { SetWaitableTimer(timer, &due_hns, 0, None, None, false) };
        if set.is_ok() {
            let timeout_ms = (wait.as_millis() as u32).saturating_add(100);
            // SAFETY: same waitable-timer handle set above;
            // bounded wait, no pointer arguments.
            unsafe {
                let _ = WaitForSingleObject(timer, timeout_ms);
            }
            return;
        }
    }
    std::thread::sleep(wait);
}

fn peak_of(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
        .clamp(0.0, 1.0)
}

/// Lokasi .lcmeta.json menurut kebijakan RC8 3.2: default
/// folder internal %APPDATA%\LukeCapture\meta, hanya di
/// samping MP4 bila pengguna mengaktifkan save_metadata_sidecar.
fn sidecar_path(video_path: &Path) -> PathBuf {
    let beside = Config::load(&default_config_path())
        .map(|config| config.recording.save_metadata_sidecar)
        .unwrap_or(false);
    crate::paths::metadata_sidecar_path(video_path, beside)
        .unwrap_or_else(|| video_path.with_extension("lcmeta.json"))
}

/// Semua lokasi sidecar yang mungkin (internal + samping MP4)
/// untuk dibersihkan/dipindah tanpa meninggalkan sisa.
fn sidecar_candidates(video_path: &Path) -> [PathBuf; 2] {
    [
        crate::paths::metadata_sidecar_path(video_path, false)
            .unwrap_or_else(|| video_path.with_extension("lcmeta.json")),
        crate::paths::metadata_sidecar_path(video_path, true)
            .unwrap_or_else(|| video_path.with_extension("lcmeta.json")),
    ]
}

fn write_sidecar(video_path: &Path, telemetry: &crate::telemetry::Telemetry) {
    let path = sidecar_path(video_path);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(error) = std::fs::write(&path, telemetry.to_json()) {
        crate::logging::log(&format!(
            "Sidecar zoom {} gagal ditulis: {error}",
            path.display()
        ));
    }
}

/// Finalize/validation failed: stage + HRESULT, the `.partial` file is
/// kept for recovery, and Buka Log opens the exact log file.
fn record_validation_failure_dialog(partial: &Path, error: &Mp4ValidationError) {
    let body = format!(
        "{}\n\n{error}\n\n{}:\n{}\n\nLog: {}",
        tr(
            "Rekaman gagal divalidasi.",
            "The recording failed validation."
        ),
        tr(
            "File parsial tetap disimpan untuk pemulihan",
            "The partial file is kept for recovery",
        ),
        partial.display(),
        crate::logging::log_path().display()
    );
    loop {
        match action_dialog(
            tr("Rekaman Gagal Divalidasi", "Recording Validation Failed"),
            &body,
            &[
                tr("Cek Validitas MP4", "Check MP4 Validity"),
                tr("Buka Log", "Open Log"),
                tr("Buka Folder", "Open Folder"),
                tr("Kembali ke Hub", "Back to Hub"),
            ],
        ) {
            Some(0) => check_mp4_validity_dialog(partial),
            Some(1) => {
                let log_path = crate::logging::log_path();
                if let Err(error) = std::process::Command::new("explorer.exe")
                    .arg(&log_path)
                    .spawn()
                {
                    crate::logging::log(&format!("Log gagal dibuka: {error}"));
                    toast(
                        "Luke Capture",
                        tr("Gagal membuka log.", "Failed to open the log."),
                    );
                }
            }
            Some(2) => {
                let select = crate::utils::explorer_select_argument(partial);
                if let Err(error) = std::process::Command::new("explorer.exe")
                    .arg(select)
                    .spawn()
                {
                    crate::logging::log(&format!("Folder gagal dibuka: {error}"));
                }
            }
            _ => return,
        }
    }
}

/// Uji CI RC8 1.1: thumbnail Review dari MP4 harus tidak
/// kosong. Menulis PNG dan mencetak format frame terpilih;
/// gagal (exit non-zero) bila Source Reader menolak semua
/// format (0xC00D36B4) atau frame kosong/hitam total.
pub fn run_thumbnail_test(mp4: PathBuf, png: PathBuf) -> Result<(), String> {
    let reader = crate::editor_video::windows_reader::SourceReader::open(&mp4)?;
    let frame = reader.thumbnail_frame()?;
    if frame.width == 0 || frame.height == 0 || frame.rgba.is_empty() {
        return Err(format!(
            "{} {} ({}x{})",
            tr("thumbnail kosong untuk", "empty thumbnail for"),
            mp4.display(),
            frame.width,
            frame.height
        ));
    }
    let non_black = frame
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[0] > 8 || pixel[1] > 8 || pixel[2] > 8)
        .count();
    if non_black == 0 {
        return Err(format!(
            "{} {} (format {:?})",
            tr("thumbnail hitam total untuk", "all-black thumbnail for"),
            mp4.display(),
            reader.frame_format()
        ));
    }
    frame
        .save(&png, crate::config::ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    println!(
        "thumbnail ok {}x{} format={:?} non_black={} -> {}",
        frame.width,
        frame.height,
        reader.frame_format(),
        non_black,
        png.display()
    );
    Ok(())
}

/// Uji CI RC8 1.1: jalur trim editor video membuka MP4 lewat
/// Source Reader yang sama, menyetel trim, dan membaca frame di
/// dalam rentang trim tanpa 0xC00D36B4.
pub fn run_trim_test(mp4: PathBuf) -> Result<(), String> {
    let reader = crate::editor_video::windows_reader::SourceReader::open(&mp4)?;
    let duration = reader.info.duration;
    if duration < Duration::from_millis(500) {
        return Err(format!(
            "{}: {duration:?} ({})",
            tr(
                "durasi terlalu pendek untuk uji trim",
                "duration too short for trim test"
            ),
            mp4.display()
        ));
    }
    let mut edit =
        crate::editor_video::VideoEdit::new(duration, reader.info.width, reader.info.height)
            .map_err(|error| error.to_string())?;
    let start = duration / 4;
    let end = duration * 3 / 4;
    edit.set_trim(start, end)
        .map_err(|error| error.to_string())?;
    let frame = reader.frame_at(start + Duration::from_millis(50))?;
    if frame.rgba.is_empty() {
        return Err(tr(
            "frame di dalam rentang trim kosong",
            "frame inside trim range is empty",
        )
        .to_string());
    }
    println!(
        "trim ok duration={duration:?} trim={start:?}..{end:?} frame={}x{} format={:?}",
        frame.width,
        frame.height,
        reader.frame_format()
    );
    Ok(())
}

/// Buka ulang Layar Review untuk berkas MP4 yang sudah ada
/// (`--review <file.mp4>`, RC7 Tahap 5): validasi Source Reader
/// dijalankan ulang dari berkasnya, jadi ringkasan/thumbnail sama
/// seperti pasca-Stop. Berkas sumber tidak diubah sampai pengguna
/// memilih Simpan/Simpan Sebagai/Buang di layar Review.
pub fn run_review_file(path: PathBuf, saved: bool) -> Result<(), String> {
    // Screenshot CI RC11: LUKE_CAPTURE_CI_REVIEW_SAVED=1 membuka
    // Review dalam keadaan tersimpan (tepat satu baris
    // "Tersimpan:") tanpa perlu klik Simpan dulu.
    let saved = saved || std::env::var_os("LUKE_CAPTURE_CI_REVIEW_SAVED").is_some_and(|v| v == "1");
    if !path.is_file() {
        return Err(format!(
            "{}: {}",
            tr("Berkas rekaman tidak ditemukan", "Recording file not found"),
            path.display()
        ));
    }
    // S145b: galat validasi selalu memuat path lengkap berkas.
    let validation = validate_mp4(&path).map_err(|error| {
        format!(
            "{}: {}\n{error}",
            tr(
                "Berkas rekaman tidak dapat dibuka",
                "Could not open recording file"
            ),
            path.display()
        )
    })?;
    let report = Mp4FinalizeReport {
        validation,
        encoder_mode: crate::encode::EncoderMode::Software,
        video_frames_written: 0,
        dropped_duplicate_video_frames: 0,
        silence_frames_written: 0,
        hardware_encoders_found: Vec::new(),
    };
    let config = Config::load_or_report(&default_config_path()).config_or_default_in_memory();
    let output_dir = config.resolved_output_directory();
    let _ = std::fs::create_dir_all(&output_dir);
    let stem = path
        .file_stem()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "recording".to_string());
    // Berkas tersimpan (kembali dari editor): Review tahu file
    // sudah tersimpan, Buang nonaktif, tidak menghapus file user.
    let default_path = if saved {
        path.clone()
    } else {
        output_dir.join(format!("{stem}.mp4"))
    };
    let telemetry = crate::telemetry::Telemetry {
        width: report.validation.video_width,
        height: report.validation.video_height,
        events: Vec::new(),
    };
    let initial_saved = saved.then(|| path.clone());
    review_recording(
        path,
        default_path,
        output_dir,
        load_ui_prefs().ask_save_location,
        &telemetry,
        &report,
        None,
        // --review: statistik frame sintetis 0 tidak ditampilkan.
        false,
        initial_saved,
    );
    Ok(())
}

/// Layar Review pasca-Stop (RC7 Tahap 2, master 3.2): rekaman
/// berada di temp dan BELUM disimpan permanen. Pengguna memilih
/// Putar / Edit-Trim / Simpan / Simpan Sebagai / Salin Path /
/// Buang / Kembali ke Hub. Bila jendela egui gagal dibuka (driver
/// GL lama), fallback dialog Win32 dengan aksi yang sama persis.
#[allow(clippy::too_many_arguments)]
fn review_recording(
    temp_path: PathBuf,
    default_path: PathBuf,
    output_dir: PathBuf,
    ask_save: bool,
    telemetry: &crate::telemetry::Telemetry,
    report: &Mp4FinalizeReport,
    mic_warning: Option<String>,
    show_frame_stats: bool,
    initial_saved: Option<PathBuf>,
) {
    let validation = &report.validation;
    // RC10 H-2: ringkasan utama manusiawi; statistik teknis di
    // balik tombol Detail (bukan "Validasi Source Reader: OK"
    // hardcoded + "duplikat dibuang 0" di muka).
    let summary = format!(
        "✓ {}\n{} {:.1} {}, {}x{}, {:.1} MB, audio {}.",
        tr(
            "Rekaman selesai dan dapat diputar",
            "Recording finished and playable"
        ),
        tr("Durasi", "Duration"),
        validation.duration_seconds(),
        tr("detik", "seconds"),
        validation.video_width,
        validation.video_height,
        validation.file_bytes as f64 / 1_000_000.0,
        if validation.has_audio {
            match (validation.audio_sample_rate, validation.audio_channels) {
                (Some(rate), Some(channels)) => {
                    format!("AAC {rate} Hz {channels} {}", tr("kanal", "channels"))
                }
                _ => tr("ada", "present").to_string(),
            }
        } else {
            tr("tidak ada", "none").to_string()
        },
    );
    let detail = format!(
        "encoder {}, {} {}, {} {}, silence {}",
        report.encoder_mode.name(),
        tr("frame video", "video frames"),
        report.video_frames_written,
        tr("frame duplikat", "duplicate frames"),
        report.dropped_duplicate_video_frames,
        report.silence_frames_written,
    );
    let _ = show_frame_stats;
    // RC14: bitrate rata-rata nyata (video+audio) ditampilkan.
    // Keluhan "burik" hanya bisa dinilai dengan angka ini: rekaman
    // 768p di bawah ~3 Mbps memang terlihat blok.
    let bitrate_line = if validation.duration_seconds() > 0.1 {
        let mbps = validation.file_bytes as f64 * 8.0 / validation.duration_seconds() / 1_000_000.0;
        format!(
            "{} ~{mbps:.1} Mbps",
            tr("Bitrate rata-rata", "Average bitrate")
        )
    } else {
        String::new()
    };
    let summary = if bitrate_line.is_empty() {
        summary
    } else {
        format!("{summary}\n{bitrate_line}")
    };
    // Thumbnail frame pertama dari Source Reader yang sama dengan
    // validasi; kegagalan thumbnail tidak menggagalkan Review.
    let thumbnail = crate::editor_video::windows_reader::SourceReader::open(&temp_path)
        .and_then(|reader| reader.thumbnail_frame())
        .map(|frame| frame.downscale_max_width(560))
        .map_err(|error| {
            crate::logging::log(&format!(
                "Thumbnail Review gagal {}: {error}",
                temp_path.display()
            ));
            error
        })
        .ok();
    let app = ReviewApp {
        temp_path: temp_path.clone(),
        default_path,
        output_dir,
        ask_save,
        telemetry: telemetry.clone(),
        summary,
        detail,
        show_detail: false,
        thumbnail,
        texture: None,
        // Thumbnail pertama sudah ada di struct; unggah pada ui()
        // pertama.
        texture_dirty: true,
        last_frame_time: None,
        saved_path: initial_saved,
        mic_warning: mic_warning.clone(),
        status: String::new(),
        play_error: None,
        finished: false,
        copied: super::CopiedFeedback::new(),
        applied_dark: None,
        theme_checked_at: None,
        duration: Duration::from_secs_f64(validation.duration_seconds().max(0.0)),
        reader: None,
        audio: None,
        playing: false,
        playhead: Duration::ZERO,
        play_anchor: None,
        volume_percent: 100,
        last_frame_fetch: None,
    };
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(tr(
                "Luke Capture - Review Rekaman",
                "Luke Capture - Recording Review",
            ))
            .with_inner_size([640.0, 640.0])
            .with_min_inner_size([520.0, 480.0])
            .with_maximize_button(true)
            .with_resizable(true),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Luke Capture Review Rekaman",
        options,
        Box::new(move |_cc| Ok(Box::new(app))),
    );
    if let Err(error) = result {
        crate::logging::log(&format!(
            "Layar Review egui gagal dibuka ({error}); fallback dialog Win32"
        ));
        // App sudah berpindah ke run_native; bangun ulang state
        // fallback dari path temp yang sama.
        review_fallback_dialog(
            &temp_path,
            ask_save,
            telemetry,
            report,
            mic_warning.as_deref(),
        );
    }
}

struct ReviewApp {
    temp_path: PathBuf,
    default_path: PathBuf,
    output_dir: PathBuf,
    ask_save: bool,
    telemetry: crate::telemetry::Telemetry,
    summary: String,
    detail: String,
    show_detail: bool,
    thumbnail: Option<crate::image_buffer::ImageBuffer>,
    texture: Option<eframe::egui::TextureHandle>,
    /// Ada frame baru yang belum diunggah ke GPU (rc14).
    texture_dirty: bool,
    /// Waktu frame terakhir yang sudah di-decode; dasar decode
    /// berurutan tanpa seek.
    last_frame_time: Option<Duration>,
    saved_path: Option<PathBuf>,
    mic_warning: Option<String>,
    status: String,
    play_error: Option<String>,
    finished: bool,
    /// Umpan balik hijau "✓ Tersalin!" tombol Salin Path.
    copied: super::CopiedFeedback,
    applied_dark: Option<bool>,
    theme_checked_at: Option<Instant>,
    // RC11 inline playback di jendela Review yang sama.
    duration: Duration,
    reader: Option<crate::editor_video::windows_reader::SourceReader>,
    audio: Option<crate::editor_video::windows_audio_preview::AudioPreview>,
    playing: bool,
    playhead: Duration,
    play_anchor: Option<Instant>,
    volume_percent: u32,
    last_frame_fetch: Option<Instant>,
}

impl ReviewApp {
    fn current_path(&self) -> &Path {
        self.saved_path.as_deref().unwrap_or(&self.temp_path)
    }

    fn save_to(&mut self, chosen: PathBuf) {
        self.stop_playback();
        let source = self.current_path().to_path_buf();
        if chosen == source {
            self.status = tr(
                "Rekaman sudah berada di lokasi itu.",
                "The recording is already at that location.",
            )
            .to_string();
            return;
        }
        match move_file_with_fallback(&source, &chosen) {
            Ok(()) => {
                // Sidecar lama (internal/samping) dibersihkan;
                // yang baru ditulis ke lokasi kebijakan RC8
                // (default internal, bukan folder hasil).
                for candidate in sidecar_candidates(&source) {
                    if candidate.exists() {
                        let _ = std::fs::remove_file(&candidate);
                    }
                }
                write_sidecar(&chosen, &self.telemetry);
                self.saved_path = Some(chosen.clone());
                // RC13: tidak ada baris status "tersimpan" lagi.
                // Baris "Tersimpan: <path>" sudah tampil dari
                // saved_path, dan toast tray memberi konfirmasi.
                // Tiga pesan sekaligus terlihat seperti duplikat.
                self.status.clear();
                toast(
                    tr("Rekaman tersimpan", "Recording saved"),
                    &chosen.display().to_string(),
                );
            }
            Err(error) => {
                crate::logging::log(&format!("Review simpan gagal: {error}"));
                self.status = format!(
                    "{} {}: {error}\n{}",
                    tr("Gagal menyimpan ke", "Failed to save to"),
                    chosen.display(),
                    tr(
                        "Rekaman masih aman di temp Review.",
                        "The recording is still safe in Review temp.",
                    )
                );
            }
        }
    }

    fn save_as(&mut self) {
        let current = self.current_path().to_path_buf();
        let default_name = self
            .default_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let initial = last_save_dir_or(&self.output_dir);
        match save_as_dialog(
            tr("Simpan Rekaman Sebagai", "Save Recording As"),
            &initial,
            &default_name,
            "Video MP4 (*.mp4)",
            "*.mp4",
            "mp4",
        ) {
            Some(chosen) => self.save_to(chosen),
            // Batal Save As: tetap di Review, TIDAK diam-diam
            // menyimpan ke lokasi default.
            None => {
                self.status = if self.saved_path.is_some() {
                    format!(
                        "{} {}",
                        tr(
                            "Simpan dibatalkan. File tetap di",
                            "Save cancelled. The file stays at"
                        ),
                        current.display()
                    )
                } else {
                    tr(
                        "Simpan dibatalkan. Rekaman masih di temp Review, belum disimpan permanen.",
                        "Save cancelled. The recording is still in Review temp, not saved permanently.",
                    )
                    .to_string()
                };
            }
        }
    }

    fn save_primary(&mut self) {
        // Master 3.8: jalur simpan akhir menghormati opsi selalu
        // tanya lokasi (default ON).
        match super::review_save_decision(self.ask_save) {
            super::ReviewSaveDecision::AskLocation => self.save_as(),
            super::ReviewSaveDecision::SaveToDefault => {
                let stem = self
                    .default_path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let target = crate::paths::unique_output_path(&self.output_dir, &stem, "mp4");
                self.save_to(target);
            }
        }
    }

    fn discard(&mut self) {
        self.stop_playback();
        if self.saved_path.is_some() {
            self.status = tr(
                "Rekaman sudah tersimpan permanen; Buang hanya untuk temp Review.",
                "The recording is already saved permanently; Discard is only for Review temp.",
            )
            .to_string();
            return;
        }
        for candidate in sidecar_candidates(&self.temp_path) {
            if candidate.exists() {
                let _ = std::fs::remove_file(&candidate);
            }
        }
        match std::fs::remove_file(&self.temp_path) {
            Ok(()) => toast("Luke Capture", tr("Rekaman dibuang", "Recording discarded")),
            Err(error) => {
                crate::logging::log(&format!("Review buang gagal: {error}"));
                toast(
                    "Luke Capture",
                    tr(
                        "Gagal membuang rekaman temp.",
                        "Failed to discard the temp recording.",
                    ),
                );
            }
        }
        let _ = remove_empty_review_files(&crate::paths::review_temp_dir());
        spawn_mode("--hub");
        self.finished = true;
    }

    fn back_to_hub(&mut self) {
        self.stop_playback();
        if self.saved_path.is_none() {
            // Belum disimpan: file tetap di temp Review (tidak
            // dihapus, tidak disimpan permanen) dan path-nya jelas.
            crate::logging::log(&format!(
                "Review ditutup tanpa simpan; rekaman tetap di temp: {}",
                self.temp_path.display()
            ));
            toast(
                tr("Rekaman belum disimpan", "Recording not saved"),
                &format!(
                    "{}: {}",
                    tr("Tetap di temp Review", "Kept in Review temp"),
                    self.temp_path.display()
                ),
            );
        }
        let _ = remove_empty_review_files(&crate::paths::review_temp_dir());
        spawn_mode("--hub");
        self.finished = true;
    }

    fn edit_trim(&mut self) {
        self.stop_playback();
        let path = self.current_path().display().to_string();
        if self.saved_path.is_some() {
            spawn_mode_args_list("--video-editor", &[&path, "--from-review", "--saved"]);
        } else {
            spawn_mode_args_list("--video-editor", &[&path, "--from-review"]);
        }
        self.finished = true;
    }

    /// RC11: Putar/Jeda inline di jendela Review yang sama:
    /// frame SourceReader::frame_at mengikuti playhead + audio
    /// AudioPreview. Pemutar luar = tombol sekunder terpisah.
    fn toggle_play(&mut self) {
        if self.playing {
            self.playhead = self.current_position();
            self.playing = false;
            self.play_anchor = None;
            if let Some(audio) = &mut self.audio {
                audio.pause();
            }
            return;
        }
        if self.playhead >= self.duration && !self.duration.is_zero() {
            self.playhead = Duration::ZERO;
            if let Some(audio) = &mut self.audio {
                audio.seek(Duration::ZERO);
            }
        }
        if self.audio.is_none() {
            let path = self.current_path().to_path_buf();
            match crate::editor_video::windows_audio_preview::AudioPreview::start(
                &path,
                self.playhead,
                self.volume_percent,
            ) {
                Ok(audio) => self.audio = Some(audio),
                Err(error) => {
                    // Tanpa trek audio / perangkat gagal: video
                    // tetap diputar inline tanpa suara.
                    crate::logging::log(&format!(
                        "Review audio preview tidak mulai {}: {error}",
                        path.display()
                    ));
                }
            }
        } else if let Some(audio) = &mut self.audio {
            audio.seek(self.playhead);
            audio.resume();
        }
        self.playing = true;
        self.play_anchor = Some(Instant::now());
        self.play_error = None;
        self.fetch_frame(self.playhead);
    }

    fn current_position(&self) -> Duration {
        if self.playing {
            if let Some(audio) = &self.audio {
                return audio.position().min(self.duration);
            }
            if let Some(anchor) = self.play_anchor {
                return (self.playhead + anchor.elapsed()).min(self.duration);
            }
        }
        self.playhead
    }

    fn seek_to(&mut self, position: Duration) {
        self.playhead = position.min(self.duration);
        if self.playing {
            self.play_anchor = Some(Instant::now());
        }
        if let Some(audio) = &mut self.audio {
            audio.seek(self.playhead);
        }
        self.fetch_frame(self.playhead);
    }

    fn stop_playback(&mut self) {
        self.playing = false;
        self.play_anchor = None;
        if let Some(mut audio) = self.audio.take() {
            audio.stop();
        }
    }

    fn fetch_frame(&mut self, position: Duration) {
        if self.reader.is_none() {
            let path = self.current_path().to_path_buf();
            match crate::editor_video::windows_reader::SourceReader::open(&path) {
                Ok(reader) => self.reader = Some(reader),
                Err(error) => {
                    crate::logging::log(&format!(
                        "Review reader gagal {}: {error}",
                        path.display()
                    ));
                    self.play_error = Some(error);
                    self.playing = false;
                    return;
                }
            }
        }
        if let Some(reader) = &self.reader {
            // RC14: decode BERURUTAN bila target dekat dengan frame
            // terakhir. rc13 memanggil seek untuk setiap frame; seek
            // membayar priming decoder, jadi pratinjau tersendat dan
            // patah-patah walau gerbang 100 ms sudah dilonggarkan.
            let contiguous = self.last_frame_time.is_some_and(|last| {
                position >= last.saturating_sub(Duration::from_millis(20))
                    && position <= last + Duration::from_millis(700)
            });
            let mut decoded: Option<Result<crate::image_buffer::ImageBuffer, String>> = None;
            if contiguous {
                for _ in 0..8 {
                    match reader.next_sample() {
                        Ok(Some((timestamp, frame))) => {
                            let at = Duration::from_nanos(timestamp.max(0) as u64 * 100);
                            self.last_frame_time = Some(at);
                            if at + Duration::from_millis(15) >= position {
                                decoded = Some(Ok(frame));
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(error) => {
                            decoded = Some(Err(error));
                            break;
                        }
                    }
                }
            }
            let result = match decoded {
                Some(result) => result,
                None => {
                    let result = reader.frame_at(position);
                    if result.is_ok() {
                        self.last_frame_time = Some(position);
                    }
                    result
                }
            };
            match result {
                Ok(frame) => {
                    // 1280 px: cukup tajam di layar 1366 tanpa
                    // membanjiri GPU dengan unggahan 4 MB per frame.
                    self.thumbnail = Some(frame.downscale_max_width(1280));
                    self.texture_dirty = true;
                    self.last_frame_fetch = Some(Instant::now());
                }
                Err(error) => {
                    crate::logging::log(&format!("Review frame gagal: {error}"));
                    self.play_error = Some(error);
                    self.playing = false;
                    if let Some(audio) = &mut self.audio {
                        audio.pause();
                    }
                }
            }
        }
    }

    /// Maju playhead + ambil frame baru maks ~10 fps (ringan di
    /// i3 Gen 2); dipanggil tiap frame egui saat memutar.
    fn poll_playback(&mut self, ctx: &eframe::egui::Context) {
        if !self.playing {
            return;
        }
        let position = self.current_position();
        if position >= self.duration && !self.duration.is_zero() {
            self.playhead = self.duration;
            self.playing = false;
            self.play_anchor = None;
            if let Some(audio) = &mut self.audio {
                audio.pause();
            }
            self.fetch_frame(self.duration);
            return;
        }
        self.playhead = position;
        // RC14: 33 ms (~30 fps). Decode berurutan sekarang murah,
        // jadi pratinjau bisa mengikuti laju rekaman.
        let due = self
            .last_frame_fetch
            .is_none_or(|at| at.elapsed() >= Duration::from_millis(33));
        if due {
            self.fetch_frame(position);
        }
        ctx.request_repaint_after(Duration::from_millis(50));
    }

    /// Tombol sekunder: pemutar default Windows (ShellExecuteW).
    fn play_external(&mut self) {
        let path = self.current_path().to_path_buf();
        match play_video(&path) {
            Ok(()) => self.play_error = None,
            Err(error) => {
                crate::logging::log(&format!("Review putar gagal {}: {error}", path.display()));
                self.play_error = Some(format!(
                    "{}\n{}\n{error}\n{}:\n{}",
                    tr(
                        "Pemutar default Windows gagal membuka file (\"Server execution failed\" dapat terjadi di Windows 10 LTSC debloat dan tidak selalu berarti file rusak).",
                        "The default Windows player failed to open the file (\"Server execution failed\" can happen on debloated Windows 10 LTSC and does not always mean the file is damaged).",
                    ),
                    tr(
                        "Seret file ke browser Brave / VLC untuk memutarnya.",
                        "Drag the file into the Brave browser / VLC to play it.",
                    ),
                    tr("Path lengkap", "Full path"),
                    path.display()
                ));
            }
        }
    }
}

impl Drop for ReviewApp {
    fn drop(&mut self) {
        self.stop_playback();
    }
}

impl eframe::App for ReviewApp {
    fn ui(&mut self, root_ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root_ui.ctx().clone();
        // Follow a Windows theme change while Review is open
        // (throttled recheck, same rule as the Hub, S0883).
        let theme_stale = self
            .theme_checked_at
            .is_none_or(|when| when.elapsed() >= Duration::from_secs(2));
        if theme_stale {
            self.theme_checked_at = Some(Instant::now());
            let dark = crate::config::ThemeMode::parse(&load_ui_prefs().theme)
                .unwrap_or_default()
                .resolves_dark(system_prefers_dark());
            if self.applied_dark != Some(dark) {
                self.applied_dark = Some(dark);
                apply_design(&ctx, dark);
            }
            ctx.request_repaint_after(Duration::from_secs(2));
        }
        let dark = self.applied_dark.unwrap_or(false);
        self.poll_playback(&ctx);
        // RC14: papan ketik gaya pemutar video. Fokus teks tidak
        // dipakai di layar ini, jadi Spasi/panah aman.
        if ctx.input(|input| input.key_pressed(eframe::egui::Key::Space)) {
            self.toggle_play();
        }
        if ctx.input(|input| input.key_pressed(eframe::egui::Key::ArrowRight)) {
            let target = (self.current_position() + Duration::from_secs(5)).min(self.duration);
            self.seek_to(target);
        }
        if ctx.input(|input| input.key_pressed(eframe::egui::Key::ArrowLeft)) {
            let target = self
                .current_position()
                .saturating_sub(Duration::from_secs(5));
            self.seek_to(target);
        }
        if ctx.input(|input| input.key_pressed(eframe::egui::Key::F11)) {
            let fullscreen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        if ctx.input(|input| input.viewport().close_requested()) && !self.finished {
            // X = Kembali ke Hub: temp dipertahankan, bukan dibuang.
            self.back_to_hub();
        }
        // Repaint tepat saat label hijau Salin Path berakhir.
        let now_ms = (ctx.input(|input| input.time) * 1000.0) as u64;
        if self.copied.is_active(now_ms) {
            ctx.request_repaint_after(std::time::Duration::from_millis(
                self.copied.remaining_ms(now_ms).max(1),
            ));
        }
        eframe::egui::CentralPanel::default().show(root_ui, |ui| {
            // RC14: seluruh isi Review dapat digulir. Di layar
            // 1366x768 konten 760 px + panggung video dulu terpotong
            // dan tombol bawah tidak terjangkau.
            eframe::egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // Maximize/fullscreen: konten terpusat max-width,
                    // tombol tidak melar (master 3.1).
                    centered_column(ui, 900.0, |ui| {
                        ui.heading(tr("Review Rekaman", "Recording Review"));
                        ui.label(&self.summary);
                        if ui
                            .small_button(if self.show_detail {
                                tr("Sembunyikan Detail", "Hide Details")
                            } else {
                                tr("Detail", "Details")
                            })
                            .clicked()
                        {
                            self.show_detail = !self.show_detail;
                        }
                        if self.show_detail {
                            ui.small(&self.detail);
                        }
                        if let Some(warning) = &self.mic_warning {
                            ui.colored_label(
                                warning_color(dark),
                                format!("{}: {warning}", tr("Peringatan", "Warning")),
                            );
                        }
                        ui.add_space(6.0);
                        // RC14: frame baru diunggah dengan `TextureHandle::set`
                        // (penyangga dipakai ulang). rc13 membuang texture dan
                        // membuat yang baru tiap frame: alokasi GPU per frame,
                        // sumber tersendat kedua.
                        if self.texture_dirty {
                            self.texture_dirty = false;
                            if let Some(thumb) = &self.thumbnail {
                                let image = eframe::egui::ColorImage::from_rgba_unmultiplied(
                                    [thumb.width as usize, thumb.height as usize],
                                    &thumb.rgba,
                                );
                                match &mut self.texture {
                                    Some(texture) => {
                                        texture.set(image, eframe::egui::TextureOptions::LINEAR);
                                    }
                                    None => {
                                        self.texture = Some(ctx.load_texture(
                                            "luke-capture-review-frame",
                                            image,
                                            eframe::egui::TextureOptions::LINEAR,
                                        ));
                                    }
                                }
                            }
                        }
                        // Panggung 16:9 bergaya pemutar video: latar hitam,
                        // gambar penuh, klik = putar/jeda.
                        let aspect = self
                            .thumbnail
                            .as_ref()
                            .map(|thumb| thumb.width as f32 / thumb.height.max(1) as f32)
                            .unwrap_or(16.0 / 9.0);
                        let stage_width = ui.available_width();
                        // egui 0.38: `InputState` tidak punya
                        // `screen_rect()`; namanya `viewport_rect`.
                        let screen_height = ctx.input(|input| input.viewport_rect().height());
                        let stage_height =
                            (stage_width / aspect).min((screen_height * 0.52).max(200.0));
                        let (stage_rect, stage_response) = ui.allocate_exact_size(
                            eframe::egui::vec2(stage_width, stage_height),
                            eframe::egui::Sense::click(),
                        );
                        {
                            let painter = ui.painter_at(stage_rect);
                            painter.rect_filled(stage_rect, 10.0, eframe::egui::Color32::BLACK);
                            if let (Some(texture), Some(thumb)) = (&self.texture, &self.thumbnail) {
                                let thumb_aspect = thumb.width as f32 / thumb.height.max(1) as f32;
                                let mut video_size = eframe::egui::vec2(
                                    stage_rect.width(),
                                    stage_rect.width() / thumb_aspect,
                                );
                                if video_size.y > stage_rect.height() {
                                    video_size = eframe::egui::vec2(
                                        stage_rect.height() * thumb_aspect,
                                        stage_rect.height(),
                                    );
                                }
                                let video_rect = eframe::egui::Rect::from_center_size(
                                    stage_rect.center(),
                                    video_size,
                                );
                                painter.image(
                                    texture.id(),
                                    video_rect,
                                    eframe::egui::Rect::from_min_max(
                                        eframe::egui::pos2(0.0, 0.0),
                                        eframe::egui::pos2(1.0, 1.0),
                                    ),
                                    eframe::egui::Color32::WHITE,
                                );
                            } else {
                                painter.text(
                                    stage_rect.center(),
                                    eframe::egui::Align2::CENTER_CENTER,
                                    tr("Memuat pratinjau...", "Loading preview..."),
                                    eframe::egui::FontId::proportional(15.0),
                                    eframe::egui::Color32::from_rgb(0x9C, 0xA3, 0xAF),
                                );
                            }
                        }
                        if stage_response.clicked() {
                            self.toggle_play();
                        }
                        ui.add_space(6.0);
                        if let Some(saved) = &self.saved_path {
                            ui.label(format!("{}: {}", tr("Tersimpan", "Saved"), saved.display()));
                        } else {
                            ui.label(format!(
                                "{}: {}",
                                tr(
                                    "Belum disimpan permanen (temp Review)",
                                    "Not saved permanently yet (Review temp)",
                                ),
                                self.temp_path.display()
                            ));
                        }
                        // Tepat satu baris "Tersimpan: <path>": status
                        // yang identik dengan baris itu tidak dirender lagi.
                        let saved_line = self.saved_path.as_ref().map(|saved| {
                            format!("{}: {}", tr("Tersimpan", "Saved"), saved.display())
                        });
                        if !self.status.is_empty() && Some(&self.status) != saved_line.as_ref() {
                            ui.label(&self.status);
                        }
                        // Bilah kontrol (rc14): tombol putar + waktu + satu
                        // slider selebar panggung. Tombol Putar besar tetap
                        // ada di baris aksi di bawah.
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let label = if self.playing {
                                "\u{275A}\u{275A}"
                            } else {
                                "\u{25B6}"
                            };
                            if ui
                                .add(
                                    eframe::egui::Button::new(
                                        eframe::egui::RichText::new(label).size(20.0),
                                    )
                                    .min_size(eframe::egui::vec2(52.0, 38.0)),
                                )
                                .on_hover_text(tr("Putar / jeda (Spasi)", "Play / pause (Space)"))
                                .clicked()
                            {
                                self.toggle_play();
                            }
                            ui.label(
                                eframe::egui::RichText::new(format!(
                                    "{} / {}",
                                    format_play_time(self.current_position()),
                                    format_play_time(self.duration)
                                ))
                                .monospace(),
                            );
                            ui.with_layout(
                                eframe::egui::Layout::right_to_left(eframe::egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button(tr("Pemutar Luar", "External Player"))
                                        .on_hover_text(tr(
                                            "Buka rekaman di pemutar video Windows",
                                            "Open the recording in the Windows video player",
                                        ))
                                        .clicked()
                                    {
                                        self.play_external();
                                    }
                                    let mut volume = self.volume_percent;
                                    if ui
                                        .add_sized(
                                            [96.0, 20.0],
                                            eframe::egui::Slider::new(&mut volume, 0..=200)
                                                .suffix("%"),
                                        )
                                        .changed()
                                    {
                                        self.volume_percent = volume;
                                        if let Some(audio) = &mut self.audio {
                                            audio.set_volume(volume);
                                        }
                                    }
                                    ui.label(tr("Volume", "Volume"));
                                },
                            );
                        });
                        let total_seconds = self.duration.as_secs_f32().max(0.1);
                        let mut slider_position = self.current_position().as_secs_f32();
                        let seek = ui.add_sized(
                            [ui.available_width(), 22.0],
                            eframe::egui::Slider::new(&mut slider_position, 0.0..=total_seconds)
                                .show_value(false),
                        );
                        if seek.changed() {
                            self.seek_to(Duration::from_secs_f32(slider_position.max(0.0)));
                        }
                        if let Some(error) = &self.play_error {
                            ui.colored_label(eframe::egui::Color32::RED, error);
                        }
                        ui.add_space(8.0);
                        let saved = self.saved_path.is_some();
                        // Tombol 4-state yang sama dengan Hub (master 3.4);
                        // disabled redup tegas, Salin Path hijau saat
                        // tersalin (master 3.3).
                        ui.horizontal_wrapped(|ui| {
                            let size = eframe::egui::vec2(168.0, 42.0);
                            if hub_button_state(
                                ui,
                                dark,
                                Some(HubIcon::Play),
                                if self.playing {
                                    tr("Jeda", "Pause")
                                } else {
                                    tr("Putar", "Play")
                                },
                                tr(
                                    "Putar rekaman di jendela ini",
                                    "Play the recording in this window",
                                ),
                                size,
                                0,
                                true,
                            )
                            .clicked()
                            {
                                self.toggle_play();
                            }
                            if hub_button_state(
                                ui,
                                dark,
                                Some(HubIcon::Edit),
                                tr("Edit / Potong Video", "Edit / Trim Video"),
                                tr("Buka editor video", "Open the video editor"),
                                size,
                                0,
                                true,
                            )
                            .clicked()
                            {
                                self.edit_trim();
                            }
                            if hub_button_state(
                                ui,
                                dark,
                                Some(HubIcon::Check),
                                tr("Simpan", "Save"),
                                tr("Simpan rekaman permanen", "Save the recording permanently"),
                                size,
                                1,
                                !saved,
                            )
                            .clicked()
                            {
                                self.save_primary();
                            }
                            if hub_button_state(
                                ui,
                                dark,
                                Some(HubIcon::Folder),
                                tr("Simpan Sebagai...", "Save As..."),
                                tr("Pilih lokasi simpan", "Choose where to save"),
                                size,
                                0,
                                true,
                            )
                            .clicked()
                            {
                                self.save_as();
                            }
                            let copied_active = self.copied.is_active(now_ms);
                            if hub_button_state(
                                ui,
                                dark,
                                Some(HubIcon::Copy),
                                self.copied.label_lang(
                                    now_ms,
                                    tr("Salin Path", "Copy Path"),
                                    ui_language(),
                                ),
                                tr(
                                    "Salin path file ke clipboard",
                                    "Copy the file path to the clipboard",
                                ),
                                size,
                                if copied_active { 3 } else { 0 },
                                true,
                            )
                            .clicked()
                            {
                                let path = self.current_path().display().to_string();
                                match copy_text_to_clipboard(&path) {
                                    Ok(()) => {
                                        self.copied.trigger(now_ms);
                                        self.status = tr(
                                            "✓ Path tersalin ke clipboard.",
                                            "✓ Path copied to clipboard.",
                                        )
                                        .to_string();
                                    }
                                    Err(error) => {
                                        self.copied.clear();
                                        self.status = format!(
                                            "{}: {error}",
                                            tr("Gagal menyalin path", "Failed to copy the path")
                                        );
                                    }
                                }
                            }
                            if hub_button_state(
                                ui,
                                dark,
                                Some(HubIcon::Quit),
                                tr("Buang", "Discard"),
                                tr("Buang rekaman temp", "Discard the temp recording"),
                                size,
                                2,
                                !saved,
                            )
                            .clicked()
                            {
                                self.discard();
                            }
                            if hub_button_state(
                                ui,
                                dark,
                                Some(HubIcon::Back),
                                tr("Kembali ke Hub", "Back to Hub"),
                                tr("Kembali ke Menu Utama", "Back to Main Menu"),
                                size,
                                0,
                                true,
                            )
                            .clicked()
                            {
                                self.back_to_hub();
                            }
                        });
                    });
                });
        });
        if self.finished {
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
        }
    }
}

fn format_play_time(position: Duration) -> String {
    let total = position.as_secs();
    format!("{:02}:{:02}", total / 60, total % 60)
}

/// Fallback Review bila egui/OpenGL gagal: dialog Win32 dengan aksi
/// yang sama (Putar, Edit/Trim, Simpan, Simpan Sebagai, Salin Path,
/// Buang, Kembali ke Hub) dan ringkasan validasi Source Reader.
fn review_fallback_dialog(
    temp_path: &Path,
    ask_save: bool,
    telemetry: &crate::telemetry::Telemetry,
    report: &Mp4FinalizeReport,
    mic_warning: Option<&str>,
) {
    let validation = &report.validation;
    let mut current = temp_path.to_path_buf();
    let mut saved = false;
    loop {
        let body = format!(
            "{}{}\n\n✓ {}\n{} {:.1} {}, {}x{}, {:.1} MB, audio {}.",
            mic_warning
                .map(|warning| format!("{}: {warning}\n\n", tr("Peringatan", "Warning")))
                .unwrap_or_default(),
            if saved {
                format!("{}:\n{}", tr("Tersimpan", "Saved"), current.display())
            } else {
                format!(
                    "{}:\n{}",
                    tr(
                        "Belum disimpan permanen (temp Review)",
                        "Not saved permanently yet (Review temp)",
                    ),
                    current.display()
                )
            },
            tr(
                "Rekaman selesai dan dapat diputar",
                "Recording finished and playable"
            ),
            tr("Durasi", "Duration"),
            validation.duration_seconds(),
            tr("detik", "seconds"),
            validation.video_width,
            validation.video_height,
            validation.file_bytes as f64 / 1_000_000.0,
            if validation.has_audio {
                tr("ada", "present")
            } else {
                tr("tidak ada", "none")
            },
        );
        // Salin Path (indeks 4) di dalam dialog: hijau
        // "✓ Tersalin!" + toast, dialog tetap terbuka (master 3.3).
        match action_dialog_with_copy(
            tr("Review Rekaman", "Recording Review"),
            &body,
            &[
                // Fallback Win32 tidak bisa inline: nama jujur.
                tr("Buka di Pemutar Luar", "Open in External Player"),
                tr("Edit / Potong Video", "Edit / Trim Video"),
                tr("Simpan", "Save"),
                tr("Simpan Sebagai...", "Save As..."),
                tr("Salin Path", "Copy Path"),
                tr("Buang", "Discard"),
                tr("Kembali ke Hub", "Back to Hub"),
            ],
            4,
            ActionCopy::Text(current.display().to_string()),
        ) {
            Some(0) => play_video_or_help(&current),
            Some(1) => {
                spawn_mode_args_list("--video-editor", &[&current.display().to_string()]);
                return;
            }
            Some(index @ (2 | 3)) => {
                // Simpan (2) menghormati opsi selalu-tanya lokasi;
                // Simpan Sebagai (3) selalu native Save As. Batal
                // dialog = tetap di Review, bukan simpan default.
                let ask = index == 3
                    || matches!(
                        super::review_save_decision(ask_save),
                        super::ReviewSaveDecision::AskLocation
                    );
                let chosen = if ask {
                    let default_name = current
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let initial =
                        last_save_dir_or(current.parent().unwrap_or_else(|| Path::new(".")));
                    save_as_dialog(
                        tr("Simpan Rekaman Sebagai", "Save Recording As"),
                        &initial,
                        &default_name,
                        "Video MP4 (*.mp4)",
                        "*.mp4",
                        "mp4",
                    )
                } else {
                    let output_dir =
                        crate::config::Config::load(&crate::config::default_config_path())
                            .unwrap_or_default()
                            .resolved_output_directory();
                    let stem = current
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    Some(crate::paths::unique_output_path(&output_dir, &stem, "mp4"))
                };
                if let Some(chosen) = chosen
                    && chosen != current
                {
                    match move_file_with_fallback(&current, &chosen) {
                        Ok(()) => {
                            write_sidecar(&chosen, telemetry);
                            current = chosen;
                            saved = true;
                            toast(
                                tr("Rekaman tersimpan", "Recording saved"),
                                &current.display().to_string(),
                            );
                        }
                        Err(error) => {
                            crate::logging::log(&format!("Review simpan gagal: {error}"));
                            toast(
                                "Luke Capture",
                                tr("Gagal menyimpan rekaman.", "Failed to save the recording."),
                            );
                        }
                    }
                }
            }
            Some(4) => match copy_text_to_clipboard(&current.display().to_string()) {
                Ok(()) => toast(
                    "Luke Capture",
                    tr("Path tersalin ke clipboard.", "Path copied to clipboard."),
                ),
                Err(error) => toast("Luke Capture", &error),
            },
            Some(5) => {
                if saved {
                    toast(
                        "Luke Capture",
                        tr(
                            "Rekaman sudah tersimpan permanen; Buang hanya untuk temp Review.",
                            "The recording is already saved permanently; Discard is only for Review temp.",
                        ),
                    );
                } else {
                    match std::fs::remove_file(&current) {
                        Ok(()) => {
                            toast("Luke Capture", tr("Rekaman dibuang", "Recording discarded"))
                        }
                        Err(error) => {
                            crate::logging::log(&format!("Review buang gagal: {error}"));
                        }
                    }
                    let _ = remove_empty_review_files(&crate::paths::review_temp_dir());
                    spawn_mode("--hub");
                    return;
                }
            }
            _ => {
                if !saved {
                    toast(
                        tr("Rekaman belum disimpan", "Recording not saved"),
                        &format!(
                            "{}: {}",
                            tr("Tetap di temp Review", "Kept in Review temp"),
                            current.display()
                        ),
                    );
                }
                let _ = remove_empty_review_files(&crate::paths::review_temp_dir());
                spawn_mode("--hub");
                return;
            }
        }
    }
}

/// Memutar video lewat pemutar default Windows (`ShellExecuteW`).
/// `explorer.exe <file>` selalu spawn sukses walau asosiasi pemutar
/// gagal ("Server execution failed" di Windows 10 LTSC debloat),
/// sehingga kegagalan tidak pernah terlihat; ShellExecute mengembalikan
/// kode <= 32 pada kegagalan dan dapat ditangani.
pub(crate) fn play_video(path: &Path) -> Result<(), String> {
    let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    let code = result.0 as isize;
    crate::logging::log(&format!("ShellExecuteW open {} -> {code}", path.display()));
    if code > 32 {
        Ok(())
    } else {
        Err(format!(
            "{} {code}, 0x{:08X})",
            tr(
                "ShellExecute gagal membuka pemutar default (HRESULT/kode",
                "ShellExecute failed to open the default player (HRESULT/code"
            ),
            code as u32
        ))
    }
}

/// Putar video; bila pemutar default gagal (termasuk "Server execution
/// failed"), tampilkan dialog bantuan dengan aksi Cek Validitas MP4
/// (Source Reader probe) dan Buka Folder, bukan toast generik.
fn play_video_or_help(path: &Path) {
    let Err(error) = play_video(path) else {
        return;
    };
    crate::logging::log(&format!("Video gagal diputar {}: {error}", path.display()));
    let body = format!(
        "{}\n\n{}\n\nFile:\n{}\n\n{error}",
        tr(
            "Pemutar default Windows gagal membuka file. Ini dapat terjadi pada pemutar Windows 10 LTSC yang di-debloat (\"Server execution failed\") dan tidak selalu berarti file rusak.",
            "The default Windows player failed to open the file. This can happen with a debloated Windows 10 LTSC player (\"Server execution failed\") and does not always mean the file is damaged.",
        ),
        tr(
            "Coba seret file ke browser Brave / VLC, atau klik Cek Validitas MP4 untuk memeriksa file langsung.",
            "Try dragging the file into the Brave browser / VLC, or click Check MP4 Validity to inspect the file directly.",
        ),
        path.display()
    );
    loop {
        match action_dialog(
            tr("Pemutar Default Gagal", "Default Player Failed"),
            &body,
            &[
                tr("Cek Validitas MP4", "Check MP4 Validity"),
                tr("Buka Folder", "Open Folder"),
                tr("Tutup", "Close"),
            ],
        ) {
            Some(0) => check_mp4_validity_dialog(path),
            Some(1) => {
                let select = crate::utils::explorer_select_argument(path);
                if let Err(error) = std::process::Command::new("explorer.exe")
                    .arg(select)
                    .spawn()
                {
                    crate::logging::log(&format!("Folder gagal dibuka: {error}"));
                }
            }
            _ => return,
        }
    }
}

/// Aksi Cek Validitas MP4: probe Source Reader yang sama dengan
/// validasi pasca-Stop (durasi, stream H.264, decode frame pertama).
/// Hasil dan kegagalan sama-sama menyertakan path lengkap; kegagalan
/// menyertakan tahap + HRESULT.
fn check_mp4_validity_dialog(path: &Path) {
    match validate_mp4(path) {
        Ok(validation) => {
            let body = format!(
                "{}\n\n{}\n\n{} {:.1} {}, {}x{}, {:.1} MB, audio {}.",
                tr(
                    "File MP4 valid dan frame pertama berhasil di-decode.",
                    "The MP4 file is valid and the first frame decoded successfully.",
                ),
                path.display(),
                tr("Durasi", "Duration"),
                validation.duration_seconds(),
                tr("detik", "seconds"),
                validation.video_width,
                validation.video_height,
                validation.file_bytes as f64 / 1_000_000.0,
                if validation.has_audio {
                    tr("ada", "present")
                } else {
                    tr("tidak ada", "none")
                }
            );
            let _ = action_dialog(
                tr("Cek Validitas MP4", "Check MP4 Validity"),
                &body,
                &[tr("Tutup", "Close")],
            );
        }
        Err(error) => {
            crate::logging::log(&format!(
                "Cek validitas MP4 gagal {}: {error}",
                path.display()
            ));
            let body = format!(
                "{}\n\n{}\n\n{error}",
                tr(
                    "File MP4 tidak lolos pemeriksaan Source Reader.",
                    "The MP4 file did not pass the Source Reader check.",
                ),
                path.display()
            );
            let _ = action_dialog(
                tr("Cek Validitas MP4", "Check MP4 Validity"),
                &body,
                &[tr("Tutup", "Close")],
            );
        }
    }
}

/// RC12 B14-N3: ukuran berkas parsial dalam satuan yang masuk akal.
/// Berkas 4 KB dulu tampil sebagai `0.0 MB`.
fn format_partial_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", (bytes as f64 / 1024.0).round() as u64)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub(crate) fn recover_partial_files(config: &Config) {
    // RC10 H-6: pindai folder hasil DAN temp Review, rekursif,
    // case-insensitive (.PARTIAL.MP4 ikut ditemukan).
    let mut stack = vec![
        config.resolved_output_directory(),
        crate::paths::review_temp_dir(),
    ];
    let mut found: Vec<PathBuf> = Vec::new();
    while let Some(directory) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|name| {
                name.to_string_lossy()
                    .to_lowercase()
                    .ends_with(".partial.mp4")
            }) {
                found.push(path);
            }
        }
    }
    found.sort();
    found.dedup();
    let mut prompt: Vec<(PathBuf, u64)> = Vec::new();
    for path in found {
        let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        match classify_partial_file(bytes) {
            // T7: parsial 0 byte tidak berisi apa pun dan tidak boleh
            // memblokir start rekaman; bersihkan otomatis + catat log.
            PartialFileAction::RemoveEmpty => match std::fs::remove_file(&path) {
                Ok(()) => crate::logging::log(&format!(
                    "File parsial 0 byte dibersihkan otomatis: {}",
                    path.display()
                )),
                Err(error) => crate::logging::log(&format!(
                    "File parsial 0 byte gagal dibersihkan {}: {error}",
                    path.display()
                )),
            },
            PartialFileAction::PromptRecovery => prompt.push((path, bytes)),
        }
    }
    if prompt.is_empty() {
        return;
    }
    prompt.sort();
    let listing = prompt
        .iter()
        .map(|(path, bytes)| format!("{}\n  ({})", path.display(), format_partial_size(*bytes)))
        .collect::<Vec<_>>()
        .join("\n");
    let body = format!(
        "{} {} {}:\n\n{listing}\n\n{}",
        tr("Ditemukan", "Found"),
        prompt.len(),
        tr(
            "rekaman parsial dari sesi sebelumnya",
            "partial recording(s) from a previous session",
        ),
        tr(
            "MP4 parsial Media Foundation tidak selalu dapat dibuka semua player tanpa FFmpeg. Hapus semua, lanjut rekam dan abaikan sementara, atau pulihkan menjadi .recovered.mp4.",
            "Media Foundation partial MP4s cannot always be opened by every player without FFmpeg. Delete all, continue recording and ignore for now, or recover as .recovered.mp4.",
        )
    );
    match action_dialog(
        tr("Pemulihan Rekaman Parsial", "Partial Recording Recovery"),
        &body,
        &[
            tr("Hapus Semua Parsial", "Delete All Partials"),
            tr("Lanjut Rekam", "Continue Recording"),
            tr("Pulihkan Jadi .recovered.mp4", "Recover as .recovered.mp4"),
        ],
    ) {
        Some(0) => {
            for (path, _) in &prompt {
                match std::fs::remove_file(path) {
                    Ok(()) => crate::logging::log(&format!(
                        "File parsial dihapus atas pilihan pengguna: {}",
                        path.display()
                    )),
                    Err(error) => crate::logging::log(&format!(
                        "File parsial gagal dihapus {}: {error}",
                        path.display()
                    )),
                }
            }
            toast(
                "Luke Capture",
                tr("Semua file parsial dihapus.", "All partial files deleted."),
            );
        }
        Some(2) => {
            for (path, _) in &prompt {
                let recovered = recovered_partial_path(path);
                match std::fs::rename(path, &recovered) {
                    Ok(()) => crate::logging::log(&format!(
                        "File parsial dipulihkan: {} -> {}",
                        path.display(),
                        recovered.display()
                    )),
                    Err(error) => crate::logging::log(&format!(
                        "Rekaman parsial gagal dipulihkan {}: {error}",
                        path.display()
                    )),
                }
            }
        }
        // Lanjut Rekam / dialog ditutup: parsial dibiarkan apa adanya,
        // rekaman baru tidak diblokir.
        _ => crate::logging::log(&format!(
            "{} file parsial dibiarkan, lanjut rekam",
            prompt.len()
        )),
    }
}

/// `recording-X.partial.mp4` -> `recording-X.recovered.mp4`.
fn recovered_partial_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let lower = name.to_lowercase();
    let stem = if lower.ends_with(".partial.mp4") {
        &name[..name.len() - ".partial.mp4".len()]
    } else {
        &name
    };
    path.with_file_name(format!("{stem}.recovered.mp4"))
}

// --- Recording toolbar (pill) -----------------------------------------------
// Custom-painted pill: red REC dot, tabular monospace timer, Mic/Suara
// green AKTIF / red struck-through MATI with level bars, drag
// handle. Layout in logical pixels, DPI-scaled so
// text never collides at 100-150%.

static TOOLBAR_STATE: std::sync::OnceLock<Arc<RecordState>> = std::sync::OnceLock::new();
/// Indeks tombol di bawah kursor / sedang ditekan (-1 = tidak ada),
/// untuk hover/pressed feedback toolbar (rc6 T6).
static TOOLBAR_HOVER: AtomicI32 = AtomicI32::new(-1);
static TOOLBAR_PRESSED: AtomicI32 = AtomicI32::new(-1);
/// Sampel laju drop untuk badge: (waktu sampel, total drop, terlihat).
static DROP_BADGE: Mutex<Option<(Instant, u64, bool)>> = Mutex::new(None);

/// Toolbar pill semi-transparan, auto-dim, tanpa tombol Zoom.
/// RC11: lebar TIDAK lagi tetap 420 — dihitung dari lebar teks
/// tombol terlebar (GetTextExtentPoint32W + padding) agar
/// Mic ON/OFF, Suara ON/OFF, Jeda, Stop, Buang tidak terpotong
/// di DPI 100/125/150% maupun bahasa EN.
const TOOLBAR_HEIGHT: i32 = 48;
/// Minimum left area: drag handle + REC dot + timer. The real
/// width is measured from the widest timer text ("100:00:00")
/// so recordings past 99 hours do not overflow (S0525).
const TOOLBAR_TIMER_MIN_WIDTH: i32 = 140;

/// Pure clamp of the toolbar position into a work area: the
/// pill expands left/up at the right/bottom edge instead of
/// leaving buttons off-screen (S0532/S0533). A pill wider than
/// the work area pins to its left edge.
fn clamp_toolbar_position(x: i32, y: i32, width: i32, height: i32, work: Rect) -> (i32, i32) {
    let max_x = (work.right() - width).max(work.x);
    let max_y = (work.bottom() - height).max(work.y);
    (x.clamp(work.x, max_x), y.clamp(work.y, max_y))
}

/// Work area of the monitor containing a point, else primary.
fn toolbar_work_area(center_x: i32, center_y: i32) -> Rect {
    let monitors = list_monitors().unwrap_or_default();
    monitors
        .iter()
        .find(|monitor| {
            let rect = monitor.work_rect;
            center_x >= rect.x
                && center_x < rect.right()
                && center_y >= rect.y
                && center_y < rect.bottom()
        })
        .or_else(|| monitors.iter().find(|monitor| monitor.primary))
        .or_else(|| monitors.first())
        .map(|monitor| monitor.work_rect)
        .unwrap_or(Rect::new(0, 0, 1280, 720))
}

#[derive(Clone, Copy, PartialEq)]
enum ToolbarButton {
    Pause,
    Stop,
    Discard,
    Microphone,
    SystemAudio,
    /// Lipat pill jadi hanya REC + timer; klik lagi untuk membuka.
    Collapse,
}

const TOOLBAR_BUTTON_COUNT: usize = 6;

/// Pill terlipat: hanya titik REC, timer, dan tombol buka.
static TOOLBAR_COLLAPSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

const TOOLBAR_BUTTON_ORDER: [ToolbarButton; TOOLBAR_BUTTON_COUNT] = [
    ToolbarButton::Pause,
    ToolbarButton::Stop,
    ToolbarButton::Discard,
    ToolbarButton::Microphone,
    ToolbarButton::SystemAudio,
    ToolbarButton::Collapse,
];

/// Tombol Mic/Suara menggambar titik status di kiri label, jadi
/// labelnya bergeser. Ruang itu WAJIB ikut dihitung saat mengukur
/// lebar; kalau tidak, label masuk ke tombol tetangga dan tertimpa
/// (teks terlihat terpotong pada 1366x768 DPI 96).
fn toolbar_button_has_dot(button: ToolbarButton) -> bool {
    matches!(
        button,
        ToolbarButton::Microphone | ToolbarButton::SystemAudio
    )
}

/// Lebar tetap tombol lipat (ikon chevron, tanpa teks).
const TOOLBAR_COLLAPSE_WIDTH: i32 = 34;

/// Kandidat label terlebar per tombol (semua keadaan), agar lebar
/// tidak berubah-ubah saat ON/OFF atau Jeda/Lanjut berganti.
fn toolbar_label_candidates(button: ToolbarButton) -> Vec<String> {
    match button {
        ToolbarButton::Pause => vec![
            tr("Jeda", "Pause").to_string(),
            tr("Lanjut", "Resume").to_string(),
        ],
        ToolbarButton::Stop => vec!["Stop".to_string()],
        ToolbarButton::Discard => vec![tr("Buang", "Discard").to_string()],
        ToolbarButton::Microphone => vec![
            "Mic ON".to_string(),
            "Mic OFF".to_string(),
            tr("Mic GAGAL", "Mic FAILED").to_string(),
        ],
        ToolbarButton::SystemAudio => vec![
            format!("{} ON", tr("Suara", "Audio")),
            format!("{} OFF", tr("Suara", "Audio")),
            format!("{} {}", tr("Suara", "Audio"), tr("GAGAL", "FAILED")),
        ],
        ToolbarButton::Collapse => vec![String::new()],
    }
}

fn toolbar_label(
    button: ToolbarButton,
    paused: bool,
    mic_on: bool,
    system_on: bool,
    mic_failed: bool,
    system_failed: bool,
) -> (String, Option<bool>) {
    match button {
        ToolbarButton::Pause => (
            if paused {
                tr("Lanjut", "Resume")
            } else {
                tr("Jeda", "Pause")
            }
            .to_string(),
            None,
        ),
        ToolbarButton::Stop => ("Stop".to_string(), None),
        ToolbarButton::Discard => (tr("Buang", "Discard").to_string(), None),
        ToolbarButton::Microphone => {
            if mic_failed && mic_on {
                (tr("Mic GAGAL", "Mic FAILED").to_string(), Some(false))
            } else {
                (
                    format!("Mic {}", if mic_on { "ON" } else { "OFF" }),
                    Some(mic_on),
                )
            }
        }
        ToolbarButton::SystemAudio => {
            if system_failed && system_on {
                (
                    format!("{} {}", tr("Suara", "Audio"), tr("GAGAL", "FAILED")),
                    Some(false),
                )
            } else {
                (
                    format!(
                        "{} {}",
                        tr("Suara", "Audio"),
                        if system_on { "ON" } else { "OFF" }
                    ),
                    Some(system_on),
                )
            }
        }
        ToolbarButton::Collapse => (String::new(), None),
    }
}

/// Layout cache key: DPI scale bits, collapsed state, and the
/// UI language (labels differ per language, S0524). Value:
/// (total width, timer width, button rects).
type ToolbarLayoutCache =
    Option<(u32, bool, u64, i32, i32, [(i32, i32); TOOLBAR_BUTTON_COUNT])>;
static TOOLBAR_LAYOUT: Mutex<ToolbarLayoutCache> = Mutex::new(None);

fn toolbar_language_key() -> u64 {
    // FNV-1a over the language tag; only a cache discriminator.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in ui_language().bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Measured text width with a per-character fallback when
/// GetTextExtentPoint32W fails, so a failed measurement widens
/// the button instead of clipping its label (S0523).
///
/// # Safety
/// `hdc` must be a live DC with the measuring font selected.
unsafe fn measure_text_width(hdc: HDC, label: &str, scale: f32) -> i32 {
    let wide: Vec<u16> = label.encode_utf16().collect();
    let mut extent = SIZE::default();
    // SAFETY: DC and font are the caller's, valid for this call;
    // the UTF-16 buffer lives until the call returns.
    let ok = unsafe { GetTextExtentPoint32W(hdc, &wide, &mut extent) }.as_bool();
    if ok && extent.cx > 0 {
        extent.cx
    } else {
        scaled((label.chars().count() as i32).max(1) * 8, scale)
    }
}

/// Button layout in physical pixels at a DPI scale. Returns
/// (total width, timer-area width, button rects). Widths are
/// measured from the widest label candidate per button.
fn toolbar_layout(
    scale: f32,
    collapsed: bool,
) -> (i32, i32, [(i32, i32); TOOLBAR_BUTTON_COUNT]) {
    let language_key = toolbar_language_key();
    if let Ok(cache) = TOOLBAR_LAYOUT.lock()
        && let Some((bits, cached_collapsed, cached_language, total, timer_width, rects)) = *cache
        && bits == scale.to_bits()
        && cached_collapsed == collapsed
        && cached_language == language_key
    {
        return (total, timer_width, rects);
    }
    let s = |value: i32| scaled(value, scale);
    let (_, timer_font, small_font) = toolbar_fonts(scale);
    // SAFETY: temporary screen DC for text measurement; fonts
    // are cache-owned, restored before the DC is released.
    let (timer_width, widths): (i32, Vec<i32>) = unsafe {
        let hdc = GetDC(None);
        // Timer area fits drag handle + REC + "100:00:00".
        let old_font = SelectObject(hdc, timer_font.into());
        let timer_text = measure_text_width(hdc, "100:00:00", scale);
        let timer_width = (s(42) + timer_text + s(8)).max(s(TOOLBAR_TIMER_MIN_WIDTH));
        SelectObject(hdc, small_font.into());
        let widths = TOOLBAR_BUTTON_ORDER
            .iter()
            .map(|button| {
                let text_width = toolbar_label_candidates(*button)
                    .iter()
                    .map(|label| measure_text_width(hdc, label, scale))
                    .max()
                    .unwrap_or(0);
                match button {
                    ToolbarButton::Collapse => s(TOOLBAR_COLLAPSE_WIDTH),
                    _ => {
                        let dot_room = if toolbar_button_has_dot(*button) {
                            s(24)
                        } else {
                            0
                        };
                        (text_width + s(20) + dot_room).max(s(52))
                    }
                }
            })
            .collect();
        SelectObject(hdc, old_font);
        let _ = ReleaseDC(None, hdc);
        (timer_width, widths)
    };
    let (total, rects) = if collapsed {
        let collapse_width = s(TOOLBAR_COLLAPSE_WIDTH);
        let mut rects = [(0, 0); TOOLBAR_BUTTON_COUNT];
        rects[TOOLBAR_BUTTON_COUNT - 1] = (timer_width, collapse_width);
        (timer_width + collapse_width + s(8), rects)
    } else {
        let mut rects = [(0, 0); TOOLBAR_BUTTON_COUNT];
        let mut x = timer_width;
        for (index, width) in widths.iter().enumerate() {
            rects[index] = (x, *width);
            x += width + s(4);
        }
        (x - s(4) + s(8), rects)
    };
    if let Ok(mut cache) = TOOLBAR_LAYOUT.lock() {
        *cache = Some((
            scale.to_bits(),
            collapsed,
            language_key,
            total,
            timer_width,
            rects,
        ));
    }
    (total, timer_width, rects)
}
/// Terakhir kursor berada di atas toolbar (auto-dim RC8 3.1).
static TOOLBAR_LAST_HOVER_MS: AtomicU64 = AtomicU64::new(0);
/// Alpha toolbar terakhir (RC10: repaint hanya saat berubah).
static TOOLBAR_ALPHA: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(235);
static TOOLBAR_LAST_SECOND: AtomicU64 = AtomicU64::new(0);
/// Last painted level/blink signature, so the 100 ms timer
/// repaints only when a level bar or the paused blink actually
/// changed (S0528: 1 s repaint aliased the VU).
static TOOLBAR_LAST_LEVEL_SIGNATURE: AtomicU64 = AtomicU64::new(0);

fn run_toolbar(state: Arc<RecordState>) {
    let _ = TOOLBAR_STATE.set(state.clone());
    // SAFETY: GDI: handle dibuat dan dibebaskan berpasangan di jalur ini; pointer piksel/DIB valid selama pemanggilan sinkron dan ukuran buffer sesuai dimensi bitmap.
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("LukeCaptureRecordToolbar");
        let class = WNDCLASSW {
            lpfnWndProc: Some(toolbar_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(COLORREF(0x0026_1F1B)),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&class);
        let scale = dpi_scale();
        let (width, _, _) = toolbar_layout(scale, TOOLBAR_COLLAPSED.load(Ordering::Relaxed));
        let height = scaled(TOOLBAR_HEIGHT, scale);
        let monitors = list_monitors().unwrap_or_default();
        let work = monitors
            .iter()
            .find(|monitor| monitor.primary)
            .or_else(|| monitors.first())
            .map(|monitor| monitor.work_rect)
            .unwrap_or(Rect::new(0, 0, 1280, 720));
        // Clamp into the work area: on a narrow screen the pill
        // starts at the left edge instead of off-screen (S0532).
        let (start_x, start_y) = clamp_toolbar_position(
            work.x + (work.width as i32 - width) / 2,
            work.y + scaled(24, scale),
            width,
            height,
            work,
        );
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            class_name,
            w!("Luke Capture - Merekam"),
            WS_POPUP | WS_VISIBLE,
            start_x,
            start_y,
            width,
            height,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            return;
        };
        let radius = height;
        let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, radius, radius);
        let _ = SetWindowRgn(hwnd, Some(region), true);
        // Semi-transparan; auto-dim sesudah 3 detik tanpa hover
        // diatur di WM_TIMER (RC8 3.1).
        TOOLBAR_LAST_HOVER_MS.store(unix_ms_now(), Ordering::Relaxed);
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 235, LWA_ALPHA);
        // Toolbar is excluded from captures so it never appears in the
        // recording. CI screenshot inspection opts out explicitly via
        // env var (never set in normal use) to photograph the toolbar.
        // Screenshot CI: LUKE_CAPTURE_TOOLBAR_CAPTURABLE=1 (lama)
        // atau LUKE_CAPTURE_CI_CAPTURABLE=1 (gabungan RC11).
        let capturable_for_ci = [
            "LUKE_CAPTURE_TOOLBAR_CAPTURABLE",
            "LUKE_CAPTURE_CI_CAPTURABLE",
        ]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|v| v == "1"));
        if !capturable_for_ci && supports_exclude_from_capture(windows_build_number()) {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        }
        // 100 ms: level bars track at 10 Hz, repaint only on change.
        let _ = SetTimer(Some(hwnd), 1, 100, None);
        let mut message = MSG::default();
        while !state.stop.load(Ordering::Relaxed) {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let _ = KillTimer(Some(hwnd), 1);
        let _ = DestroyWindow(hwnd);
    }
}

fn toolbar_button_index_at(x: i32, y: i32, scale: f32) -> Option<usize> {
    if y < scaled(4, scale) || y > scaled(TOOLBAR_HEIGHT - 4, scale) {
        return None;
    }
    let collapsed = TOOLBAR_COLLAPSED.load(Ordering::Relaxed);
    let (_, _, rects) = toolbar_layout(scale, collapsed);
    rects
        .iter()
        .enumerate()
        .position(|(index, (button_x, button_width))| {
            let is_collapse = TOOLBAR_BUTTON_ORDER[index] == ToolbarButton::Collapse;
            if collapsed && !is_collapse {
                return false;
            }
            x >= *button_x && x < button_x + button_width
        })
}

fn toolbar_button_at(x: i32, y: i32, scale: f32) -> Option<ToolbarButton> {
    toolbar_button_index_at(x, y, scale).map(|index| TOOLBAR_BUTTON_ORDER[index])
}

/// Ubah lebar pill saat lipat atau buka. Sudut kiri atas tetap,
/// jadi tombol tidak melompat di bawah kursor.
fn resize_toolbar(hwnd: HWND, scale: f32) {
    // SAFETY: hwnd milik proses ini; region baru dipakai SetWindowRgn
    // yang mengambil alih kepemilikannya.
    unsafe {
        let collapsed = TOOLBAR_COLLAPSED.load(Ordering::Relaxed);
        let (width, _, _) = toolbar_layout(scale, collapsed);
        let height = scaled(TOOLBAR_HEIGHT, scale);
        // Keep the whole pill inside the work area when it
        // expands near the right/bottom edge (S0533): the left
        // edge moves instead of buttons leaving the screen.
        let mut window = RECT::default();
        let _ = GetWindowRect(hwnd, &mut window);
        let work = toolbar_work_area(
            (window.left + window.right) / 2,
            (window.top + window.bottom) / 2,
        );
        let (x, y) = clamp_toolbar_position(window.left, window.top, width, height, work);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE,
        );
        let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, height, height);
        let _ = SetWindowRgn(hwnd, Some(region), true);
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}

// SAFETY: window proc toolbar rekam; state bersama lewat
// Arc<RecordState> atomik (TOOLBAR_STATE), sisanya thread_local/
// atomik. Handle GDI dibuat dan dihapus dalam paint yang sama.
unsafe extern "system" fn toolbar_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    unsafe {
        match message {
            WM_MOUSEMOVE => {
                TOOLBAR_LAST_HOVER_MS.store(unix_ms_now(), Ordering::Relaxed);
                // B07-N1: skala jendela ini, sama dengan paint.
                let scale = dpi_scale_for(hwnd);
                let x = (lparam.0 & 0xffff) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                let index = toolbar_button_index_at(x, y, scale)
                    .map(|index| index as i32)
                    .unwrap_or(-1);
                if TOOLBAR_HOVER.swap(index, Ordering::Relaxed) != index {
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut track);
                LRESULT(0)
            }
            // WM_MOUSELEAVE (0x02A3) ada di modul Controls yang tidak aktif.
            0x02A3 => {
                TOOLBAR_HOVER.store(-1, Ordering::Relaxed);
                TOOLBAR_PRESSED.store(-1, Ordering::Relaxed);
                let _ = InvalidateRect(Some(hwnd), None, true);
                LRESULT(0)
            }
            WM_SETCURSOR => {
                if TOOLBAR_HOVER.load(Ordering::Relaxed) >= 0 {
                    let _ = SetCursor(LoadCursorW(None, IDC_HAND).ok());
                    return LRESULT(1);
                }
                DefWindowProcW(hwnd, message, wparam, lparam)
            }
            WM_LBUTTONUP => {
                TOOLBAR_PRESSED.store(-1, Ordering::Relaxed);
                let _ = InvalidateRect(Some(hwnd), None, true);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let scale = dpi_scale_for(hwnd);
                let x = (lparam.0 & 0xffff) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                if toolbar_button_at(x, y, scale).is_none() {
                    // Seret dari area non-tombol mana pun (RC8 3.1).
                    let _ = ReleaseCapture();
                    let _ = SendMessageW(
                        hwnd,
                        WM_NCLBUTTONDOWN,
                        Some(WPARAM(HTCAPTION as usize)),
                        Some(LPARAM(0)),
                    );
                    return LRESULT(0);
                }
                TOOLBAR_PRESSED.store(
                    toolbar_button_index_at(x, y, scale)
                        .map(|index| index as i32)
                        .unwrap_or(-1),
                    Ordering::Relaxed,
                );
                if let (Some(state), Some(button)) =
                    (TOOLBAR_STATE.get(), toolbar_button_at(x, y, scale))
                {
                    match button {
                        ToolbarButton::Pause => state.toggle_pause(),
                        ToolbarButton::Stop => state.stop.store(true, Ordering::Relaxed),
                        ToolbarButton::Discard => {
                            state.discard.store(true, Ordering::Relaxed);
                            state.stop.store(true, Ordering::Relaxed);
                        }
                        ToolbarButton::Microphone => {
                            let value = !state.microphone.load(Ordering::Relaxed);
                            state.microphone.store(value, Ordering::Relaxed);
                        }
                        ToolbarButton::SystemAudio => {
                            let value = !state.system_audio.load(Ordering::Relaxed);
                            state.system_audio.store(value, Ordering::Relaxed);
                        }
                        ToolbarButton::Collapse => {
                            let collapsed = !TOOLBAR_COLLAPSED.load(Ordering::Relaxed);
                            TOOLBAR_COLLAPSED.store(collapsed, Ordering::Relaxed);
                            TOOLBAR_HOVER.store(-1, Ordering::Relaxed);
                            TOOLBAR_PRESSED.store(-1, Ordering::Relaxed);
                            resize_toolbar(hwnd, scale);
                        }
                    }
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_DISPLAYCHANGE => {
                // Keep the pill inside the (possibly smaller)
                // work area after a display change.
                let scale = dpi_scale_for(hwnd);
                if let Ok(mut cache) = TOOLBAR_LAYOUT.lock() {
                    *cache = None;
                }
                let (width, _, _) =
                    toolbar_layout(scale, TOOLBAR_COLLAPSED.load(Ordering::Relaxed));
                let height = scaled(TOOLBAR_HEIGHT, scale);
                let mut window = RECT::default();
                let _ = GetWindowRect(hwnd, &mut window);
                let work = toolbar_work_area(
                    (window.left + window.right) / 2,
                    (window.top + window.bottom) / 2,
                );
                let (x, y) =
                    clamp_toolbar_position(window.left, window.top, width, height, work);
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE,
                );
                let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, height, height);
                let _ = SetWindowRgn(hwnd, Some(region), true);
                let _ = InvalidateRect(Some(hwnd), None, true);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                // B07-N1/RC11: DPI berubah di tengah rekam ->
                // ukur ulang lebar dinamis, SetWindowPos ke rect
                // saran OS (posisi), dan buat ulang region pill.
                let dpi = (wparam.0 & 0xffff) as u32;
                let scale = if dpi == 0 {
                    dpi_scale_for(hwnd)
                } else {
                    (dpi as f32 / 96.0).clamp(1.0, 2.5)
                };
                if let Ok(mut cache) = TOOLBAR_LAYOUT.lock() {
                    *cache = None;
                }
                let (width, _, _) =
                    toolbar_layout(scale, TOOLBAR_COLLAPSED.load(Ordering::Relaxed));
                let height = scaled(TOOLBAR_HEIGHT, scale);
                let suggested = lparam.0 as *const RECT;
                let (x, y) = if suggested.is_null() {
                    (0, 0)
                } else {
                    // SAFETY: lparam WM_DPICHANGED menunjuk RECT
                    // saran OS yang valid selama pesan diproses.
                    ((*suggested).left, (*suggested).top)
                };
                let work = toolbar_work_area(x + width / 2, y + height / 2);
                let (x, y) = clamp_toolbar_position(x, y, width, height, work);
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE,
                );
                let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, height, height);
                let _ = SetWindowRgn(hwnd, Some(region), true);
                let _ = InvalidateRect(Some(hwnd), None, true);
                LRESULT(0)
            }
            WM_TIMER => {
                // Auto-dim: 235 saat hover/baru muncul, 150
                // sesudah 3 detik tanpa kursor di atas toolbar.
                // RC10 S098: SetLayeredWindowAttributes +
                // InvalidateRect hanya saat alpha berubah atau
                // detik timer berganti (bukan repaint 5 Hz).
                let idle_ms =
                    unix_ms_now().saturating_sub(TOOLBAR_LAST_HOVER_MS.load(Ordering::Relaxed));
                let alpha: u8 = if idle_ms > 3_000 { 150 } else { 235 };
                let second = unix_ms_now() / 1_000;
                let alpha_changed = TOOLBAR_ALPHA.swap(alpha, Ordering::Relaxed) != alpha;
                let second_changed = TOOLBAR_LAST_SECOND.swap(second, Ordering::Relaxed) != second;
                // Level bars + paused blink phase (600 ms) at
                // 10 Hz, but only repaint on a real change.
                let level_signature = TOOLBAR_STATE.get().map_or(0, |state| {
                    let mic = state.mic_peak.load(Ordering::Relaxed) as u64;
                    let system = state.system_peak.load(Ordering::Relaxed) as u64;
                    let blink = if state.paused.load(Ordering::Relaxed) {
                        (unix_ms_now() / 600) % 2
                    } else {
                        0
                    };
                    let failed = (state.mic_failed.load(Ordering::Relaxed) as u64) << 62
                        | (state.system_failed.load(Ordering::Relaxed) as u64) << 63;
                    mic | (system << 32) | (blink << 60) | failed
                });
                let level_changed =
                    TOOLBAR_LAST_LEVEL_SIGNATURE.swap(level_signature, Ordering::Relaxed)
                        != level_signature;
                if alpha_changed {
                    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
                }
                if alpha_changed || second_changed || level_changed {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_PAINT => {
                paint_toolbar(hwnd);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

thread_local! {
    static TOOLBAR_FONTS: std::cell::RefCell<Option<(u32, isize, isize, isize)>> =
        const { std::cell::RefCell::new(None) };
}

/// Font toolbar ter-cache; dibuat ulang hanya bila skala DPI
/// berubah (font lama dihapus saat diganti).
fn toolbar_fonts(scale: f32) -> (HFONT, HFONT, HFONT) {
    TOOLBAR_FONTS.with(|cache| {
        let mut cache = cache.borrow_mut();
        let key = scale.to_bits();
        if let Some((cached_key, font, timer, small)) = *cache
            && cached_key == key
        {
            return (
                HFONT(font as *mut core::ffi::c_void),
                HFONT(timer as *mut core::ffi::c_void),
                HFONT(small as *mut core::ffi::c_void),
            );
        }
        if let Some((_, font, timer, small)) = cache.take() {
            // SAFETY: handle font cache milik thread ini, tidak
            // sedang dipilih di DC mana pun saat diganti.
            unsafe {
                let _ = DeleteObject(HFONT(font as *mut core::ffi::c_void).into());
                let _ = DeleteObject(HFONT(timer as *mut core::ffi::c_void).into());
                let _ = DeleteObject(HFONT(small as *mut core::ffi::c_void).into());
            }
        }
        // SAFETY: segoe_font membuat HFONT baru milik pemanggil;
        // kepemilikan berpindah ke cache thread.
        let (font, timer, small) = unsafe {
            (
                segoe_font(10, 600, scale, false),
                segoe_font(13, 600, scale, true),
                segoe_font(10, 400, scale, false),
            )
        };
        *cache = Some((key, font.0 as isize, timer.0 as isize, small.0 as isize));
        (font, timer, small)
    })
}

thread_local! {
    /// Brush/pen cache for toolbar paint (S0530): the colour set
    /// is small and fixed, so objects are created once per
    /// colour/width on the toolbar thread instead of
    /// create/delete on every paint. Never deleted; bounded by
    /// the fixed palette below.
    static TOOLBAR_GDI_CACHE: std::cell::RefCell<Vec<(u32, i32, isize, isize)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// # Safety
/// Must be called on the toolbar thread; returned handles are
/// cache-owned and must not be deleted by the caller.
unsafe fn cached_brush_pen(color: COLORREF, pen_width: i32) -> (HBRUSH, HPEN) {
    TOOLBAR_GDI_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((_, _, brush, pen)) = cache
            .iter()
            .find(|(cached_color, cached_width, _, _)| {
                *cached_color == color.0 && *cached_width == pen_width
            })
        {
            return (
                HBRUSH(*brush as *mut core::ffi::c_void),
                HPEN(*pen as *mut core::ffi::c_void),
            );
        }
        // SAFETY: creating GDI objects for the cache; ownership
        // stays with the cache for the thread's lifetime.
        let (brush, pen) = unsafe {
            (
                CreateSolidBrush(color),
                CreatePen(PS_SOLID, pen_width.max(1), color),
            )
        };
        cache.push((color.0, pen_width, brush.0 as isize, pen.0 as isize));
        (brush, pen)
    })
}

fn paint_toolbar(hwnd: HWND) {
    // SAFETY: GDI: handle dibuat dan dibebaskan berpasangan di jalur ini; pointer piksel/DIB valid selama pemanggilan sinkron dan ukuran buffer sesuai dimensi bitmap.
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut paint);
        let scale = super::windows::dpi_scale_for(hwnd);
        let s = |value: i32| scaled(value, scale);
        let Some(state) = TOOLBAR_STATE.get() else {
            let _ = EndPaint(hwnd, &paint);
            return;
        };
        let paused = state.paused.load(Ordering::Relaxed);
        let mic_on = state.microphone.load(Ordering::Relaxed);
        let system_on = state.system_audio.load(Ordering::Relaxed);
        let mic_failed = state.mic_failed.load(Ordering::Relaxed);
        let system_failed = state.system_failed.load(Ordering::Relaxed);
        // Background card #1B1F26 with border #30363D.
        let (bg, _) = cached_brush_pen(COLORREF(0x0026_1F1B), 1);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let full = client;
        let _ = FillRect(hdc, &full, bg);
        let _ = SetBkMode(hdc, TRANSPARENT);
        // RC10 S098: font GDI di-cache per skala DPI di thread
        // toolbar (dulu dibuat+dihapus tiap paint).
        let (font, timer_font, small_font) = toolbar_fonts(scale);
        let old_font = SelectObject(hdc, font.into());

        // Drag handle dots.
        let (dot_brush, _) = cached_brush_pen(COLORREF(0x00E1_D5CB), 1);
        for row in 0..3 {
            for column in 0..2 {
                let cx = s(7) + column * s(6);
                let cy = s(15) + row * s(8);
                let dot = RECT {
                    left: cx,
                    top: cy,
                    right: cx + s(3),
                    bottom: cy + s(3),
                };
                let _ = FillRect(hdc, &dot, dot_brush);
            }
        }

        // REC dot + label (red #DC2626), blinking while paused.
        let blink_on = !paused || (unix_ms_now() / 600).is_multiple_of(2);
        if blink_on {
            let (rec_brush, pen) = cached_brush_pen(COLORREF(0x0026_26DC), 1);
            let old_brush = SelectObject(hdc, rec_brush.into());
            let old_pen = SelectObject(hdc, pen.into());
            let _ = Ellipse(hdc, s(24), s(10), s(36), s(22));
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
        }
        let _ = SetTextColor(hdc, COLORREF(0x0026_26DC));
        let rec_label: Vec<u16> = if paused { tr("JEDA", "PAUSED") } else { "REC" }
            .encode_utf16()
            .collect();
        SelectObject(hdc, small_font.into());
        let _ = TextOutW(hdc, s(24), s(26), &rec_label);

        // Tabular monospace timer.
        SelectObject(hdc, timer_font.into());
        let _ = SetTextColor(hdc, COLORREF(0x00F6_F4F3));
        let elapsed = state.active_elapsed().as_secs();
        let timer = format_record_timer(elapsed);
        let timer_wide: Vec<u16> = timer.encode_utf16().collect();
        let _ = TextOutW(hdc, s(42), s(9), &timer_wide);

        // Buttons.
        SelectObject(hdc, font.into());
        let hover = TOOLBAR_HOVER.load(Ordering::Relaxed);
        let pressed = TOOLBAR_PRESSED.load(Ordering::Relaxed);
        let collapsed = TOOLBAR_COLLAPSED.load(Ordering::Relaxed);
        let (_, timer_width, button_rects) = toolbar_layout(scale, collapsed);
        for (index, button) in TOOLBAR_BUTTON_ORDER.iter().enumerate() {
            let button = *button;
            // Terlipat: hanya tombol buka yang digambar.
            if collapsed && button != ToolbarButton::Collapse {
                continue;
            }
            let (button_x, button_width) = button_rects[index];
            let rect = RECT {
                left: button_x,
                top: s(4),
                right: button_x + button_width,
                bottom: s(TOOLBAR_HEIGHT - 4),
            };
            let (label, active) =
                toolbar_label(button, paused, mic_on, system_on, mic_failed, system_failed);
            let is_hover = hover == index as i32;
            let is_pressed = pressed == index as i32;
            let fill = match (button == ToolbarButton::Stop, is_pressed, is_hover) {
                (true, true, _) => COLORREF(0x001C_1CB9), // #B91C1C pressed
                (true, false, true) => COLORREF(0x0044_44EF), // #EF4444 hover
                (true, false, false) => COLORREF(0x0026_26DC), // #DC2626
                (false, true, _) => COLORREF(0x0013_0E0B), // #0B0E13 pressed
                (false, false, true) => COLORREF(0x0035_2A23), // #232A35 hover
                (false, false, false) => COLORREF(0x0017_1311), // #111317
            };
            let (brush, _) = cached_brush_pen(fill, 1);
            let old_brush = SelectObject(hdc, brush.into());
            let border_color = if is_hover || is_pressed {
                COLORREF(0x00E1_D5CB) // aksen terang saat hover/pressed
            } else {
                COLORREF(0x003D_3630)
            };
            let (_, border) = cached_brush_pen(border_color, 1);
            let old_pen = SelectObject(hdc, border.into());
            let _ = RoundRect(
                hdc,
                rect.left,
                rect.top,
                rect.right,
                rect.bottom,
                s(16),
                s(16),
            );
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            let text_color = match active {
                Some(true) => COLORREF(0x005E_C522),  // green #22C55E
                Some(false) => COLORREF(0x0026_26DC), // red #DC2626
                None => COLORREF(0x00F6_F4F3),
            };
            let _ = SetTextColor(hdc, text_color);
            // Ikon sederhana di atas label kecil.
            let icon_cx = (rect.left + rect.right) / 2;
            let icon_cy = rect.top + s(13);
            let (icon_brush, icon_pen) = cached_brush_pen(text_color, s(2).max(1));
            let old_icon_brush = SelectObject(hdc, icon_brush.into());
            let old_icon_pen = SelectObject(hdc, icon_pen.into());
            match button {
                ToolbarButton::Pause => {
                    if paused {
                        let points = [
                            POINT {
                                x: icon_cx - s(5),
                                y: icon_cy - s(7),
                            },
                            POINT {
                                x: icon_cx - s(5),
                                y: icon_cy + s(7),
                            },
                            POINT {
                                x: icon_cx + s(7),
                                y: icon_cy,
                            },
                        ];
                        let _ = Polygon(hdc, &points);
                    } else {
                        let _ = Rectangle(
                            hdc,
                            icon_cx - s(7),
                            icon_cy - s(7),
                            icon_cx - s(2),
                            icon_cy + s(7),
                        );
                        let _ = Rectangle(
                            hdc,
                            icon_cx + s(2),
                            icon_cy - s(7),
                            icon_cx + s(7),
                            icon_cy + s(7),
                        );
                    }
                }
                ToolbarButton::Stop => {
                    let _ = Rectangle(
                        hdc,
                        icon_cx - s(6),
                        icon_cy - s(6),
                        icon_cx + s(6),
                        icon_cy + s(6),
                    );
                }
                ToolbarButton::Discard => {
                    let _ = MoveToEx(hdc, icon_cx - s(6), icon_cy - s(6), None);
                    let _ = LineTo(hdc, icon_cx + s(6), icon_cy + s(6));
                    let _ = MoveToEx(hdc, icon_cx + s(6), icon_cy - s(6), None);
                    let _ = LineTo(hdc, icon_cx - s(6), icon_cy + s(6));
                }
                ToolbarButton::Microphone => {
                    let _ = Ellipse(
                        hdc,
                        icon_cx - s(4),
                        icon_cy - s(8),
                        icon_cx + s(4),
                        icon_cy + s(3),
                    );
                    let _ = MoveToEx(hdc, icon_cx, icon_cy + s(3), None);
                    let _ = LineTo(hdc, icon_cx, icon_cy + s(8));
                }
                ToolbarButton::Collapse => {
                    // Terlipat: chevron kanan (buka). Terbuka:
                    // chevron kiri (lipat).
                    let direction = if collapsed { 1 } else { -1 };
                    for offset in [0, s(4)] {
                        let tip = icon_cx + direction * (s(2) - offset);
                        let back = tip - direction * s(6);
                        let _ = MoveToEx(hdc, back, icon_cy - s(6), None);
                        let _ = LineTo(hdc, tip, icon_cy);
                        let _ = LineTo(hdc, back, icon_cy + s(6));
                    }
                }
                ToolbarButton::SystemAudio => {
                    let points = [
                        POINT {
                            x: icon_cx - s(7),
                            y: icon_cy - s(3),
                        },
                        POINT {
                            x: icon_cx - s(3),
                            y: icon_cy - s(3),
                        },
                        POINT {
                            x: icon_cx + s(3),
                            y: icon_cy - s(8),
                        },
                        POINT {
                            x: icon_cx + s(3),
                            y: icon_cy + s(8),
                        },
                        POINT {
                            x: icon_cx - s(3),
                            y: icon_cy + s(3),
                        },
                        POINT {
                            x: icon_cx - s(7),
                            y: icon_cy + s(3),
                        },
                    ];
                    let _ = Polygon(hdc, &points);
                }
            }
            SelectObject(hdc, old_icon_brush);
            SelectObject(hdc, old_icon_pen);
            // RC10: label tombol font kecil agar tidak terpotong
            // tepi bawah pill / tertimpa level bar (screenshot CI).
            SelectObject(hdc, small_font.into());
            // RC14: `text_y` dipakai juga oleh titik status di bawah,
            // jadi harus hidup di luar blok label.
            let text_y = rect.top + s(17);
            if !label.is_empty() {
                let mut wide: Vec<u16> = label.encode_utf16().collect();
                // RC14: DrawTextW memotong teks di dalam kotak tombol
                // sendiri. TextOutW tidak punya batas, jadi label
                // panjang menimpa tombol tetangga dan terlihat
                // terpotong.
                let inner_left = rect.left + if active.is_some() { s(14) } else { s(4) };
                let mut text_rect = RECT {
                    left: inner_left,
                    top: text_y,
                    right: rect.right - s(3),
                    bottom: rect.bottom - s(2),
                };
                let _ = DrawTextW(
                    hdc,
                    &mut wide,
                    &mut text_rect,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            // Titik status hijau (aktif) / merah (mati) Mic/Suara.
            if let Some(on) = active {
                let dot_color = if on {
                    COLORREF(0x005E_C522)
                } else {
                    COLORREF(0x0026_26DC)
                };
                let (dot_brush, dot_pen) = cached_brush_pen(dot_color, 1);
                let old_dot_brush = SelectObject(hdc, dot_brush.into());
                let old_dot_pen = SelectObject(hdc, dot_pen.into());
                let dot_cx = rect.left + s(8);
                let dot_cy = text_y + s(6);
                let _ = Ellipse(
                    hdc,
                    dot_cx - s(3),
                    dot_cy - s(3),
                    dot_cx + s(3),
                    dot_cy + s(3),
                );
                SelectObject(hdc, old_dot_brush);
                SelectObject(hdc, old_dot_pen);
            }
            // Level bar under Mic/Suara.
            let level = match button {
                ToolbarButton::Microphone => f32::from_bits(state.mic_peak.load(Ordering::Relaxed)),
                ToolbarButton::SystemAudio => {
                    f32::from_bits(state.system_peak.load(Ordering::Relaxed))
                }
                _ => -1.0,
            };
            if level >= 0.0 {
                let bar = RECT {
                    left: rect.left + s(8),
                    top: rect.bottom - s(4),
                    right: rect.right - s(8),
                    bottom: rect.bottom - s(2),
                };
                let (track, _) = cached_brush_pen(COLORREF(0x003D_3630), 1);
                let _ = FillRect(hdc, &bar, track);
                let filled = RECT {
                    right: bar.left
                        + ((bar.right - bar.left) as f32 * level.clamp(0.0, 1.0)) as i32,
                    ..bar
                };
                let (level_brush, _) = cached_brush_pen(COLORREF(0x005E_C522), 1);
                let _ = FillRect(hdc, &filled, level_brush);
            }
        }

        // Badge drop hanya bila laju drop nyata > 5 fps (rc6 T6),
        // dihitung dari delta counter per jendela ~1 detik.
        SelectObject(hdc, small_font.into());
        let _ = SetTextColor(hdc, COLORREF(0x00E1_D5CB));
        let dropped = state.dropped_count();
        let badge_visible = {
            let mut sample = DROP_BADGE
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            match *sample {
                None => {
                    *sample = Some((Instant::now(), dropped, false));
                    false
                }
                Some((since, previous, visible)) => {
                    let window = since.elapsed().as_secs_f64();
                    if window >= 1.0 {
                        let now_visible =
                            drop_badge_visible(dropped.saturating_sub(previous), window);
                        *sample = Some((Instant::now(), dropped, now_visible));
                        now_visible
                    } else {
                        visible
                    }
                }
            }
        };
        // Badges share the row under the timer without ever
        // overlapping each other or running into the Pause
        // button: each is measured, the mic badge starts after
        // the drop badge, and both clip to the timer area
        // (S0526).
        let badge_right = timer_width - s(4);
        let mut badge_x = s(42);
        if badge_visible {
            let text = format!("drop {dropped}");
            let text_width = measure_text_width(hdc, &text, scale);
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let mut rect = RECT {
                left: badge_x,
                top: s(30),
                right: badge_right,
                bottom: s(TOOLBAR_HEIGHT - 2),
            };
            let _ = DrawTextW(
                hdc,
                &mut wide,
                &mut rect,
                DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            badge_x += text_width + s(8);
        }
        if mic_on && !mic_failed && state.mic_silent.load(Ordering::Relaxed) {
            let _ = SetTextColor(hdc, COLORREF(0x000B_9EF5)); // amber #F59E0B
            let text = tr("Mic kosong!", "Mic silent!");
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let mut rect = RECT {
                left: badge_x.max(s(84)).min(badge_right),
                top: s(30),
                right: badge_right,
                bottom: s(TOOLBAR_HEIGHT - 2),
            };
            if rect.right > rect.left {
                let _ = DrawTextW(
                    hdc,
                    &mut wide,
                    &mut rect,
                    DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
            }
        }
        SelectObject(hdc, old_font);
        // Font cache tidak dihapus per paint (milik thread).
        let _ = EndPaint(hwnd, &paint);
    }
}

#[cfg(test)]
mod toolbar_layout_tests {
    use super::*;

    #[test]
    fn clamp_keeps_pill_inside_work_area() {
        let work = Rect::new(0, 0, 1366, 728);
        // Centred position unchanged.
        assert_eq!(
            clamp_toolbar_position(400, 24, 600, 48, work),
            (400, 24)
        );
        // Expansion near the right edge moves left, not off-screen.
        assert_eq!(
            clamp_toolbar_position(1200, 24, 600, 48, work),
            (766, 24)
        );
        // Bottom edge and negative origins clamp too.
        assert_eq!(
            clamp_toolbar_position(-50, 720, 600, 48, work),
            (0, 680)
        );
        // Wider than the work area pins to its left edge.
        assert_eq!(
            clamp_toolbar_position(100, 24, 2000, 48, work),
            (0, 24)
        );
        // Second monitor with a negative origin.
        let left = Rect::new(-1920, 0, 1920, 1040);
        assert_eq!(
            clamp_toolbar_position(-300, 10, 600, 48, left),
            (-600, 10)
        );
    }

    #[test]
    fn failed_sources_never_label_on() {
        let (label, active) = toolbar_label(ToolbarButton::Microphone, false, true, true, true, false);
        assert!(!label.contains("ON"), "{label}");
        assert_eq!(active, Some(false));
        let (label, active) =
            toolbar_label(ToolbarButton::SystemAudio, false, true, true, false, true);
        assert!(!label.ends_with("ON"), "{label}");
        assert_eq!(active, Some(false));
        // Healthy sources still read ON; disabled reads OFF even
        // when the device also failed.
        let (label, _) = toolbar_label(ToolbarButton::Microphone, false, true, true, false, false);
        assert_eq!(label, "Mic ON");
        let (label, _) = toolbar_label(ToolbarButton::Microphone, false, false, true, true, false);
        assert_eq!(label, "Mic OFF");
    }
}

#[cfg(test)]
mod rc12_partial_size_tests {
    use super::*;

    #[test]
    fn ukuran_kecil_tidak_menjadi_nol_megabyte() {
        assert_eq!(format_partial_size(0), "0 B");
        assert_eq!(format_partial_size(4096), "4 KB");
        assert_eq!(format_partial_size(999 * 1024), "999 KB");
        assert_eq!(format_partial_size(1024 * 1024), "1.0 MB");
        assert_eq!(format_partial_size(5 * 1024 * 1024), "5.0 MB");
    }
}
