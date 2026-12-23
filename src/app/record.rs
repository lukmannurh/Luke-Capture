use super::windows::{capture_gdi_cursor, list_monitors, toast, virtual_screen_rect};
use crate::audio::windows::WasapiCapture;
use crate::audio::{SourceSettings, f32_slice_to_i16, mix_system_and_microphone};
use crate::capture::windows::{VideoCaptureSession, windows_build_number};
use crate::capture::{RecordingPreset, supports_exclude_from_capture};
use crate::config::{Config, default_config_path};
use crate::encode::rgba_to_nv12;
use crate::encode::windows::Mp4Writer;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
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
    started: AtomicU64,
}

enum Packet {
    Video { nv12: Vec<u8>, timestamp_hns: i64 },
    Audio { pcm: Vec<u8>, timestamp_hns: i64 },
}

pub fn run_record() -> Result<(), String> {
    unsafe {
        let event = CreateEventW(None, true, false, w!("Local\\LukeCapture.RecordStop"))
            .map_err(|error| error.to_string())?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
            return Ok(());
        }
        let result = run_record_inner();
        let _ = CloseHandle(event);
        result
    }
}

fn run_record_inner() -> Result<(), String> {
    let config = Config::load(&default_config_path()).unwrap_or_default();
    recover_partial_files(&config);
    if config.recording.countdown_seconds > 0 {
        for remaining in (1..=config.recording.countdown_seconds).rev() {
            toast("Luke Capture", &format!("Merekam dalam {remaining}..."));
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    let rect = virtual_screen_rect()?;
    let preset = RecordingPreset::parse(&config.recording.preset).unwrap_or(RecordingPreset::Hemat);
    let resolved = preset.resolve(rect.width, rect.height, Some(config.recording.fps));
    let output_dir = config.resolved_output_directory();
    std::fs::create_dir_all(&output_dir).map_err(|error| error.to_string())?;
    let stamp = crate::utils::timestamp_stem("%Y-%m-%d_%H-%M-%S");
    let partial = output_dir.join(format!("recording-{stamp}.partial.mp4"));
    let final_path = output_dir.join(format!("recording-{stamp}.mp4"));

    let state = Arc::new(RecordState::default());
    state
        .system_audio
        .store(config.recording.system_audio, Ordering::Relaxed);
    state
        .microphone
        .store(config.recording.microphone, Ordering::Relaxed);
    state.started.store(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        Ordering::Relaxed,
    );

    let toolbar_state = state.clone();
    let toolbar = std::thread::spawn(move || run_toolbar(toolbar_state));
    let stop_event_state = state.clone();
    std::thread::spawn(move || unsafe {
        if let Ok(event) = OpenEventW(EVENT_ALL_ACCESS, false, w!("Local\\LukeCapture.RecordStop"))
        {
            let _ = WaitForSingleObject(event, INFINITE);
            stop_event_state.stop.store(true, Ordering::Relaxed);
            let _ = CloseHandle(event);
        }
    });

    let (sender, receiver) = mpsc::sync_channel::<Packet>(4);
    let encoder_partial = partial.clone();
    let encoder = std::thread::spawn(move || -> Result<(), String> {
        let writer = Mp4Writer::new(
            &encoder_partial,
            resolved.width,
            resolved.height,
            resolved.fps,
            resolved.video_bitrate_bps,
            Some(resolved.audio_bitrate_bps),
        )?;
        while let Ok(packet) = receiver.recv() {
            match packet {
                Packet::Video {
                    nv12,
                    timestamp_hns,
                } => writer.write_video_nv12(&nv12, timestamp_hns)?,
                Packet::Audio { pcm, timestamp_hns } => {
                    writer.write_audio_pcm16(&pcm, timestamp_hns)?
                }
            }
        }
        writer.finalize()
    });

    let capture_state = state.clone();
    let capture_sender = sender.clone();
    let include_cursor = config.include_cursor;
    let capture = std::thread::spawn(move || -> Result<(), String> {
        let (session, _backend) =
            VideoCaptureSession::open(rect, include_cursor, capture_gdi_cursor)?;
        let started = Instant::now();
        let mut paused_total = Duration::ZERO;
        let mut pause_started: Option<Instant> = None;
        let mut last_frame: Option<crate::image_buffer::ImageBuffer> = None;
        let frame_interval = Duration::from_secs_f64(1.0 / resolved.fps as f64);
        let mut next = Instant::now();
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
                next = Instant::now();
            }
            if Instant::now() < next {
                std::thread::sleep((next - Instant::now()).min(Duration::from_millis(10)));
                continue;
            }
            next += frame_interval;
            if next < Instant::now() {
                next = Instant::now() + frame_interval;
                capture_state.dropped.fetch_add(1, Ordering::Relaxed);
            }
            match session.next_frame() {
                Ok(Some(frame)) => last_frame = Some(frame),
                Ok(None) => {}
                Err(_) => {
                    // Monitor/device change: keep recording last frame instead of panic.
                    capture_state.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            let Some(frame) = &last_frame else { continue };
            let resized = if frame.width == resolved.width && frame.height == resolved.height {
                frame.clone()
            } else {
                frame
                    .resize_nearest(resolved.width, resolved.height)
                    .map_err(|error| error.to_string())?
            };
            let active = started.elapsed().saturating_sub(paused_total);
            let packet = Packet::Video {
                nv12: rgba_to_nv12(&resized.rgba, resolved.width, resolved.height),
                timestamp_hns: active.as_nanos() as i64 / 100,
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
        Ok(())
    });

    let audio_state = state.clone();
    let audio_sender = sender.clone();
    let audio = std::thread::spawn(move || {
        let system = WasapiCapture::system_loopback().ok();
        let microphone = WasapiCapture::microphone().ok();
        let started = Instant::now();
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
            let active = started.elapsed().saturating_sub(paused_total);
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

    drop(sender);
    let capture_result = capture
        .join()
        .unwrap_or_else(|_| Err("Thread capture panic".to_string()));
    let _ = audio.join();
    let encoder_result = encoder
        .join()
        .unwrap_or_else(|_| Err("Thread encoder panic".to_string()));
    state.stop.store(true, Ordering::Relaxed);
    let _ = toolbar.join();

    if state.discard.load(Ordering::Relaxed) {
        let _ = std::fs::remove_file(&partial);
        toast("Luke Capture", "Rekaman dibuang");
        return Ok(());
    }
    capture_result?;
    encoder_result?;
    let metadata = std::fs::metadata(&partial).map_err(|error| error.to_string())?;
    if metadata.len() < 10_000 {
        return Err(format!(
            "File rekaman tidak valid ({} byte). Log: %APPDATA%\\LukeCapture\\logs",
            metadata.len()
        ));
    }
    std::fs::rename(&partial, &final_path).map_err(|error| error.to_string())?;
    let telemetry = crate::telemetry::Telemetry {
        width: resolved.width,
        height: resolved.height,
        events: Vec::new(),
    };
    let _ = std::fs::write(
        final_path.with_extension("lcmeta.json"),
        telemetry.to_json(),
    );
    toast("Rekaman tersimpan", &final_path.display().to_string());
    Ok(())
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
                    let _ = std::fs::rename(path, recovered);
                }
            }
        }
    }
}

static TOOLBAR_STATE: std::sync::OnceLock<Arc<RecordState>> = std::sync::OnceLock::new();

fn run_toolbar(state: Arc<RecordState>) {
    let _ = TOOLBAR_STATE.set(state.clone());
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("LukeCaptureRecordToolbar");
        let class = WNDCLASSW {
            lpfnWndProc: Some(toolbar_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as *mut _),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&class);
        let monitors = list_monitors().unwrap_or_default();
        let width = monitors
            .first()
            .map(|m| m.rect.width as i32)
            .unwrap_or(1280);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("Luke Capture"),
            WS_POPUP | WS_VISIBLE,
            width / 2 - 380,
            24,
            760,
            54,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            return;
        };
        if supports_exclude_from_capture(windows_build_number()) {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        }
        for (id, label, x) in [
            (1usize, w!("Jeda/Lanjut"), 220),
            (2, w!("Berhenti"), 330),
            (3, w!("Buang"), 440),
            (4, w!("Mikrofon"), 530),
            (5, w!("Suara"), 640),
        ] {
            let _ = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("BUTTON"),
                label,
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                x,
                12,
                100,
                30,
                Some(hwnd),
                Some(HMENU(id as *mut _)),
                Some(instance.into()),
                None,
            );
        }
        let _ = SetTimer(Some(hwnd), 1, 500, None);
        let mut message = MSG::default();
        while !state.stop.load(Ordering::Relaxed) {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let _ = DestroyWindow(hwnd);
    }
}

