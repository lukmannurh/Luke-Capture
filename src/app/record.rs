use super::windows::{
    action_dialog, append_zoom_marker, capture_gdi_cursor, clear_zoom_markers, dpi_scale,
    last_save_dir_or, list_monitors, load_ui_prefs, move_file_with_fallback, read_zoom_markers,
    run_countdown, save_as_dialog, scaled, segoe_font, spawn_mode, spawn_mode_args_list, toast,
    unix_ms_now, virtual_screen_rect,
};
use crate::audio::windows::WasapiCapture;
use crate::audio::{SourceSettings, f32_slice_to_i16, mix_system_and_microphone};
use crate::capture::windows::{VideoCaptureSession, windows_build_number};
use crate::capture::{FramePacer, RecordingPreset, supports_exclude_from_capture};
use crate::config::{Config, default_config_path};
use crate::encode::windows::Mp4Writer;
use crate::encode::{
    Mp4FinalizeReport, Mp4ValidationError, Nv12FrameCache, scale_bgra_nearest_into,
};
use crate::geometry::Rect;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

#[derive(Default)]
struct RecordState {
    stop: AtomicBool,
    discard: AtomicBool,
    paused: AtomicBool,
    system_audio: AtomicBool,
    microphone: AtomicBool,
    frames: AtomicU64,
    dropped: AtomicU64,
    /// Set when the countdown ends and recording actually starts; capture,
    /// audio, and the toolbar timer all share this instant as t=0.
    gate_open: Mutex<Option<Instant>>,
    gate_unix_ms: AtomicU64,
    mic_peak: AtomicU32,
    system_peak: AtomicU32,
    init_error: Mutex<Option<String>>,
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