unsafe extern "system" fn toolbar_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_COMMAND => {
                if let Some(state) = TOOLBAR_STATE.get() {
                    match wparam.0 & 0xffff {
                        1 => {
                            let paused = !state.paused.load(Ordering::Relaxed);
                            state.paused.store(paused, Ordering::Relaxed);
                        }
                        2 => state.stop.store(true, Ordering::Relaxed),
                        3 => {
                            state.discard.store(true, Ordering::Relaxed);
                            state.stop.store(true, Ordering::Relaxed);
                        }
                        4 => {
                            let value = !state.microphone.load(Ordering::Relaxed);
                            state.microphone.store(value, Ordering::Relaxed);
                        }
                        5 => {
                            let value = !state.system_audio.load(Ordering::Relaxed);
                            state.system_audio.store(value, Ordering::Relaxed);
                        }
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WM_TIMER => {
                let _ = InvalidateRect(Some(hwnd), None, true);
                LRESULT(0)
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut paint);
                if let Some(state) = TOOLBAR_STATE.get() {
                    let elapsed = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs()
                        .saturating_sub(state.started.load(Ordering::Relaxed));
                    let text = format!(
                        "REC {:02}:{:02}  drop {}",
                        elapsed / 60,
                        elapsed % 60,
                        state.dropped.load(Ordering::Relaxed)
                    );
                    let wide: Vec<u16> = text.encode_utf16().collect();
                    let _ = TextOutW(hdc, 12, 18, &wide);
                }
                let _ = EndPaint(hwnd, &paint);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}