    fn active_elapsed(&self, paused_total: Duration) -> Duration {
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
        nv12: Arc<[u8]>,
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
    let resolved = preset.resolve(rect.width, rect.height, Some(config.recording.fps));
    let output_dir = config.resolved_output_directory();
    std::fs::create_dir_all(&output_dir).map_err(|error| error.to_string())?;
    let stamp = crate::utils::timestamp_stem("%Y-%m-%d_%H-%M-%S");
    let partial = output_dir.join(format!("recording-{stamp}.partial.mp4"));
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
    let encoder = std::thread::spawn(move || -> Result<Mp4FinalizeReport, EncodeFailure> {
        let writer = Mp4Writer::new(
            &encoder_partial,
            resolved.width,
            resolved.height,
            resolved.fps,
            resolved.video_bitrate_bps,
            Some(resolved.audio_bitrate_bps),
        )
        .map_err(EncodeFailure::Message)?;
        while let Ok(packet) = receiver.recv() {
            match packet {
                Packet::Video {
                    nv12,
                    timestamp_hns,
                } => writer
                    .write_video_nv12_arc(nv12, timestamp_hns)
                    .map_err(EncodeFailure::Message)?,
                Packet::Audio { pcm, timestamp_hns } => writer
                    .write_audio_pcm16(&pcm, timestamp_hns)
                    .map_err(EncodeFailure::Message)?,
            }
        }
        // Finalize always reopens and validates the MP4; the report (or
        // the staged validation error) drives the result dialog.
        writer
            .finalize_validated()
            .map_err(EncodeFailure::Validation)
    });

    let capture_state = state.clone();
    let capture_sender = sender.clone();
    let include_cursor = config.include_cursor;
    let capture = std::thread::spawn(move || -> Result<(), String> {
        let (session, _backend) =
            match VideoCaptureSession::open(rect, include_cursor, capture_gdi_cursor) {
                Ok(opened) => opened,
                Err(error) => {
                    if let Ok(mut slot) = capture_state.init_error.lock() {
                        *slot = Some(error.clone());
                    }
                    return Err(error);
                }
            };
        if !capture_state.wait_for_gate() {
            return Ok(());
        }
        // RC5 pipeline: exact slot pacing (FramePacer), BGRA straight
        // from capture into a reused buffer, one NV12 conversion per
        // new frame (Nv12FrameCache), idle slots resend the cached Arc.
        let mut pacer = FramePacer::new(resolved.fps);
        let mut cache = Nv12FrameCache::new();
        let mut bgra: Vec<u8> = Vec::new();
        let mut scaled_bgra: Vec<u8> = Vec::new();
        let mut paused_total = Duration::ZERO;
        let mut pause_started: Option<Instant> = None;
        let mut capture_error_logged = false;
        while !capture_state.stop.load(Ordering::Relaxed) {
            if capture_state.paused.load(Ordering::Relaxed) {
                if pause_started.is_none() {
                    pause_started = Some(Instant::now());
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            if let Some(paused_at) = pause_started.take() {
                paused_total += paused_at.elapsed();
                // No catch-up burst after pause: next slot starts now.
                pacer.reset();
            }
            let active = capture_state.active_elapsed(paused_total);
            let Some(decision) = pacer.poll(active.as_nanos() as i64 / 100) else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            if decision.skipped_slots > 0 {
                capture_state
                    .dropped
                    .fetch_add(decision.skipped_slots, Ordering::Relaxed);
            }
            let frame: Option<Arc<[u8]>> = match session.next_frame_bgra_into(&mut bgra) {
                Ok(Some(info)) => {
                    capture_error_logged = false;
                    if info.width == resolved.width && info.height == resolved.height {
                        cache.convert_bgra(&bgra, info.stride, info.width, info.height)
                    } else if scale_bgra_nearest_into(
                        &bgra,
                        info.stride,
                        info.width,
                        info.height,
                        resolved.width,
                        resolved.height,
                        &mut scaled_bgra,
                    ) {
                        // Capture size != encoder size (preset scaling):
                        // nearest-scale BGRA once into the reused buffer,
                        // then the same single NV12 conversion.
                        cache.convert_bgra(
                            &scaled_bgra,
                            resolved.width as usize * 4,
                            resolved.width,
                            resolved.height,
                        )
                    } else {
                        None
                    }
                }
                // Desktop idle: resend the last converted NV12 frame.
                // Before the first frame there is nothing to send; the
                // next slot retries instead of writing black.
                Ok(None) => cache.reuse_idle(),
                Err(error) => {
                    // Monitor/device change: keep the timeline alive
                    // with the cached frame instead of panicking.
                    if !capture_error_logged {
                        crate::logging::log(&format!(
                            "Capture frame gagal, memakai frame terakhir: {error}"
                        ));
                        capture_error_logged = true;
                    }
                    capture_state.dropped.fetch_add(1, Ordering::Relaxed);
                    cache.reuse_idle()
                }
            };
            let Some(nv12) = frame else {
                if cache.dimensions().is_none() {
                    // No frame yet: do not burn slot 0, so the first
                    // real frame starts the video timeline at zero.
                    pacer.reset();
                    std::thread::sleep(Duration::from_millis(5));
                }
                continue;
            };
            let packet = Packet::Video {
                nv12,
                timestamp_hns: decision.timestamp_hns,
            };
            match capture_sender.try_send(packet) {
                Ok(()) => {
                    capture_state.frames.fetch_add(1, Ordering::Relaxed);
                }
                Err(mpsc::TrySendError::Full(_)) => {
                    capture_state.dropped.fetch_add(1, Ordering::Relaxed);
                }
                Err(mpsc::TrySendError::Disconnected(_)) => break,
            }
        }
        crate::logging::log(&format!(
            "record capture done conversions={} idle_reuses={} skipped_slots={}",
            cache.conversions(),
            cache.reuses(),
            pacer.skipped_total()
        ));
        Ok(())
    });

    let audio_state = state.clone();
    let audio_sender = sender.clone();
    let audio = std::thread::spawn(move || {
        // WASAPI opens during the countdown too.
        let system = WasapiCapture::system_loopback().ok();
        let microphone = WasapiCapture::microphone().ok();
        if !audio_state.wait_for_gate() {
            return;
        }
        let mut paused_total = Duration::ZERO;
        let mut pause_started: Option<Instant> = None;
        let mut frames_written: u64 = 0;
        while !audio_state.stop.load(Ordering::Relaxed) {
            if audio_state.paused.load(Ordering::Relaxed) {
                if pause_started.is_none() {
                    pause_started = Some(Instant::now());
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            if let Some(paused_at) = pause_started.take() {
                paused_total += paused_at.elapsed();
            }
            let system_samples = if audio_state.system_audio.load(Ordering::Relaxed) {
                system
                    .as_ref()
                    .and_then(|capture| capture.read_normalized().ok())
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let mic_samples = if audio_state.microphone.load(Ordering::Relaxed) {
                microphone
                    .as_ref()
                    .and_then(|capture| capture.read_normalized().ok())
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            audio_state
                .system_peak
                .store(peak_of(&system_samples).to_bits(), Ordering::Relaxed);
            audio_state
                .mic_peak
                .store(peak_of(&mic_samples).to_bits(), Ordering::Relaxed);
            let active = audio_state.active_elapsed(paused_total);
            let target_frames = (active.as_secs_f64() * 48_000.0) as u64;
            if target_frames > frames_written {
                let needed = (target_frames - frames_written).min(4_800) as usize;
                let mixed = mix_system_and_microphone(
                    Some(&system_samples),
                    Some(&mic_samples),
                    SourceSettings::UNITY,
                    SourceSettings::UNITY,
                );
                let mut stereo = vec![0.0f32; needed * 2];
                let available = mixed.len().min(stereo.len());
                stereo[..available].copy_from_slice(&mixed[..available]);
                let pcm16 = f32_slice_to_i16(&stereo);
                let mut pcm = Vec::with_capacity(pcm16.len() * 2);
                for sample in pcm16 {
                    pcm.extend_from_slice(&sample.to_le_bytes());
                }
                let timestamp = frames_written as i64 * 10_000_000 / 48_000;
                if audio_sender
                    .try_send(Packet::Audio {
                        pcm,
                        timestamp_hns: timestamp,
                    })
                    .is_ok()
                {
                    frames_written += needed as u64;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });

    let stop_event_state = state.clone();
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
        toast("Luke Capture", "Rekaman dibatalkan.");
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
        spawn_mode("--hub");
        return Err(format!("Capture gagal diinisialisasi: {error}"));
    }

    let toolbar_state = state.clone();
    let toolbar = std::thread::spawn(move || run_toolbar(toolbar_state));
    // Open the gate: recording starts now for every thread at once.
    state.gate_unix_ms.store(unix_ms_now(), Ordering::Relaxed);
    if let Ok(mut gate) = state.gate_open.lock() {
        *gate = Some(Instant::now());
    }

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
        clear_zoom_markers();
        toast("Luke Capture", "Rekaman dibuang");
        spawn_mode("--hub");
        return Ok(());
    }
    if let Err(error) = &capture_result {
        crate::logging::log(&format!("Thread capture berakhir dengan error: {error}"));
    }
    let report = match encoder_result {
        Ok(report) => report,
        Err(EncodeFailure::Validation(error)) => {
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
            spawn_mode("--hub");
            return Err(format!(
                "{message}\nFile parsial dipertahankan: {}",
                partial.display()
            ));
        }
    };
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

    let mut current_path = final_path.clone();
    if ask_save {
        let default_name = final_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let initial = last_save_dir_or(&output_dir);
        match save_as_dialog(
            "Simpan Rekaman Sebagai",
            &initial,
            &default_name,
            "Video MP4 (*.mp4)",
            "*.mp4",
            "mp4",
        ) {
            Some(chosen) => {
                move_file_with_fallback(&partial, &chosen)?;
                current_path = chosen;
            }
            None => {
                // Cancel is not an error: keep the default location.
                move_file_with_fallback(&partial, &final_path)?;
            }
        }
    } else {
        move_file_with_fallback(&partial, &final_path)?;
    }
    write_sidecar(&current_path, &telemetry);
    toast("Rekaman tersimpan", &current_path.display().to_string());
    record_result_dialog(&mut current_path, &telemetry, &report);
    Ok(())
}

fn peak_of(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
        .clamp(0.0, 1.0)
}

fn sidecar_path(video_path: &Path) -> PathBuf {
    video_path.with_extension("lcmeta.json")
}

fn write_sidecar(video_path: &Path, telemetry: &crate::telemetry::Telemetry) {
    let path = sidecar_path(video_path);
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
        "Rekaman gagal divalidasi.\n\n{error}\n\nFile parsial tetap disimpan untuk pemulihan:\n{}\n\nLog: {}",
        partial.display(),
        crate::logging::log_path().display()
    );
    loop {
        match action_dialog(
            "Rekaman Gagal Divalidasi",
            &body,
            &["Buka Log", "Buka Folder", "Kembali ke Hub"],
        ) {
            Some(0) => {
                let log_path = crate::logging::log_path();
                if let Err(error) = std::process::Command::new("explorer.exe")
                    .arg(&log_path)
                    .spawn()
                {
                    crate::logging::log(&format!("Log gagal dibuka: {error}"));
                    toast("Luke Capture", "Gagal membuka log.");
                }
            }
            Some(1) => {
                let select = format!("/select,{}", partial.display());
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

/// Record finished: Putar Video / Simpan Sebagai... / Edit Video /
/// Buka Folder / Kembali ke Hub. The body carries the finalize/
/// validation report read back from the file itself.
fn record_result_dialog(
    current_path: &mut PathBuf,
    telemetry: &crate::telemetry::Telemetry,
    report: &Mp4FinalizeReport,
) {
    let validation = &report.validation;
    let summary = format!(
        "Durasi {:.1} detik, {}x{}, {:.1} MB, audio {}, encoder {}.\nFrame video {}, duplikat dibuang {}, silence {}.",
        validation.duration_seconds(),
        validation.video_width,
        validation.video_height,
        validation.file_bytes as f64 / 1_000_000.0,
        if validation.has_audio {
            match (validation.audio_sample_rate, validation.audio_channels) {
                (Some(rate), Some(channels)) => format!("AAC {rate} Hz {channels} kanal"),
                _ => "ada".to_string(),
            }
        } else {
            "tidak ada".to_string()
        },
        report.encoder_mode.name(),
        report.video_frames_written,
        report.dropped_duplicate_video_frames,
        report.silence_frames_written,
    );
    loop {
        let body = format!(
            "Rekaman tersimpan:\n{}\n\n{summary}",
            current_path.display()
        );
        match action_dialog(
            "Rekaman Selesai",
            &body,
            &[
                "Putar Video",
                "Simpan Sebagai...",
                "Edit Video",
                "Buka Folder",
                "Kembali ke Hub",
            ],
        ) {
            Some(0) => {
                if let Err(error) = std::process::Command::new("explorer.exe")
                    .arg(&*current_path)
                    .spawn()
                {
                    crate::logging::log(&format!("Video gagal diputar: {error}"));
                    toast("Luke Capture", "Gagal memutar video.");
                }
            }
            Some(1) => {
                let default_name = current_path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let initial =
                    last_save_dir_or(current_path.parent().unwrap_or_else(|| Path::new(".")));
                if let Some(chosen) = save_as_dialog(
                    "Simpan Rekaman Sebagai",
                    &initial,
                    &default_name,
                    "Video MP4 (*.mp4)",
                    "*.mp4",
                    "mp4",
                ) && chosen != *current_path
                {
                    let old_sidecar = sidecar_path(current_path);
                    match move_file_with_fallback(current_path, &chosen) {
                        Ok(()) => {
                            if old_sidecar.exists()
                                && let Err(error) =
                                    move_file_with_fallback(&old_sidecar, &sidecar_path(&chosen))
                            {
                                crate::logging::log(&format!(
                                    "Sidecar zoom gagal dipindah: {error}"
                                ));
                                write_sidecar(&chosen, telemetry);
                            }
                            *current_path = chosen;
                            toast("Rekaman tersimpan", &current_path.display().to_string());
                        }
                        Err(error) => {
                            crate::logging::log(&format!("Simpan Sebagai gagal: {error}"));
                            toast("Luke Capture", "Gagal menyimpan rekaman ke lokasi baru.");
                        }
                    }
                }
                // Cancel: keep current path, dialog shows again.
            }
            Some(2) => {
                spawn_mode_args_list("--video-editor", &[&current_path.display().to_string()]);
                return;
            }
            Some(3) => {
                let select = format!("/select,{}", current_path.display());
                if let Err(error) = std::process::Command::new("explorer.exe")
                    .arg(select)
                    .spawn()
                {
                    crate::logging::log(&format!("Folder gagal dibuka: {error}"));
                }
            }
            Some(4) => {
                spawn_mode("--hub");
                return;
            }
            _ => return,
        }
    }
}

fn recover_partial_files(config: &Config) {
    let directory = config.resolved_output_directory();
    let Ok(entries) = std::fs::read_dir(&directory) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".partial.mp4"))
        {
            unsafe {
                let message = format!(
                    "Ditemukan rekaman parsial:\n{}\n\nMP4 parsial Media Foundation tidak selalu dapat dibuka semua player tanpa FFmpeg.\n\nPilih Yes untuk mengganti nama menjadi .recovered.mp4, No untuk membiarkannya.",
                    path.display()
                );
                let wide: Vec<u16> = message.encode_utf16().chain([0]).collect();
                let choice = MessageBoxW(
                    None,
                    PCWSTR(wide.as_ptr()),
                    w!("Luke Capture - Pemulihan Rekaman"),
                    MB_YESNO | MB_ICONWARNING,
                );
                if choice == IDYES {
                    let recovered = path.with_extension("recovered.mp4");
                    if let Err(error) = std::fs::rename(&path, &recovered) {
                        crate::logging::log(&format!("Rekaman parsial gagal dipulihkan: {error}"));
                    }
                }
            }
        }
    }
}

// --- Recording toolbar (pill) -----------------------------------------------
// Custom-painted pill: red REC dot, tabular monospace timer, Mic/Suara
// green AKTIF / red struck-through MATI with level bars, Zoom button
// (Ctrl+Shift+Z), drag handle. Layout in logical pixels, DPI-scaled so
// text never collides at 100-150%.

static TOOLBAR_STATE: std::sync::OnceLock<Arc<RecordState>> = std::sync::OnceLock::new();

const TOOLBAR_WIDTH: i32 = 856;
const TOOLBAR_HEIGHT: i32 = 56;

#[derive(Clone, Copy, PartialEq)]
enum ToolbarButton {
    Pause,
    Stop,
    Discard,
    Microphone,
    SystemAudio,
    Zoom,
}

/// (button, x, width) in logical pixels.
const TOOLBAR_BUTTONS: [(ToolbarButton, i32, i32); 6] = [
    (ToolbarButton::Pause, 196, 104),
    (ToolbarButton::Stop, 308, 104),
    (ToolbarButton::Discard, 420, 80),
    (ToolbarButton::Microphone, 508, 128),
    (ToolbarButton::SystemAudio, 644, 112),
    (ToolbarButton::Zoom, 764, 80),
];

fn run_toolbar(state: Arc<RecordState>) {
    let _ = TOOLBAR_STATE.set(state.clone());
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
        let width = scaled(TOOLBAR_WIDTH, scale);
        let height = scaled(TOOLBAR_HEIGHT, scale);
        let monitors = list_monitors().unwrap_or_default();
        let work = monitors
            .iter()
            .find(|monitor| monitor.primary)
            .or_else(|| monitors.first())
            .map(|monitor| monitor.work_rect)
            .unwrap_or(Rect::new(0, 0, 1280, 720));
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("Luke Capture - Merekam"),
            WS_POPUP | WS_VISIBLE,
            work.x + (work.width as i32 - width) / 2,
            work.y + scaled(24, scale),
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
        if supports_exclude_from_capture(windows_build_number()) {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        }
        let _ = SetTimer(Some(hwnd), 1, 200, None);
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

fn toolbar_button_at(x: i32, y: i32, scale: f32) -> Option<ToolbarButton> {
    if y < scaled(8, scale) || y > scaled(TOOLBAR_HEIGHT - 8, scale) {
        return None;
    }
    TOOLBAR_BUTTONS
        .iter()
        .find(|(_, button_x, button_width)| {
            x >= scaled(*button_x, scale) && x < scaled(button_x + button_width, scale)
        })
        .map(|(button, _, _)| *button)
}

unsafe extern "system" fn toolbar_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_LBUTTONDOWN => {
                let scale = dpi_scale();
                let x = (lparam.0 & 0xffff) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                if x < scaled(28, scale) {
                    // Drag handle: let Windows move the pill.
                    let _ = ReleaseCapture();
                    let _ = SendMessageW(
                        hwnd,
                        WM_NCLBUTTONDOWN,
                        Some(WPARAM(HTCAPTION as usize)),
                        Some(LPARAM(0)),
                    );
                    return LRESULT(0);
                }
                if let (Some(state), Some(button)) =
                    (TOOLBAR_STATE.get(), toolbar_button_at(x, y, scale))
                {
                    match button {
                        ToolbarButton::Pause => {
                            let paused = !state.paused.load(Ordering::Relaxed);
                            state.paused.store(paused, Ordering::Relaxed);
                        }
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
                        ToolbarButton::Zoom => match append_zoom_marker() {
                            Ok(()) => {
                                std::thread::spawn(|| {
                                    toast("Luke Capture", "Penanda zoom dicatat.")
                                });
                            }
                            Err(error) => {
                                crate::logging::log(&format!(
                                    "Penanda zoom gagal dicatat: {error}"
                                ));
                                std::thread::spawn(|| {
                                    toast("Luke Capture", "Penanda zoom gagal dicatat.")
                                });
                            }
                        },
                    }
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
                LRESULT(0)
            }
            WM_TIMER => {
                let _ = InvalidateRect(Some(hwnd), None, true);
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

fn paint_toolbar(hwnd: HWND) {
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut paint);
        let scale = dpi_scale();
        let s = |value: i32| scaled(value, scale);
        let Some(state) = TOOLBAR_STATE.get() else {
            let _ = EndPaint(hwnd, &paint);
            return;
        };
        let paused = state.paused.load(Ordering::Relaxed);
        let mic_on = state.microphone.load(Ordering::Relaxed);
        let system_on = state.system_audio.load(Ordering::Relaxed);
        // Background card #1B1F26 with border #30363D.
        let bg = CreateSolidBrush(COLORREF(0x0026_1F1B));
        let full = RECT {
            left: 0,
            top: 0,
            right: s(TOOLBAR_WIDTH),
            bottom: s(TOOLBAR_HEIGHT),
        };
        let _ = FillRect(hdc, &full, bg);
        let _ = DeleteObject(bg.into());
        let _ = SetBkMode(hdc, TRANSPARENT);
        let font = segoe_font(14, 600, scale, false);
        let timer_font = segoe_font(16, 600, scale, true);
        let small_font = segoe_font(12, 400, scale, false);
        let old_font = SelectObject(hdc, font.into());

        // Drag handle dots.
        let dot_brush = CreateSolidBrush(COLORREF(0x00E1_D5CB));
        for row in 0..3 {
            for column in 0..2 {
                let cx = s(12) + column * s(7);
                let cy = s(18) + row * s(9);
                let dot = RECT {
                    left: cx,
                    top: cy,
                    right: cx + s(3),
                    bottom: cy + s(3),
                };
                let _ = FillRect(hdc, &dot, dot_brush);
            }
        }
        let _ = DeleteObject(dot_brush.into());

        // REC dot + label (red #DC2626), blinking while paused.
        let blink_on = !paused || (unix_ms_now() / 600).is_multiple_of(2);
        if blink_on {
            let rec_brush = CreateSolidBrush(COLORREF(0x0026_26DC));
            let old_brush = SelectObject(hdc, rec_brush.into());
            let pen = CreatePen(PS_SOLID, 1, COLORREF(0x0026_26DC));
            let old_pen = SelectObject(hdc, pen.into());
            let _ = Ellipse(hdc, s(36), s(20), s(52), s(36));
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            let _ = DeleteObject(rec_brush.into());
            let _ = DeleteObject(pen.into());
        }
        let _ = SetTextColor(hdc, COLORREF(0x0026_26DC));
        let rec_label: Vec<u16> = if paused { "JEDA" } else { "REC" }.encode_utf16().collect();
        let _ = TextOutW(hdc, s(58), s(18), &rec_label);

        // Tabular monospace timer.
        SelectObject(hdc, timer_font.into());
        let _ = SetTextColor(hdc, COLORREF(0x00F6_F4F3));
        let elapsed = state.active_elapsed(Duration::ZERO).as_secs();
        let timer = format!(
            "{:02}:{:02}:{:02}",
            elapsed / 3600,
            elapsed / 60 % 60,
            elapsed % 60
        );
        let timer_wide: Vec<u16> = timer.encode_utf16().collect();
        let _ = TextOutW(hdc, s(104), s(16), &timer_wide);

        // Buttons.
        SelectObject(hdc, font.into());
        for (button, button_x, button_width) in TOOLBAR_BUTTONS {
            let rect = RECT {
                left: s(button_x),
                top: s(8),
                right: s(button_x + button_width),
                bottom: s(TOOLBAR_HEIGHT - 8),
            };
            let (label, active): (String, Option<bool>) = match button {
                ToolbarButton::Pause => (if paused { "Lanjut" } else { "Jeda" }.to_string(), None),
                ToolbarButton::Stop => ("Berhenti".to_string(), None),
                ToolbarButton::Discard => ("Buang".to_string(), None),
                ToolbarButton::Microphone => (
                    format!("Mikrofon {}", if mic_on { "AKTIF" } else { "MATI" }),
                    Some(mic_on),
                ),
                ToolbarButton::SystemAudio => (
                    format!("Suara {}", if system_on { "AKTIF" } else { "MATI" }),
                    Some(system_on),
                ),
                ToolbarButton::Zoom => ("Zoom".to_string(), None),
            };
            let fill = if button == ToolbarButton::Stop {
                COLORREF(0x0026_26DC)
            } else {
                COLORREF(0x0017_1311)
            };
            let brush = CreateSolidBrush(fill);
            let old_brush = SelectObject(hdc, brush.into());
            let border = CreatePen(PS_SOLID, 1, COLORREF(0x003D_3630));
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
            let _ = DeleteObject(brush.into());
            let _ = DeleteObject(border.into());
            let text_color = match active {
                Some(true) => COLORREF(0x005E_C522),  // green #22C55E
                Some(false) => COLORREF(0x0026_26DC), // red #DC2626
                None => COLORREF(0x00F6_F4F3),
            };
            let _ = SetTextColor(hdc, text_color);
            let wide: Vec<u16> = label.encode_utf16().collect();
            let mut extent = SIZE::default();
            let _ = GetTextExtentPoint32W(hdc, &wide, &mut extent);
            let text_x = rect.left + (rect.right - rect.left - extent.cx) / 2;
            let text_y = rect.top + (rect.bottom - rect.top - extent.cy) / 2 - s(4);
            let _ = TextOutW(hdc, text_x, text_y, &wide);
            // Struck-through for MATI.
            if active == Some(false) {
                let pen = CreatePen(PS_SOLID, s(2).max(1), COLORREF(0x0026_26DC));
                let old_pen = SelectObject(hdc, pen.into());
                let mid_y = text_y + extent.cy / 2;
                let _ = MoveToEx(hdc, text_x - s(2), mid_y, None);
                let _ = LineTo(hdc, text_x + extent.cx + s(2), mid_y);
                SelectObject(hdc, old_pen);
                let _ = DeleteObject(pen.into());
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
                    left: rect.left + s(10),
                    top: rect.bottom - s(9),
                    right: rect.right - s(10),
                    bottom: rect.bottom - s(5),
                };
                let track = CreateSolidBrush(COLORREF(0x003D_3630));
                let _ = FillRect(hdc, &bar, track);
                let _ = DeleteObject(track.into());
                let filled = RECT {
                    right: bar.left
                        + ((bar.right - bar.left) as f32 * level.clamp(0.0, 1.0)) as i32,
                    ..bar
                };
                let level_brush = CreateSolidBrush(COLORREF(0x005E_C522));
                let _ = FillRect(hdc, &filled, level_brush);
                let _ = DeleteObject(level_brush.into());
            }
        }

        // Dropped-frame counter, caption size.
        SelectObject(hdc, small_font.into());
        let _ = SetTextColor(hdc, COLORREF(0x00E1_D5CB));
        let dropped = state.dropped.load(Ordering::Relaxed);
        if dropped > 0 {
            let text = format!("drop {dropped}");
            let wide: Vec<u16> = text.encode_utf16().collect();
            let _ = TextOutW(hdc, s(104), s(38), &wide);
        }
        SelectObject(hdc, old_font);
        let _ = DeleteObject(font.into());
        let _ = DeleteObject(timer_font.into());
        let _ = DeleteObject(small_font.into());
        let _ = EndPaint(hwnd, &paint);
    }
}
