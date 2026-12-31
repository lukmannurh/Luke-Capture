//! SAFETY convention (RC8): blok `unsafe` di berkas ini hanya
//! memanggil Win32 dengan handle milik proses ini / diterima dari
//! OS selama pemanggilan; string UTF-16 selalu null-terminated dan
//! hidup selama pemanggilan; handle GDI/COM dibuat dan dibebaskan
//! berpasangan di jalur yang sama. Blok dengan invariant khusus
//! membawa komentar SAFETY sendiri di tempatnya.

use super::{
    CaptureFinish, CloseAction, CopiedFeedback, HOTKEY_FULLSCREEN, HOTKEY_PRINT_SCREEN,
    HOTKEY_RECORD, HOTKEY_REGION, HotkeyCaptureVerdict, UiPrefs, ZoomMarker, capture_finish,
    centered_content_width, close_action, hotkey_capture_verdict, hotkey_problems,
    image_filter_index, parse_hotkey, text as ui_text,
};
use crate::capture::windows::capture_with_fallback;
use crate::config::{Config, ThemeMode, UpdateChannel, app_data_directory, default_config_path};
use crate::geometry::Rect;
use crate::handoff::{Handoff, HandoffCleanup, HandoffKind, temp_handoff_path};
use crate::image_buffer::ImageBuffer;
use crate::paths::unique_output_path;
use std::cell::RefCell;
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_DIB;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_ALL_ACCESS, INFINITE, OpenEventW, SetEvent,
    WaitForSingleObject,
};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, PWSTR, w};

const TRAY_MESSAGE: u32 = WM_APP + 1;
const TRAY_ID: u32 = 1;
// Hotkey ids/combinations live in `super::HOTKEYS` (single source of truth,
// uniqueness unit-tested in mod.rs). Do not re-declare them here.
const MENU_REGION: usize = 2001;
const MENU_FULLSCREEN: usize = 2002;
const MENU_RECORD: usize = 2003;
const MENU_EDITOR: usize = 2004;
const MENU_QUIT: usize = 2005;
const MENU_HUB: usize = 2006;
const MENU_FOLDER: usize = 2007;
const MENU_SETTINGS: usize = 2008;
const HUB_SHOW_MESSAGE: u32 = WM_APP + 42;

/// Bahasa antarmuka proses ini dari `config.language` (via UiPrefs
/// ter-merge), di-cache sekali: dialog Win32/overlay/toolbar dicat
/// berulang dan tidak boleh membaca berkas tiap frame. Proses mode
/// baru (overlay/editor/record) membaca ulang, jadi ganti bahasa di
/// Pengaturan berlaku pada mode berikutnya (RC7 Tahap 4, 1.3).
pub fn ui_language() -> &'static str {
    static LANGUAGE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    LANGUAGE.get_or_init(|| load_ui_prefs().language)
}

/// Pilih teks ID/EN mengikuti bahasa antarmuka proses ini.
pub fn tr(id: &'static str, en: &'static str) -> &'static str {
    super::pick(ui_language(), id, en)
}

/// Pilih teks ID/EN untuk bahasa eksplisit (layar egui Hub).
fn pick(language: &str, id: &'static str, en: &'static str) -> &'static str {
    super::pick(language, id, en)
}

// --- Job Object anti-orphan (RC6 section 1) --------------------------------
// The tray process is the supervisor root: it creates a named Job Object
// with JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE. Every mode process spawned
// while the tray lives (Hub, overlay, editor, record, pin) is assigned to
// that job, so quitting/crashing the tray can never leave orphan
// LukeCapture.exe processes behind. Without the tray (close_to_tray=false,
// the default) no job exists and handoff processes (Hub -> overlay ->
// editor) survive each other as designed; they are visible windows, not
// background zombies. The `windows` crate JobObjects feature is not
// enabled in Cargo.toml, so kernel32 is declared directly like comdlg32.

#[repr(C)]
#[derive(Default)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[derive(Default)]
struct JobObjectBasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Default)]
struct JobObjectExtendedLimitInformation {
    basic_limit_information: JobObjectBasicLimitInformation,
    io_info: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[link(name = "kernel32")]
// SAFETY: deklarasi FFI Win32; tanda tangan sesuai dokumentasi OS, pemanggil wajib memenuhi invariant tiap fungsi.
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *mut c_void, name: PCWSTR) -> HANDLE;
    fn OpenJobObjectW(access: u32, inherit: i32, name: PCWSTR) -> HANDLE;
    fn SetInformationJobObject(job: HANDLE, class: u32, info: *mut c_void, length: u32) -> i32;
    fn AssignProcessToJobObject(job: HANDLE, process: HANDLE) -> i32;
}

const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
const JOB_OBJECT_ASSIGN_PROCESS: u32 = 0x0001;

/// Creates the named job (tray only) and keeps the handle for the whole
/// tray lifetime. Closing it (tray exit) kills every assigned child.
fn create_supervisor_job() -> Option<HANDLE> {
    // SAFETY: objek kernel bernama Local\ milik sesi pengguna; handle ditutup pada jalur yang sama, tanpa berbagi pointer.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null_mut(), w!("Local\\LukeCapture.Job"));
        if job.is_invalid() {
            crate::logging::log("Job Object gagal dibuat; anti-orphan tidak aktif.");
            return None;
        }
        let mut info = JobObjectExtendedLimitInformation::default();
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
            &mut info as *mut _ as *mut c_void,
            std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
        );
        if ok == 0 {
            crate::logging::log("Job Object KILL_ON_JOB_CLOSE gagal dipasang.");
            let _ = CloseHandle(job);
            return None;
        }
        Some(job)
    }
}

/// Assigns a freshly spawned child to the supervisor job when the tray
/// created one. No tray (default) = no job = handoff survives, by design.
fn assign_child_to_job(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    // SAFETY: objek kernel bernama Local\ milik sesi pengguna; handle ditutup pada jalur yang sama, tanpa berbagi pointer.
    unsafe {
        let job = OpenJobObjectW(JOB_OBJECT_ASSIGN_PROCESS, 0, w!("Local\\LukeCapture.Job"));
        if job.is_invalid() {
            return;
        }
        let process = HANDLE(child.as_raw_handle());
        if AssignProcessToJobObject(job, process) == 0 {
            crate::logging::log("Proses anak gagal dimasukkan ke Job Object.");
        }
        let _ = CloseHandle(job);
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    set_dpi_awareness();
    let result = run_inner(args);
    if let Err(error) = &result {
        crate::logging::log(&format!("ERROR mode={:?}: {error}", args.first()));
        if !matches!(
            args.first().map(String::as_str),
            Some(
                "--version"
                    | "--self-check"
                    | "--list-monitors"
                    | "--list-windows"
                    // CI runs encode-test headless; a modal error box
                    // would hang it instead of failing with an exit code.
                    | "--encode-test"
                    | "--encode-test-video-only"
                    | "--encode-test-video-audio"
                    | "--encode-test-1366"
                    | "--thumbnail-test"
                    | "--trim-test"
                    | "--export-test"
                    | "--export-test-1366"
                    | "--export-test-speed"
            )
        ) {
            show_error_box(
                tr("Luke Capture gagal", "Luke Capture failed"),
                &format!(
                    "{error}\n\n{} {}",
                    tr("Detail dicatat di", "Details were logged to"),
                    crate::logging::log_path().display()
                ),
            );
        }
    }
    result
}

fn show_error_box(title: &str, message: &str) {
    let title_wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
    let message_wide: Vec<u16> = message.encode_utf16().chain([0]).collect();
    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(message_wide.as_ptr()),
            PCWSTR(title_wide.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// RC12 RE: `--delay <detik>` adalah awalan opsional yang memotong
/// dirinya sendiri dari daftar argumen. Mengembalikan durasi tunggu
/// dan sisa argumen. Nilai rusak dianggap nol, nilai besar dibatasi
/// 60 detik supaya skrip yang salah ketik tidak menggantung.
fn split_capture_delay(args: &[String]) -> (f32, &[String]) {
    if args.first().map(String::as_str) != Some("--delay") {
        return (0.0, args);
    }
    let rest = args.get(2..).unwrap_or(&[]);
    if rest.is_empty() {
        // Tanpa mode sesudahnya tidak ada yang ditunggu. Biarkan
        // pemanggil yang menolak flag setengah jadi.
        return (0.0, args);
    }
    let seconds = args
        .get(1)
        .and_then(|value| value.trim().parse::<f32>().ok())
        .unwrap_or(0.0)
        .clamp(0.0, 60.0);
    (seconds, rest)
}

fn run_inner(args: &[String]) -> Result<(), String> {
    // Encode-test dispatch (RC5 contract, relied on by CI):
    //   --encode-test <path.mp4>            both scenarios, derived paths
    //   --encode-test-video-only <path>     video-only scenario
    //   --encode-test-video-audio <path>    video+audio scenario
    // RC12 RE: jeda sebelum menangkap, pola Flameshot. Tanpa jendela
    // hitung mundur, karena jendela kita sendiri akan ikut tertangkap
    // oleh --fullscreen.
    let (delay_seconds, args) = split_capture_delay(args);
    if delay_seconds > 0.0 {
        std::thread::sleep(std::time::Duration::from_secs_f32(delay_seconds));
    }
    if let Some(request) = crate::encode::parse_encode_test_args(args) {
        return run_encode_test_cli(&request?);
    }
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("Luke Capture {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("--self-check") => {
            for line in crate::self_check::run()? {
                println!("{line}");
            }
            Ok(())
        }
        None => run_hub(HubView::Main),
        Some("--hub") => run_hub(match args.get(1).map(String::as_str) {
            Some("--settings") => HubView::Settings,
            Some("--record") => HubView::Record,
            _ => HubView::Main,
        }),
        // RC9 M2: --settings berdiri sendiri = --hub --settings.
        Some("--settings") => run_hub(HubView::Settings),
        Some("--toast") => {
            // Detached toast so a closing Hub process can still notify.
            toast_blocking(
                args.get(1).map(String::as_str).unwrap_or("Luke Capture"),
                args.get(2).map(String::as_str).unwrap_or(""),
            );
            Ok(())
        }
        Some("--tray") => run_tray(),
        Some("--overlay") => run_overlay(),
        Some("--fullscreen") => capture_and_finish(virtual_screen_rect()?),
        Some("--monitor") => {
            let index: usize = args
                .get(1)
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            let monitors = list_monitors()?;
            let monitor = monitors
                .get(index)
                .ok_or_else(|| tr("Monitor tidak ditemukan", "Monitor not found").to_string())?;
            capture_and_finish(monitor.rect)
        }
        Some("--window") => {
            let index: usize = args
                .get(1)
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            let windows = list_windows()?;
            let window = windows
                .get(index)
                .ok_or_else(|| tr("Jendela tidak ditemukan", "Window not found").to_string())?;
            capture_and_finish(window.rect)
        }
        Some("--editor") => run_editor(args.get(1).map(PathBuf::from)),
        // Sematkan: pin window is a real always-on-top Win32 window. Without
        // a path it opens the native file picker (no env-var signalling).
        Some("--pin") => run_pin(args.get(1).map(PathBuf::from)),
        Some("--record") => super::record::run_record(&args[1..]),
        Some("--record-area") => match run_overlay_select()? {
            Some(rect) => {
                let mut record_args = vec![
                    rect.x.to_string(),
                    rect.y.to_string(),
                    rect.width.to_string(),
                    rect.height.to_string(),
                ];
                if args.iter().any(|arg| arg == "--ask-save") {
                    record_args.push("--ask-save".to_string());
                }
                super::record::run_record(&record_args)
            }
            None => {
                // Esc/Batal: Hub comes back to the foreground.
                spawn_mode("--hub");
                bring_window_to_foreground(w!("Luke Capture"));
                Ok(())
            }
        },
        Some("--video-editor") => run_video_editor(
            args.get(1).map(PathBuf::from),
            args.iter().any(|arg| arg == "--from-review"),
            args.iter().any(|arg| arg == "--saved"),
        ),
        Some(mode @ ("--export-test" | "--export-test-1366")) => {
            let output = args
                .get(1)
                .map(PathBuf::from)
                .ok_or_else(|| "--export-test membutuhkan <out.mp4>".to_string())?;
            let report = if mode == "--export-test-1366" {
                crate::editor_video::windows_export::run_export_test_1366(&output)?
            } else {
                crate::editor_video::windows_export::run_export_test(&output)?
            };
            println!(
                "export-test ok output={} duration={:.3}s {}x{} audio={} frames={}",
                report.output.display(),
                report.duration.as_secs_f64(),
                report.width,
                report.height,
                report.has_audio,
                report.frames_written
            );
            Ok(())
        }
        Some("--export-test-speed") => {
            // RC11: jalur export native yang sama dengan
            // --export-test (trim+potong+crop+volume), hanya
            // kecepatan yang diganti. Validasi aritas + nilai
            // persis 0.5|1.5|2.0 di main::validate_cli; di sini
            // tetap ditolak dwibahasa bila dipanggil langsung.
            let speed = match args.get(1).map(String::as_str) {
                Some("0.5") => crate::editor_video::PlaybackSpeed::Half,
                Some("1.5") => crate::editor_video::PlaybackSpeed::OneAndHalf,
                Some("2.0") => crate::editor_video::PlaybackSpeed::Double,
                _ => {
                    return Err(tr(
                        "--export-test-speed membutuhkan kecepatan 0.5, 1.5, atau 2.0 lalu <out.mp4>",
                        "--export-test-speed requires speed 0.5, 1.5, or 2.0 then <out.mp4>",
                    )
                    .to_string());
                }
            };
            let output = args.get(2).map(PathBuf::from).ok_or_else(|| {
                tr(
                    "--export-test-speed membutuhkan <out.mp4>",
                    "--export-test-speed requires <out.mp4>",
                )
                .to_string()
            })?;
            let report =
                crate::editor_video::windows_export::run_export_test_speed(&output, speed)?;
            println!(
                "export-test-speed ok speed={} output={} duration={:.3}s {}x{} audio={} frames={}",
                speed.label(),
                report.output.display(),
                report.duration.as_secs_f64(),
                report.width,
                report.height,
                report.has_audio,
                report.frames_written
            );
            Ok(())
        }
        Some("--thumbnail-test") => super::record::run_thumbnail_test(
            args.get(1)
                .map(PathBuf::from)
                .ok_or_else(|| "--thumbnail-test membutuhkan <file.mp4> <out.png>".to_string())?,
            args.get(2)
                .map(PathBuf::from)
                .ok_or_else(|| "--thumbnail-test membutuhkan <file.mp4> <out.png>".to_string())?,
        ),
        Some("--trim-test") => super::record::run_trim_test(
            args.get(1)
                .map(PathBuf::from)
                .ok_or_else(|| "--trim-test membutuhkan <file.mp4>".to_string())?,
        ),
        Some("--review") => super::record::run_review_file(
            args.get(1).map(PathBuf::from).ok_or_else(|| {
                tr(
                    "--review membutuhkan path berkas MP4",
                    "--review needs an MP4 file path",
                )
                .to_string()
            })?,
            args.iter().any(|arg| arg == "--saved"),
        ),
        Some("--list-monitors") => {
            let monitors = list_monitors()?;
            if monitors.is_empty() {
                println!("0 monitor ditemukan");
            }
            for monitor in monitors {
                println!("{monitor:?}");
            }
            Ok(())
        }
        Some("--list-windows") => {
            // S2: hasil enumerasi kosong dinyatakan eksplisit agar
            // berbeda dari error enumerasi (yang keluar non-zero).
            let windows = list_windows()?;
            if windows.is_empty() {
                println!("0 jendela ditemukan");
            }
            for window in windows {
                println!(
                    "{}x{}+{}+{} {}",
                    window.rect.width,
                    window.rect.height,
                    window.rect.x,
                    window.rect.y,
                    window.title
                );
            }
            Ok(())
        }
        Some(other) => Err(format!(
            "{}: {other}",
            tr("Mode tidak dikenal", "Unknown mode")
        )),
    }
}

fn set_dpi_awareness() {
    // SAFETY: objek kernel bernama Local\ milik sesi pengguna; handle ditutup pada jalur yang sama, tanpa berbagi pointer.
    unsafe {
        // Manifest is authoritative. This is a harmless fallback for builds
        // launched through a host that strips or ignores the manifest.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

struct SingleInstance {
    handle: HANDLE,
}

impl SingleInstance {
    fn acquire() -> Result<Self, String> {
        // SAFETY: objek kernel bernama Local\ milik sesi pengguna; handle ditutup pada jalur yang sama, tanpa berbagi pointer.
        let handle = unsafe {
            CreateMutexW(None, false, w!("Local\\LukeCapture.Tray.SingleInstance")).map_err(
                |error| {
                    format!(
                        "{}: {error}",
                        tr(
                            "Single-instance guard gagal dibuat",
                            "Single-instance guard could not be created"
                        )
                    )
                },
            )?
        };
        // SAFETY: reading the last-error of the CreateMutexW
        // call directly above, on this thread.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // SAFETY: handle created above, closed exactly once.
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Err("Luke Capture sudah berjalan di system tray.".to_string());
        }
        Ok(Self { handle })
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: pemanggilan Win32/COM dengan handle milik proses ini; argumen pointer/string valid selama pemanggilan sinkron dan handle dibebaskan berpasangan pada jalur yang sama.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

#[derive(Debug, Clone)]
pub struct MonitorInfo {
    pub rect: Rect,
    pub work_rect: Rect,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub primary: bool,
    pub device_name: String,
}

#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub rect: Rect,
}

pub fn list_monitors() -> Result<Vec<MonitorInfo>, String> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    unsafe {
        let ok = EnumDisplayMonitors(
            None,
            None,
            Some(monitor_enum_proc),
            LPARAM(&mut monitors as *mut Vec<MonitorInfo> as isize),
        );
        if !ok.as_bool() {
            return Err(tr("Enumerasi monitor gagal.", "Monitor enumeration failed.").to_string());
        }
    }
    Ok(monitors)
}

// SAFETY: callback EnumDisplayMonitors; `data` adalah pointer ke Vec
// pemanggil yang hidup selama enumerasi sinkron, hanya diakses di
// thread pemanggil.
unsafe extern "system" fn monitor_enum_proc(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    // SAFETY: pointer berasal dari LPARAM/konteks callback OS dan hanya dipakai selama callback sinkron, tidak disimpan.
    let monitors = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: monitor handle from the OS callback; info struct
    // has cbSize set and lives for the synchronous call.
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) };
    if ok.as_bool() {
        let mut dpi_x = 96;
        let mut dpi_y = 96;
        // SAFETY: pemanggilan Win32 dengan handle/argumen valid dari OS/pemanggil selama pemanggilan sinkron.
        unsafe {
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        }
        monitors.push(MonitorInfo {
            rect: rect_from_win(info.monitorInfo.rcMonitor),
            work_rect: rect_from_win(info.monitorInfo.rcWork),
            dpi_x,
            dpi_y,
            primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            device_name: wide_to_string(&info.szDevice),
        });
    }
    BOOL(1)
}

pub fn list_windows() -> Result<Vec<WindowInfo>, String> {
    let mut windows: Vec<WindowInfo> = Vec::new();
    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    unsafe {
        EnumWindows(
            Some(window_enum_proc),
            LPARAM(&mut windows as *mut Vec<WindowInfo> as isize),
        )
        .map_err(|error| {
            format!(
                "{}: {error}",
                tr("Enumerasi jendela gagal", "Window enumeration failed")
            )
        })?;
    }
    Ok(windows)
}

// SAFETY: callback EnumWindows; sama seperti monitor_enum_proc,
// `data` menunjuk Vec pemanggil selama enumerasi sinkron.
unsafe extern "system" fn window_enum_proc(hwnd: HWND, data: LPARAM) -> BOOL {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut title = [0u16; 512];
        let length = GetWindowTextW(hwnd, &mut title);
        if length <= 0 {
            return BOOL(1);
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            let windows = &mut *(data.0 as *mut Vec<WindowInfo>);
            windows.push(WindowInfo {
                hwnd: hwnd.0 as isize,
                title: wide_to_string(&title[..length as usize]),
                rect: rect_from_win(rect),
            });
        }
    }
    BOOL(1)
}

fn rect_from_win(rect: RECT) -> Rect {
    Rect::new(
        rect.left,
        rect.top,
        rect.right.saturating_sub(rect.left).max(0) as u32,
        rect.bottom.saturating_sub(rect.top).max(0) as u32,
    )
}

fn wide_to_string(value: &[u16]) -> String {
    let end = value.iter().position(|ch| *ch == 0).unwrap_or(value.len());
    String::from_utf16_lossy(&value[..end])
}

pub fn virtual_screen_rect() -> Result<Rect, String> {
    // SAFETY: pemanggilan Win32/COM dengan handle milik proses ini; argumen pointer/string valid selama pemanggilan sinkron dan handle dibebaskan berpasangan pada jalur yang sama.
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if width <= 0 || height <= 0 {
            return Err(tr(
                "Ukuran virtual screen tidak valid.",
                "Invalid virtual screen size.",
            )
            .to_string());
        }
        Ok(Rect::new(x, y, width as u32, height as u32))
    }
}

struct TrayState {
    config: Config,
}

thread_local! {
    static TRAY_STATE: RefCell<Option<TrayState>> = const { RefCell::new(None) };
}

fn signal_existing_hub() -> bool {
    // SAFETY: objek kernel bernama Local\ milik sesi pengguna; handle ditutup pada jalur yang sama, tanpa berbagi pointer.
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("LukeCaptureControlHub"), None)
            && !hwnd.is_invalid()
        {
            let _ = PostMessageW(Some(hwnd), HUB_SHOW_MESSAGE, WPARAM(0), LPARAM(0));
            return true;
        }
        if let Ok(event) = OpenEventW(EVENT_ALL_ACCESS, false, w!("Local\\LukeCapture.ShowHub")) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
            return true;
        }
    }
    false
}

#[derive(PartialEq, Clone, Copy)]
enum HubView {
    Main,
    Settings,
    Record,
}

/// Design tokens (RC5): neutral surfaces, teal only for the primary action,
/// red only for REC/Stop/danger, green only for an active audio source.
struct Palette {
    bg: eframe::egui::Color32,
    card: eframe::egui::Color32,
    border: eframe::egui::Color32,
    text: eframe::egui::Color32,
    secondary: eframe::egui::Color32,
    teal: eframe::egui::Color32,
    /// Fill for primary buttons: white label text stays >= 4.5:1
    /// in both themes (the bright dark-theme teal only reached
    /// 2.49:1 under white text).
    primary: eframe::egui::Color32,
    red: eframe::egui::Color32,
    green: eframe::egui::Color32,
    /// Warning/FAILED text: amber dark enough for the light
    /// theme, bright enough for the dark theme.
    amber: eframe::egui::Color32,
}

/// Warning text colour for the active theme (WCAG-checked in
/// the palette tests).
pub(crate) fn warning_color(dark: bool) -> eframe::egui::Color32 {
    palette(dark).amber
}

fn palette(dark: bool) -> Palette {
    use eframe::egui::Color32;
    if dark {
        Palette {
            bg: Color32::from_rgb(0x11, 0x13, 0x17),
            card: Color32::from_rgb(0x1B, 0x1F, 0x26),
            // Component border >= 3:1 against card (was 1.35:1).
            border: Color32::from_rgb(0x6E, 0x7A, 0x8A),
            text: Color32::from_rgb(0xF3, 0xF4, 0xF6),
            secondary: Color32::from_rgb(0xCB, 0xD5, 0xE1),
            teal: Color32::from_rgb(0x14, 0xB8, 0xA6),
            primary: Color32::from_rgb(0x0F, 0x76, 0x6E),
            // Small red text on dark bg (was 3.85:1).
            red: Color32::from_rgb(0xF8, 0x71, 0x71),
            green: Color32::from_rgb(0x22, 0xC5, 0x5E),
            amber: Color32::from_rgb(0xFB, 0xBF, 0x24),
        }
    } else {
        Palette {
            bg: Color32::from_rgb(0xF5, 0xF6, 0xF8),
            card: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            // Component border >= 3:1 against card (was 1.45:1).
            border: Color32::from_rgb(0x7C, 0x87, 0x96),
            text: Color32::from_rgb(0x11, 0x18, 0x27),
            secondary: Color32::from_rgb(0x37, 0x41, 0x51),
            teal: Color32::from_rgb(0x0F, 0x76, 0x6E),
            primary: Color32::from_rgb(0x0F, 0x76, 0x6E),
            red: Color32::from_rgb(0xDC, 0x26, 0x26),
            green: Color32::from_rgb(0x16, 0x65, 0x2D),
            // FAILED/warning amber on white (was 1.99:1).
            amber: Color32::from_rgb(0xB4, 0x53, 0x09),
        }
    }
}

/// Campur dua warna (`amount` 0 = `a`, 1 = `b`) untuk tint
/// hover/pressed/focus tanpa menambah dependensi.
fn mix_color(
    a: eframe::egui::Color32,
    b: eframe::egui::Color32,
    amount: f32,
) -> eframe::egui::Color32 {
    let amount = amount.clamp(0.0, 1.0);
    let channel = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * amount).round() as u8;
    eframe::egui::Color32::from_rgb(
        channel(a.r(), b.r()),
        channel(a.g(), b.g()),
        channel(a.b(), b.b()),
    )
}

/// Kolom konten terpusat berbatas max-width (RC7 Tahap 3, master
/// 3.1): saat Hub/Pengaturan/Pre-Record di-maximize atau fullscreen
/// di layar 1366/1920, konten berhenti di `max_width` dan tetap di
/// tengah; tombol tidak melar memenuhi layar.
pub(crate) fn centered_column(
    ui: &mut eframe::egui::Ui,
    max_width: f32,
    add_contents: impl FnOnce(&mut eframe::egui::Ui),
) {
    let rect = ui.available_rect_before_wrap();
    let width = centered_content_width(rect.width(), max_width);
    let child = eframe::egui::Rect::from_min_size(
        eframe::egui::pos2(rect.center().x - width / 2.0, rect.top()),
        eframe::egui::vec2(width, rect.height()),
    );
    ui.scope_builder(
        eframe::egui::UiBuilder::new()
            .max_rect(child)
            .layout(eframe::egui::Layout::top_down(eframe::egui::Align::Min)),
        add_contents,
    );
}

/// Work area monitor utama (tanpa taskbar), fallback 1280x720.
fn primary_work_rect() -> Rect {
    list_monitors()
        .ok()
        .and_then(|monitors| {
            monitors
                .iter()
                .find(|monitor| monitor.primary)
                .or_else(|| monitors.first())
                .map(|monitor| monitor.work_rect)
        })
        .unwrap_or(Rect::new(0, 0, 1280, 720))
}

/// Ukuran dalam Pre-Record: cukup tinggi agar slider Volume
/// suara sistem terlihat tanpa scroll, tetapi tidak melebihi
/// work area layar 768 px (taskbar termasuk). ScrollArea tetap
/// pengaman di layar lebih kecil / skala DPI besar.
fn hub_record_inner_size() -> [f32; 2] {
    let work = primary_work_rect();
    [
        (work.width as f32 - 32.0).clamp(760.0, 840.0),
        (work.height as f32 - 64.0).clamp(560.0, 664.0),
    ]
}

/// Posisi luar jendela Hub sesudah ganti halaman: pertahankan
/// posisi sekarang bila muat, geser seperlunya agar footer
/// sticky tidak jatuh di bawah taskbar (temuan screenshot CI
/// Pengaturan: jendela tumbuh ke bawah melewati tepi layar dan
/// tombol Simpan Pengaturan terpotong). Monitor yang dipakai
/// adalah monitor berisi jendela sekarang, bukan selalu utama.
fn hub_page_position(ctx: &eframe::egui::Context, inner_size: [f32; 2]) -> [f32; 2] {
    // Perkiraan ukuran luar: bingkai + title bar Windows.
    let outer_width = inner_size[0] + 16.0;
    let outer_height = inner_size[1] + 40.0;
    let current = ctx.input(|input| input.viewport().outer_rect);
    let Some(current) = current else {
        let work = primary_work_rect();
        return [
            work.x as f32 + ((work.width as f32 - outer_width) / 2.0).max(0.0),
            work.y as f32 + ((work.height as f32 - outer_height) / 2.0).max(0.0),
        ];
    };
    let center_x = current.center().x as i32;
    let center_y = current.center().y as i32;
    let work = list_monitors()
        .ok()
        .and_then(|monitors| {
            monitors
                .iter()
                .find(|monitor| {
                    let rect = monitor.work_rect;
                    center_x >= rect.x
                        && center_x < rect.right()
                        && center_y >= rect.y
                        && center_y < rect.bottom()
                })
                .map(|monitor| monitor.work_rect)
        })
        .unwrap_or_else(primary_work_rect);
    let max_x = (work.right() as f32 - outer_width).max(work.x as f32);
    let max_y = (work.bottom() as f32 - outer_height).max(work.y as f32);
    [
        current.min.x.clamp(work.x as f32, max_x),
        current.min.y.clamp(work.y as f32, max_y),
    ]
}

/// Whether Windows itself is in dark mode, read live from the
/// Personalize key so "system" theme follows a Windows theme
/// change without restarting (S0882/S0884). Missing value (older
/// Windows) counts as light.
pub(crate) fn system_prefers_dark() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let mut value: u32 = 1;
    let mut bytes = std::mem::size_of::<u32>() as u32;
    // SAFETY: HKCU read of one DWORD into a stack buffer whose
    // size is passed explicitly; names are null-terminated.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut core::ffi::c_void),
            Some(&mut bytes),
        )
    };
    status.is_ok() && value == 0
}

/// Windows high-contrast (forced colors) state via
/// SystemParametersInfoW(SPI_GETHIGHCONTRAST).
fn high_contrast_active() -> bool {
    // HIGHCONTRASTW layout from winuser.h; the windows crate
    // feature for it is not enabled, declared like comdlg32.
    #[repr(C)]
    struct HighContrastW {
        cb_size: u32,
        flags: u32,
        default_scheme: *mut u16,
    }
    #[link(name = "user32")]
    // SAFETY: FFI declaration matching the documented Win32 ABI.
    unsafe extern "system" {
        fn SystemParametersInfoW(
            action: u32,
            param: u32,
            value: *mut core::ffi::c_void,
            win_ini: u32,
        ) -> i32;
    }
    const SPI_GETHIGHCONTRAST: u32 = 0x0042;
    const HCF_HIGHCONTRASTON: u32 = 0x0000_0001;
    let mut info = HighContrastW {
        cb_size: std::mem::size_of::<HighContrastW>() as u32,
        flags: 0,
        default_scheme: std::ptr::null_mut(),
    };
    // SAFETY: stack struct with cbSize set; the call only writes
    // flags/default_scheme, nothing is retained afterwards.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            info.cb_size,
            &mut info as *mut HighContrastW as *mut core::ffi::c_void,
            0,
        )
    };
    ok != 0 && info.flags & HCF_HIGHCONTRASTON != 0
}

/// Applies the RC5 type scale (title 19, body/button 14, primary 15
/// semibold, caption 12 minimum — nothing below 12) and palette.
/// Segoe UI is the Windows system sans egui picks up via `system_fonts`.
pub(crate) fn apply_design(ctx: &eframe::egui::Context, dark: bool) {
    use eframe::egui::{CornerRadius, FontFamily, FontId, Stroke, TextStyle, Visuals};
    if high_contrast_active() {
        // Windows forced-colors/high-contrast: keep egui's plain
        // high-contrast visuals instead of overriding them with
        // the brand palette (S0898). Type scale still applies.
        ctx.set_visuals(if dark {
            Visuals::dark()
        } else {
            Visuals::light()
        });
        ctx.all_styles_mut(|style| {
            style
                .text_styles
                .insert(TextStyle::Body, FontId::new(14.0, FontFamily::Proportional));
            style.text_styles.insert(
                TextStyle::Small,
                FontId::new(12.0, FontFamily::Proportional),
            );
        });
        return;
    }
    let colors = palette(dark);
    let mut visuals = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.panel_fill = colors.bg;
    visuals.window_fill = colors.card;
    visuals.extreme_bg_color = colors.card;
    visuals.faint_bg_color = colors.card;
    visuals.override_text_color = Some(colors.text);
    visuals.hyperlink_color = colors.teal;
    // Selection: tinted fill with the theme text colour on top,
    // instead of bright teal under near-white text (2.26:1).
    visuals.selection.bg_fill = if dark {
        eframe::egui::Color32::from_rgb(0x13, 0x4E, 0x4A)
    } else {
        eframe::egui::Color32::from_rgb(0x99, 0xF6, 0xE4)
    };
    visuals.selection.stroke = Stroke::new(1.0, colors.text);
    visuals.widgets.noninteractive.bg_fill = colors.card;
    visuals.widgets.noninteractive.weak_bg_fill = colors.card;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, colors.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, colors.text);
    visuals.widgets.inactive.bg_fill = colors.card;
    visuals.widgets.inactive.weak_bg_fill = colors.card;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, colors.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, colors.text);
    // RC7 Tahap 3 (master 3.4) efek 4-state kontrol bawaan egui
    // (checkbox/radio/slider/combo/tab): hover = tint + border teal,
    // pressed/focus keyboard = tint teal lebih kuat + border 2 px,
    // disabled = alpha tegas 0,38. Tombol manual hub_button
    // menggambar state yang sama persis (Button::fill bawaan egui
    // menimpa hover, jadi tidak dipakai untuk tombol utama).
    // Disabled controls stay identifiable (0.38 was too faint).
    visuals.disabled_alpha = 0.55;
    // RC12: isi bagian track yang sudah dilewati memakai warna teal,
    // supaya posisi seek dan volume terbaca di tema terang maupun gelap.
    visuals.slider_trailing_fill = true;
    visuals.widgets.hovered.bg_fill = colors.bg;
    visuals.widgets.hovered.weak_bg_fill = colors.bg;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.5, colors.teal);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, colors.text);
    let active_tint = mix_color(colors.card, colors.teal, if dark { 0.35 } else { 0.18 });
    visuals.widgets.active.bg_fill = active_tint;
    visuals.widgets.active.weak_bg_fill = active_tint;
    visuals.widgets.active.bg_stroke = Stroke::new(2.0, colors.teal);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, colors.text);
    visuals.widgets.open.bg_fill = active_tint;
    visuals.widgets.open.weak_bg_fill = active_tint;
    visuals.widgets.open.bg_stroke = Stroke::new(2.0, colors.teal);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, colors.text);
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = CornerRadius::same(10);
    }
    // RC14: gagang slider bulat. Bawaan egui memakai kotak
    // (HandleShape::Rect), itulah sebabnya slider terlihat kaku.
    visuals.handle_shape = eframe::egui::style::HandleShape::Circle;
    ctx.set_visuals(visuals);
    ctx.all_styles_mut(|style| {
        style.text_styles.insert(
            TextStyle::Heading,
            FontId::new(19.0, FontFamily::Proportional),
        );
        style
            .text_styles
            .insert(TextStyle::Body, FontId::new(14.0, FontFamily::Proportional));
        style.text_styles.insert(
            TextStyle::Button,
            FontId::new(14.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Small,
            FontId::new(12.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Monospace,
            FontId::new(14.0, FontFamily::Monospace),
        );
        style.spacing.item_spacing = eframe::egui::vec2(8.0, 8.0);
        style.spacing.button_padding = eframe::egui::vec2(14.0, 8.0);
        style.spacing.interact_size = eframe::egui::vec2(40.0, 36.0);
        // RC14: rel slider tipis. `slider_width` adalah LEBAR
        // slider (bukan tebal rel), jadi jangan disentuh.
        style.spacing.slider_rail_height = 5.0;
    });
}

static HUB_QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);
static HUB_SHOW_REQUESTED: AtomicBool = AtomicBool::new(false);
/// RC9 3.3: HWND jendela pesan hotkey milik Hub (0 = belum ada).
static HUB_HOTKEY_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
/// Kegagalan RegisterHotKey terakhir (bentrok aplikasi lain),
/// ditampilkan sebagai peringatan di Pengaturan.
static HOTKEY_CONFLICTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
const WM_HOTKEY_RELOAD: u32 = WM_APP + 77;
const WM_HOTKEY_RETRY: u32 = WM_APP + 78;

/// Per-source state of the Pre-Record level meter. The badge
/// must never claim ON before the device actually opened, after
/// a mid-session read failure, or while silently running on a
/// fallback device (S0505-S0508).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AudioSourceState {
    Opening,
    Live,
    Failed,
    Fallback,
}

impl AudioSourceState {
    fn to_u32(self) -> u32 {
        match self {
            Self::Opening => 0,
            Self::Live => 1,
            Self::Failed => 2,
            Self::Fallback => 3,
        }
    }

    fn from_u32(value: u32) -> Self {
        match value {
            1 => Self::Live,
            2 => Self::Failed,
            3 => Self::Fallback,
            _ => Self::Opening,
        }
    }
}

/// Live controls for the level-meter thread, updated by the UI
/// on every Pre-Record frame.
struct LevelControls {
    mic_enabled: AtomicBool,
    system_enabled: AtomicBool,
    mic_gain_bits: AtomicU32,
    mic_muted: AtomicBool,
    mic_agc: AtomicBool,
    system_gain_bits: AtomicU32,
    system_muted: AtomicBool,
    mic_state: AtomicU32,
    system_state: AtomicU32,
}

impl Default for LevelControls {
    fn default() -> Self {
        Self {
            mic_enabled: AtomicBool::new(true),
            system_enabled: AtomicBool::new(true),
            mic_gain_bits: AtomicU32::new(1.0f32.to_bits()),
            mic_muted: AtomicBool::new(false),
            mic_agc: AtomicBool::new(false),
            system_gain_bits: AtomicU32::new(1.0f32.to_bits()),
            system_muted: AtomicBool::new(false),
            mic_state: AtomicU32::new(AudioSourceState::Opening.to_u32()),
            system_state: AtomicU32::new(AudioSourceState::Opening.to_u32()),
        }
    }
}

impl LevelControls {
    fn mic_gain(&self) -> f32 {
        f32::from_bits(self.mic_gain_bits.load(Ordering::Relaxed)).clamp(0.0, 3.0)
    }

    fn system_gain(&self) -> f32 {
        // Config values above the 150% cap are clamped here too
        // (S0513), not only in the slider.
        f32::from_bits(self.system_gain_bits.load(Ordering::Relaxed)).clamp(0.0, 1.5)
    }
}

struct HubApp {
    view: HubView,
    config: Config,
    prefs: UiPrefs,
    status: String,
    applied_view: Option<HubView>,
    intentional_close: bool,
    system_dark: Option<bool>,
    applied_dark: Option<bool>,
    record_area_mode: String,
    /// Profil adaptif perangkat, dideteksi sekali saat startup Hub
    /// (RC7 Tahap 2): rekomendasi preset/FPS, bukan kunci paksa.
    profile: crate::device_profile::DeviceProfile,
    record_window_index: usize,
    record_windows: Vec<WindowInfo>,
    ask_save_record: bool,
    countdown_ui: u32,
    level_stop: Option<Arc<AtomicBool>>,
    level_join: Option<std::thread::JoinHandle<()>>,
    mic_level: Arc<AtomicU32>,
    system_level: Arc<AtomicU32>,
    /// Dropdown perangkat Pre-Record (RC8 1.2), dimuat sekali
    /// saat layar rekam dibuka.
    mic_devices: Vec<crate::audio::windows::AudioDeviceInfo>,
    loopback_devices: Vec<crate::audio::windows::AudioDeviceInfo>,
    devices_loaded_at: Option<std::time::Instant>,
    /// Live VU controls shared with the level-meter thread:
    /// gain/mute/AGC/enabled changes apply without restarting
    /// the meter (S0509-S0513), and per-source open state drives
    /// the badges (S0505-S0508).
    level_controls: Arc<LevelControls>,
    system_dark_checked_at: Option<std::time::Instant>,
    /// Error buka mikrofon dari thread level (akses ditolak dll).
    mic_open_error: Arc<std::sync::Mutex<Option<String>>>,
    mic_signal_seen: Arc<AtomicBool>,
    /// Level endpoint mic Windows 0..1 (NaN = belum diketahui),
    /// untuk petunjuk RC9 bila <50%.
    mic_windows_level: Arc<AtomicU32>,
    level_started: Option<std::time::Instant>,
    /// Indeks field hotkey yang sedang menangkap tombol (RC8 2.3).
    hotkey_capture: Option<usize>,
    /// Kombinasi huruf biasa menunggu konfirmasi eksplisit.
    hotkey_pending_plain: Option<(usize, String)>,
    /// Pembaruan tersedia menunggu pilihan Pasang Sekarang/Nanti.
    pending_update: Arc<std::sync::Mutex<Option<PendingUpdate>>>,
    /// Shared with the updater thread; polled while busy (RC9 7).
    update_status: Arc<std::sync::Mutex<String>>,
    update_busy: Arc<AtomicBool>,
    /// Set after a verified update was applied: Hub must exit so the
    /// helper can replace the exe / run setup.
    update_exit: Arc<AtomicBool>,
    /// RC9 5.4: toast mengambang hasil simpan pengaturan
    /// (teks, sukses, waktu tampil) selama ~2,5 detik.
    settings_toast: Option<(String, bool, std::time::Instant)>,
    /// Dialog konfirmasi Reset Pengaturan sedang tampil.
    confirm_reset_settings: bool,
    /// RC9 5.3: dialog "sudah versi terbaru" menunggu OK
    /// (diisi thread cek manual).
    up_to_date_dialog: Arc<std::sync::Mutex<Option<String>>>,
}

/// Pembaruan yang sudah dicek dan menunggu keputusan pengguna
/// (RC8 2.4): dialog ringkasan + Pasang Sekarang / Nanti, tidak
/// lagi langsung mengunduh diam-diam pada cek manual.
#[derive(Clone)]
struct PendingUpdate {
    release: crate::updater::Release,
    summary: String,
}

/// Runs an update check on a background thread (never blocks the UI).
/// `apply=false` is the automatic check on Hub open: report only.
/// `apply=true` is the manual "Cek Pembaruan" button: check, then
/// download+verify+apply via the updater, then ask the Hub to exit.
/// State bersama Hub <-> thread cek pembaruan (dibundel agar
/// spawn_update_check tidak berparameter panjang).
#[derive(Clone)]
struct UpdateCheckShared {
    status: Arc<std::sync::Mutex<String>>,
    busy: Arc<AtomicBool>,
    exit: Arc<AtomicBool>,
    pending: Arc<std::sync::Mutex<Option<PendingUpdate>>>,
    up_to_date_dialog: Arc<std::sync::Mutex<Option<String>>>,
}

fn spawn_update_check(
    channel: UpdateChannel,
    apply: bool,
    language: String,
    shared: UpdateCheckShared,
) {
    let UpdateCheckShared {
        status,
        busy,
        exit,
        pending,
        up_to_date_dialog,
    } = shared;
    if busy.swap(true, Ordering::Relaxed) {
        return;
    }
    let set_status = {
        let status = status.clone();
        move |text: String| {
            if let Ok(mut slot) = status.lock() {
                *slot = text;
            }
        }
    };
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let lang = language.as_str();
        crate::updater::set_ui_language(crate::config::Language::parse(lang).unwrap_or_default());
        set_status(ui_text(lang, "checking_update").to_string());
        match crate::updater::check_for_update(channel) {
            // RC7 1.2: stable 404 = belum ada rilis stabil, status
            // tenang (bukan galat), tampil juga pada cek otomatis.
            Ok(crate::updater::UpdateCheck::NoStableRelease) => {
                set_status(crate::updater::no_stable_release_message().to_string());
                crate::logging::log("update check: belum ada rilis stabil (404 releases/latest)");
                // RC9 5.3: cek manual selalu berakhir dialog tegas.
                if apply && let Ok(mut slot) = up_to_date_dialog.lock() {
                    *slot = Some(format!(
                        "✓ {}\n{}: {}",
                        pick(
                            lang,
                            "Luke Capture sudah versi terbaru",
                            "Luke Capture is up to date",
                        ),
                        pick(lang, "Versi terpasang", "Installed version"),
                        crate::updater::Version::current()
                    ));
                }
            }
            Ok(crate::updater::UpdateCheck::UpToDate) => {
                crate::logging::log("update check: sudah versi terbaru");
                set_status(format!(
                    "{} ({}, {} {}).",
                    ui_text(lang, "up_to_date"),
                    crate::updater::Version::current(),
                    pick(lang, "kanal", "channel"),
                    channel.as_str()
                ));
                if apply && let Ok(mut slot) = up_to_date_dialog.lock() {
                    *slot = Some(format!(
                        "✓ {}\n{}: {}",
                        pick(
                            lang,
                            "Luke Capture sudah versi terbaru",
                            "Luke Capture is up to date",
                        ),
                        pick(lang, "Versi terpasang", "Installed version"),
                        crate::updater::Version::current()
                    ));
                }
            }
            Ok(crate::updater::UpdateCheck::Available(release)) => {
                // RC8 2.4: cek (otomatis maupun manual) TIDAK
                // langsung memasang. Dialog ringkasan muncul;
                // pengguna memilih Pasang Sekarang atau Nanti.
                let summary = format!(
                    "{}: {} ({} {}).\n{}\n{}",
                    ui_text(lang, "update_available"),
                    release.tag,
                    pick(lang, "versi saat ini", "current version"),
                    crate::updater::Version::current(),
                    if release.prerelease {
                        pick(
                            lang,
                            "Rilis pratinjau; unduhan diverifikasi SHA-256 sebelum dipasang.",
                            "Pre-release; the download is SHA-256 verified before installing.",
                        )
                    } else {
                        pick(
                            lang,
                            "Unduhan diverifikasi SHA-256 sebelum dipasang.",
                            "The download is SHA-256 verified before installing.",
                        )
                    },
                    pick(
                        lang,
                        "Pengaturan dan hasil screenshot/rekaman Anda tetap aman.",
                        "Your settings and screenshots/recordings stay safe.",
                    )
                );
                set_status(summary.clone());
                crate::logging::log(&format!("update available {}", release.tag));
                if let Ok(mut slot) = pending.lock() {
                    *slot = Some(PendingUpdate { release, summary });
                }
                let _ = apply;
                let _ = &exit;
            }
            Err(error) => {
                crate::logging::log(&format!("update check failed: {error}"));
                // Automatic check stays quiet in the UI; manual
                // always ends in a firm dialog (RC9 5.3),
                // including network failure — status text alone
                // was easy to miss and left the CI screenshot
                // with no dialog at all.
                if apply {
                    let message = format!(
                        "{}: {error}",
                        pick(lang, "Cek pembaruan gagal", "Update check failed")
                    );
                    set_status(message.clone());
                    if let Ok(mut slot) = up_to_date_dialog.lock() {
                        *slot = Some(format!(
                            "{}: {message}",
                            pick(lang, "Peringatan", "Warning")
                        ));
                    }
                } else if let Ok(mut slot) = status.lock() {
                    slot.clear();
                }
            }
        }
        // RC10: indikator loading minimum ~450 ms agar tidak
        // berkedip satu frame pada cek manual yang cepat.
        if apply {
            let elapsed = started.elapsed();
            if elapsed < std::time::Duration::from_millis(450) {
                std::thread::sleep(std::time::Duration::from_millis(450) - elapsed);
            }
        }
        busy.store(false, Ordering::Relaxed);
    });
}

impl HubApp {
    /// Hide + close the Hub before spawning capture/record so it can never
    /// appear in the shot; the spawned mode waits 150-250 ms for DWM to
    /// remove the Hub before reading pixels. Esc/Batal and finished
    /// actions spawn the Hub back to the foreground.
    fn launch(&mut self, ctx: &eframe::egui::Context, mode: &str, args: &[&str]) {
        self.stop_level_meter();
        self.intentional_close = true;
        ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(false));
        ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
        spawn_mode_args_list(mode, args);
    }

    /// "Keluar" closes everything: tray process, Hub, and any recording.
    fn quit_all(&mut self, ctx: &eframe::egui::Context) {
        self.stop_level_meter();
        self.intentional_close = true;
        signal_named_event(w!("Local\\LukeCapture.QuitTray"));
        signal_named_event(w!("Local\\LukeCapture.RecordStop"));
        ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
    }

    /// Push the current Pre-Record audio settings into the live
    /// controls the meter thread reads every iteration.
    fn sync_level_controls(&self) {
        let controls = &self.level_controls;
        controls
            .mic_enabled
            .store(self.config.recording.microphone, Ordering::Relaxed);
        controls
            .system_enabled
            .store(self.config.recording.system_audio, Ordering::Relaxed);
        controls.mic_gain_bits.store(
            crate::audio::mic_volume_percent_to_gain(
                self.config.recording.microphone_volume_percent,
            )
            .to_bits(),
            Ordering::Relaxed,
        );
        controls
            .mic_muted
            .store(self.config.recording.microphone_muted, Ordering::Relaxed);
        controls
            .mic_agc
            .store(self.config.recording.microphone_agc, Ordering::Relaxed);
        controls.system_gain_bits.store(
            (self
                .config
                .recording
                .system_volume_percent
                .min(crate::audio::MAX_VOLUME_PERCENT) as f32
                / 100.0)
                .to_bits(),
            Ordering::Relaxed,
        );
        controls
            .system_muted
            .store(self.config.recording.system_muted, Ordering::Relaxed);
    }

    fn start_level_meter(&mut self) {
        if self.level_stop.is_some() {
            return;
        }
        self.sync_level_controls();
        let stop = Arc::new(AtomicBool::new(false));
        self.level_stop = Some(stop.clone());
        self.level_started = Some(std::time::Instant::now());
        self.mic_signal_seen.store(false, Ordering::Relaxed);
        // No stale values from a previous device/session: the
        // Windows endpoint level and both VU peaks restart from
        // unknown/zero (S0517/S0518).
        self.mic_windows_level
            .store(f32::NAN.to_bits(), Ordering::Relaxed);
        self.mic_level.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.system_level.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.level_controls
            .mic_state
            .store(AudioSourceState::Opening.to_u32(), Ordering::Relaxed);
        self.level_controls
            .system_state
            .store(AudioSourceState::Opening.to_u32(), Ordering::Relaxed);
        if let Ok(mut slot) = self.mic_open_error.lock() {
            *slot = None;
        }
        let mic_level = self.mic_level.clone();
        let system_level = self.system_level.clone();
        let mic_open_error = self.mic_open_error.clone();
        let mic_signal_seen = self.mic_signal_seen.clone();
        let mic_windows_level = self.mic_windows_level.clone();
        let controls = self.level_controls.clone();
        let microphone_device_id = self.config.recording.microphone_device_id.clone();
        let loopback_device_id = self.config.recording.loopback_device_id.clone();
        self.level_join = Some(std::thread::spawn(move || {
            // Devices open lazily, only while their toggle is ON,
            // so the OS microphone indicator stays off for a
            // disabled source (S0539). A failed open/read latches
            // Failed and retries after 2 s, never claims Live.
            let mut microphone: Option<crate::audio::windows::WasapiCapture> = None;
            let mut system: Option<crate::audio::windows::WasapiCapture> = None;
            let mut mic_retry_at: Option<std::time::Instant> = None;
            let mut system_retry_at: Option<std::time::Instant> = None;
            let mut mic_peak = 0.0f32;
            let mut system_peak = 0.0f32;
            let mut mic_agc = crate::audio::MicAgc::new();
            let mut last_windows_poll: Option<std::time::Instant> = None;
            let retry_due = |at: Option<std::time::Instant>| {
                at.is_none_or(|when| when <= std::time::Instant::now())
            };
            while !stop.load(Ordering::Relaxed) {
                // Windows endpoint level poll (2 s); a missing
                // endpoint clears the value instead of leaving a
                // stale warning behind (S0518).
                if last_windows_poll
                    .is_none_or(|when| when.elapsed() >= std::time::Duration::from_secs(2))
                {
                    last_windows_poll = Some(std::time::Instant::now());
                    let level =
                        crate::audio::windows::microphone_endpoint_volume(&microphone_device_id)
                            .unwrap_or(f32::NAN);
                    mic_windows_level.store(level.to_bits(), Ordering::Relaxed);
                }
                // --- microphone open/close follows the toggle ---
                if controls.mic_enabled.load(Ordering::Relaxed) {
                    if microphone.is_none() && retry_due(mic_retry_at) {
                        match crate::audio::windows::WasapiCapture::microphone_device(
                            &microphone_device_id,
                        ) {
                            Ok(capture) => {
                                microphone = Some(capture);
                                controls
                                    .mic_state
                                    .store(AudioSourceState::Live.to_u32(), Ordering::Relaxed);
                                if let Ok(mut slot) = mic_open_error.lock() {
                                    *slot = None;
                                }
                            }
                            Err(error) => {
                                crate::logging::log(&format!(
                                    "level meter: mikrofon gagal dibuka: {error}"
                                ));
                                // Fallback to the Windows default,
                                // but say so: badge shows FALLBACK
                                // with a warning, not plain ON
                                // (S0506).
                                let fallback = if microphone_device_id.trim().is_empty() {
                                    None
                                } else {
                                    crate::audio::windows::WasapiCapture::microphone_device("").ok()
                                };
                                match fallback {
                                    Some(capture) => {
                                        microphone = Some(capture);
                                        controls.mic_state.store(
                                            AudioSourceState::Fallback.to_u32(),
                                            Ordering::Relaxed,
                                        );
                                        if let Ok(mut slot) = mic_open_error.lock() {
                                            *slot = Some(
                                                tr(
                                                    "Mikrofon terpilih tidak tersedia; memakai mikrofon default Windows",
                                                    "Selected microphone is unavailable; using the Windows default microphone",
                                                )
                                                .to_string(),
                                            );
                                        }
                                    }
                                    None => {
                                        controls.mic_state.store(
                                            AudioSourceState::Failed.to_u32(),
                                            Ordering::Relaxed,
                                        );
                                        if let Ok(mut slot) = mic_open_error.lock() {
                                            *slot = Some(error);
                                        }
                                        mic_retry_at = Some(
                                            std::time::Instant::now()
                                                + std::time::Duration::from_secs(2),
                                        );
                                    }
                                }
                            }
                        }
                    }
                } else if microphone.is_some() {
                    microphone = None;
                    mic_retry_at = None;
                    controls
                        .mic_state
                        .store(AudioSourceState::Opening.to_u32(), Ordering::Relaxed);
                }
                // --- system loopback, same rules ---
                if controls.system_enabled.load(Ordering::Relaxed) {
                    if system.is_none() && retry_due(system_retry_at) {
                        match crate::audio::windows::WasapiCapture::system_loopback_device(
                            &loopback_device_id,
                        ) {
                            Ok(capture) => {
                                system = Some(capture);
                                controls
                                    .system_state
                                    .store(AudioSourceState::Live.to_u32(), Ordering::Relaxed);
                            }
                            Err(error) => {
                                crate::logging::log(&format!(
                                    "level meter: loopback gagal dibuka: {error}"
                                ));
                                controls
                                    .system_state
                                    .store(AudioSourceState::Failed.to_u32(), Ordering::Relaxed);
                                system_retry_at = Some(
                                    std::time::Instant::now() + std::time::Duration::from_secs(2),
                                );
                            }
                        }
                    }
                } else if system.is_some() {
                    system = None;
                    system_retry_at = None;
                    controls
                        .system_state
                        .store(AudioSourceState::Opening.to_u32(), Ordering::Relaxed);
                }
                // --- read + live gain/mute/AGC (S0509-S0513) ---
                let mic_gain = controls.mic_gain();
                let mic_muted = controls.mic_muted.load(Ordering::Relaxed);
                match microphone.as_ref().map(|capture| capture.read_normalized()) {
                    Some(Ok(mut samples)) => {
                        if controls.mic_agc.load(Ordering::Relaxed) && !mic_muted {
                            mic_agc.process(&mut samples, mic_gain);
                        }
                        let peak = if mic_muted {
                            0.0
                        } else {
                            (peak_of(&samples) * mic_gain).clamp(0.0, 1.0)
                        };
                        if peak > 0.0 {
                            mic_signal_seen.store(true, Ordering::Relaxed);
                        }
                        mic_peak = peak.max(mic_peak * 0.82);
                    }
                    Some(Err(error)) => {
                        // Read failure mid-session: badge goes
                        // FAILED at once, device reopens after
                        // the retry delay (S0507).
                        crate::logging::log(&format!("level meter: baca mikrofon gagal: {error}"));
                        microphone = None;
                        controls
                            .mic_state
                            .store(AudioSourceState::Failed.to_u32(), Ordering::Relaxed);
                        if let Ok(mut slot) = mic_open_error.lock() {
                            *slot = Some(error);
                        }
                        mic_retry_at =
                            Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
                        mic_peak *= 0.82;
                    }
                    None => mic_peak *= 0.82,
                }
                let system_gain = controls.system_gain();
                let system_muted = controls.system_muted.load(Ordering::Relaxed);
                match system.as_ref().map(|capture| capture.read_normalized()) {
                    Some(Ok(samples)) => {
                        let peak = if system_muted {
                            0.0
                        } else {
                            (peak_of(&samples) * system_gain).clamp(0.0, 1.0)
                        };
                        system_peak = peak.max(system_peak * 0.82);
                    }
                    Some(Err(error)) => {
                        crate::logging::log(&format!("level meter: baca loopback gagal: {error}"));
                        system = None;
                        controls
                            .system_state
                            .store(AudioSourceState::Failed.to_u32(), Ordering::Relaxed);
                        system_retry_at =
                            Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
                        system_peak *= 0.82;
                    }
                    None => system_peak *= 0.82,
                }
                mic_level.store(mic_peak.to_bits(), Ordering::Relaxed);
                system_level.store(system_peak.to_bits(), Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
            drop(microphone);
            drop(system);
        }));
    }

    fn stop_level_meter(&mut self) {
        if let Some(stop) = self.level_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        // JoinHandle disimpan; thread lama selesai dulu agar
        // tidak menimpa state thread baru.
        if let Some(join) = self.level_join.take() {
            let _ = join.join();
        }
        self.level_started = None;
        // A later start (possibly another device) must not show
        // the previous session's endpoint level or peaks.
        self.mic_windows_level
            .store(f32::NAN.to_bits(), Ordering::Relaxed);
        self.mic_level.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.system_level.store(0.0f32.to_bits(), Ordering::Relaxed);
    }

    /// Device lists refresh while Pre-Record is open, so a
    /// microphone plugged in after opening appears without
    /// leaving the screen (S0538). Enumeration is throttled.
    fn ensure_audio_devices(&mut self) {
        let stale = self
            .devices_loaded_at
            .is_none_or(|when| when.elapsed() >= std::time::Duration::from_secs(5));
        if !stale {
            return;
        }
        self.devices_loaded_at = Some(std::time::Instant::now());
        let mic_devices = crate::audio::windows::list_audio_devices(true);
        let loopback_devices = crate::audio::windows::list_audio_devices(false);
        if mic_devices.len() != self.mic_devices.len()
            || loopback_devices.len() != self.loopback_devices.len()
        {
            crate::logging::log(&format!(
                "perangkat audio: {} mikrofon, {} loopback",
                mic_devices.len(),
                loopback_devices.len()
            ));
        }
        self.mic_devices = mic_devices;
        self.loopback_devices = loopback_devices;
    }

    /// Manual "Cek Pembaruan": persist settings first (channel/toggle),
    /// then check + download/apply on a thread; exit is polled in ui().
    fn check_updates_now(&mut self) {
        // RC10 akar toast nyasar: simpan pengaturan SENYAP dan
        // bersihkan toast lama; klik Cek Update tidak boleh
        // memunculkan banner "Pengaturan berhasil disimpan".
        self.settings_toast = None;
        if !self.save_all_quiet(true) {
            // Persisting channel/toggle failed: say so and do not
            // continue the update on stale settings (S0894).
            let lang = self.prefs.language.clone();
            self.settings_toast = Some((
                format!(
                    "{}: {}",
                    pick(
                        &lang,
                        "Pengaturan gagal disimpan, cek pembaruan dibatalkan",
                        "Settings could not be saved, update check cancelled",
                    ),
                    self.status
                ),
                false,
                std::time::Instant::now(),
            ));
            return;
        }
        spawn_update_check(
            self.config.update_channel,
            true,
            self.prefs.language.clone(),
            UpdateCheckShared {
                status: self.update_status.clone(),
                busy: self.update_busy.clone(),
                exit: self.update_exit.clone(),
                pending: self.pending_update.clone(),
                up_to_date_dialog: self.up_to_date_dialog.clone(),
            },
        );
    }

    /// Pasang pembaruan yang disetujui pengguna di dialog.
    fn install_pending_update(&mut self, pending: PendingUpdate) {
        if self.update_busy.swap(true, Ordering::Relaxed) {
            return;
        }
        let lang = self.prefs.language.clone();
        let status = self.update_status.clone();
        let busy = self.update_busy.clone();
        let exit = self.update_exit.clone();
        std::thread::spawn(move || {
            let set_status = |text: String| {
                if let Ok(mut slot) = status.lock() {
                    *slot = text;
                }
            };
            set_status(format!(
                "{} {}...",
                pick(
                    &lang,
                    "Mengunduh dan memverifikasi pembaruan",
                    "Downloading and verifying update",
                ),
                pending.release.tag
            ));
            match crate::updater::download_and_apply(&pending.release) {
                Ok(kind) => {
                    crate::logging::log(&format!(
                        "update {} applied via {kind:?}; exiting",
                        pending.release.tag
                    ));
                    set_status(format!(
                        "{} {} {}. {}",
                        pick(&lang, "Pembaruan", "Update"),
                        pending.release.tag,
                        pick(&lang, "siap dipasang", "is ready to install"),
                        pick(
                            &lang,
                            "Aplikasi akan ditutup dan dibuka lagi.",
                            "The app will close and reopen.",
                        )
                    ));
                    exit.store(true, Ordering::Relaxed);
                }
                Err(error) => {
                    crate::logging::log(&format!("update apply failed: {error}"));
                    set_status(format!(
                        "{}: {error}",
                        pick(&lang, "Pembaruan gagal", "Update failed")
                    ));
                }
            }
            busy.store(false, Ordering::Relaxed);
        });
    }

    /// Dialog pembaruan tersedia (RC8 2.4): ringkasan + Pasang
    /// Sekarang / Nanti.
    fn pending_update_dialog(&mut self, ctx: &eframe::egui::Context, dark: bool) {
        let pending = self
            .pending_update
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        let Some(pending) = pending else {
            return;
        };
        let lang = self.prefs.language.clone();
        let mut install = false;
        let mut later = false;
        // RC10: modal + scrim; footer Hub tidak aktif di belakang,
        // toast simpan dibersihkan saat dialog dibuka.
        self.settings_toast = None;
        eframe::egui::Modal::new(eframe::egui::Id::unique("pending-update-modal")).show(
            ctx,
            |ui| {
                ui.set_max_width(420.0);
                ui.heading(pick(&lang, "Pembaruan Tersedia", "Update Available"));
                ui.add_space(6.0);
                ui.label(&pending.summary);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if hub_button_state(
                        ui,
                        dark,
                        Some(HubIcon::Check),
                        pick(&lang, "Pasang Sekarang", "Install Now"),
                        pick(
                            &lang,
                            "Unduh, verifikasi SHA-256, lalu pasang",
                            "Download, verify SHA-256, then install",
                        ),
                        eframe::egui::vec2(180.0, 40.0),
                        1,
                        true,
                    )
                    .clicked()
                    {
                        install = true;
                    }
                    if hub_button_state(
                        ui,
                        dark,
                        Some(HubIcon::Back),
                        pick(&lang, "Nanti", "Later"),
                        pick(
                            &lang,
                            "Tutup dialog; pembaruan tidak dipasang",
                            "Close this dialog; do not install",
                        ),
                        eframe::egui::vec2(140.0, 40.0),
                        0,
                        true,
                    )
                    .clicked()
                    {
                        later = true;
                    }
                });
            },
        );
        if install {
            if let Ok(mut slot) = self.pending_update.lock() {
                *slot = None;
            }
            self.install_pending_update(pending);
        } else if later {
            if let Ok(mut slot) = self.pending_update.lock() {
                *slot = None;
            }
            self.status = pick(
                &lang,
                "Pembaruan ditunda. Tekan Cek Pembaruan untuk memasang nanti.",
                "Update postponed. Press Check for Updates to install later.",
            )
            .to_string();
        }
    }

    /// RC9 5.3: dialog tegas hasil cek manual "sudah versi
    /// terbaru" + versi terpasang + OK.
    fn up_to_date_dialog_view(&mut self, ctx: &eframe::egui::Context, dark: bool) {
        let message = self
            .up_to_date_dialog
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        let Some(message) = message else {
            return;
        };
        let lang = self.prefs.language.clone();
        let mut ok = false;
        self.settings_toast = None;
        eframe::egui::Modal::new(eframe::egui::Id::unique("up-to-date-modal")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading(pick(&lang, "Cek Pembaruan", "Check for Updates"));
            ui.add_space(6.0);
            ui.label(eframe::egui::RichText::new(&message).size(15.0).strong());
            ui.add_space(8.0);
            if hub_button_state(
                ui,
                dark,
                Some(HubIcon::Check),
                "OK",
                pick(&lang, "Tutup dialog", "Close this dialog"),
                eframe::egui::vec2(140.0, 40.0),
                1,
                true,
            )
            .clicked()
            {
                ok = true;
            }
        });
        if ok && let Ok(mut slot) = self.up_to_date_dialog.lock() {
            *slot = None;
        }
    }

    fn update_status_text(&self) -> String {
        self.update_status
            .lock()
            .map(|slot| slot.clone())
            .unwrap_or_default()
    }

    fn save_all(&mut self) {
        let _ = self.save_all_quiet(false);
    }

    /// `quiet=true`: simpan tanpa toast (jalur Cek Update).
    /// Returns whether both files were written.
    fn save_all_quiet(&mut self, quiet: bool) -> bool {
        self.config.recording.countdown_seconds = self.countdown_ui;
        // A capture/record process may have recorded a newer Save-As
        // folder while this Hub was open; never revert it from memory.
        let fresh = load_ui_prefs();
        if !fresh.last_save_dir.trim().is_empty() {
            self.prefs.last_save_dir = fresh.last_save_dir;
        }
        // Mirrored prefs land in config.toml (primary) and ui-prefs.txt.
        self.prefs.apply_to_config(&mut self.config);
        if let Err(error) = apply_run_at_startup(self.config.run_at_startup) {
            crate::logging::log(&format!("Registry Run startup gagal diatur: {error}"));
        }
        // RC7 1.4: banner non-blocking bila config.toml lama memuat
        // kunci asing yang akan terhapus oleh save ini (detail di log).
        let unknown_warning = std::fs::read_to_string(default_config_path())
            .ok()
            .and_then(|text| crate::config::unknown_keys_warning(&text));
        let config_result = self.config.save(&default_config_path());
        // RC10: ui-prefs tidak ditulis bila config gagal disimpan.
        let prefs_result = if config_result.is_ok() {
            save_ui_prefs(&self.prefs)
        } else {
            Ok(())
        };
        self.status = match (config_result, prefs_result) {
            (Ok(()), Ok(())) => match unknown_warning {
                Some(warning) => format!(
                    "✓ {}. {warning}",
                    pick(
                        &self.prefs.language,
                        "Pengaturan berhasil disimpan",
                        "Settings saved successfully"
                    )
                ),
                None => format!(
                    "✓ {}",
                    pick(
                        &self.prefs.language,
                        "Pengaturan berhasil disimpan",
                        "Settings saved successfully"
                    )
                ),
            },
            (Err(error), _) => format!(
                "{}: {error}",
                pick(&self.prefs.language, "Gagal menyimpan", "Save failed")
            ),
            (_, Err(error)) => format!(
                "{}: {error}",
                pick(
                    &self.prefs.language,
                    "Gagal menyimpan preferensi",
                    "Saving preferences failed",
                )
            ),
        };
        // RC9 5.4: toast mengambang kontras tinggi ~2,5 detik,
        // bukan teks kecil di paling bawah halaman.
        let success = self.status.starts_with('✓');
        if quiet {
            self.settings_toast = None;
        } else {
            self.settings_toast = Some((self.status.clone(), success, std::time::Instant::now()));
        }
        success
    }

    /// Gambar toast simpan pengaturan mengambang di viewport
    /// (RC9 5.4); hilang sendiri setelah 2,5 detik.
    fn settings_toast_overlay(&mut self, ctx: &eframe::egui::Context) {
        let Some((text, success, shown_at)) = self.settings_toast.clone() else {
            return;
        };
        if shown_at.elapsed() >= std::time::Duration::from_millis(2500) {
            self.settings_toast = None;
            return;
        }
        // Satu repaint tepat saat toast berakhir, bukan polling
        // 100 ms selama toast tampil (RC9 7).
        ctx.request_repaint_after(
            std::time::Duration::from_millis(2500).saturating_sub(shown_at.elapsed()),
        );
        let fill = if success {
            eframe::egui::Color32::from_rgb(0x15, 0x80, 0x3D)
        } else {
            eframe::egui::Color32::from_rgb(0xB9, 0x1C, 0x1C)
        };
        eframe::egui::Area::new(eframe::egui::Id::unique("settings-save-toast"))
            .anchor(
                eframe::egui::Align2::CENTER_BOTTOM,
                eframe::egui::vec2(0.0, -76.0),
            )
            .order(eframe::egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                eframe::egui::Frame::new()
                    .fill(fill)
                    .corner_radius(10)
                    .inner_margin(eframe::egui::Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.label(
                            eframe::egui::RichText::new(&text)
                                .size(15.0)
                                .strong()
                                .color(eframe::egui::Color32::WHITE),
                        );
                    });
            });
    }

    /// RC9 5.4: Reset Pengaturan (pengganti Buka config.toml)
    /// setelah konfirmasi; cadangan .bak dibuat oleh
    /// reset_to_default, hasil rekaman tidak disentuh.
    fn reset_settings(&mut self) {
        let lang = self.prefs.language.clone();
        match Config::reset_to_default(&default_config_path()) {
            Ok(config) => {
                self.config = config;
                if self.config.output_directory.trim().is_empty() {
                    self.config.output_directory = self
                        .config
                        .resolved_output_directory()
                        .display()
                        .to_string();
                }
                self.prefs = UiPrefs::from_config(&self.config, self.prefs.hub_tray_toast_shown);
                let _ = save_ui_prefs(&self.prefs);
                self.countdown_ui = 0;
                self.ask_save_record = self.prefs.ask_save_location;
                self.applied_dark = None;
                let _ = apply_run_at_startup(false);
                reload_hub_hotkeys();
                signal_named_event(w!("Local\\LukeCapture.ReloadHotkeys"));
                if !self.prefs.close_to_tray {
                    signal_named_event(w!("Local\\LukeCapture.QuitTray"));
                }
                self.status = format!(
                    "✓ {}",
                    pick(
                        &lang,
                        "Pengaturan direset ke bawaan",
                        "Settings reset to defaults",
                    )
                );
                self.settings_toast = Some((self.status.clone(), true, std::time::Instant::now()));
            }
            Err(error) => {
                self.status = format!(
                    "{}: {error}",
                    pick(&lang, "Reset pengaturan gagal", "Resetting settings failed")
                );
                self.settings_toast = Some((self.status.clone(), false, std::time::Instant::now()));
            }
        }
    }
}

/// Nama tombol egui -> nama hotkey config (RC8 2.3).
fn egui_key_name(key: eframe::egui::Key) -> Option<String> {
    use eframe::egui::Key;
    let name = match key {
        Key::A => "A",
        Key::B => "B",
        Key::C => "C",
        Key::D => "D",
        Key::E => "E",
        Key::F => "F",
        Key::G => "G",
        Key::H => "H",
        Key::I => "I",
        Key::J => "J",
        Key::K => "K",
        Key::L => "L",
        Key::M => "M",
        Key::N => "N",
        Key::O => "O",
        Key::P => "P",
        Key::Q => "Q",
        Key::R => "R",
        Key::S => "S",
        Key::T => "T",
        Key::U => "U",
        Key::V => "V",
        Key::W => "W",
        Key::X => "X",
        Key::Y => "Y",
        Key::Z => "Z",
        Key::Num0 => "0",
        Key::Num1 => "1",
        Key::Num2 => "2",
        Key::Num3 => "3",
        Key::Num4 => "4",
        Key::Num5 => "5",
        Key::Num6 => "6",
        Key::Num7 => "7",
        Key::Num8 => "8",
        Key::Num9 => "9",
        Key::F1 => "F1",
        Key::F2 => "F2",
        Key::F3 => "F3",
        Key::F4 => "F4",
        Key::F5 => "F5",
        Key::F6 => "F6",
        Key::F7 => "F7",
        Key::F8 => "F8",
        Key::F9 => "F9",
        Key::F10 => "F10",
        Key::F11 => "F11",
        Key::F12 => "F12",
        Key::PrintScreen => "PrintScreen",
        Key::Pause => "Pause",
        Key::Space => "Space",
        Key::Enter => "Enter",
        Key::Tab => "Tab",
        Key::Backspace => "Backspace",
        Key::Delete => "Delete",
        Key::Insert => "Insert",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::ArrowLeft => "Left",
        Key::ArrowRight => "Right",
        Key::ArrowUp => "Up",
        Key::ArrowDown => "Down",
        _ => return None,
    };
    Some(name.to_string())
}

fn peak_of(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
        .clamp(0.0, 1.0)
}

/// The badge must not claim ON before the device opened, after
/// a failure, or on a silent fallback (batch 11).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MicBadgeState {
    Off,
    Opening,
    Live,
    Failed,
    Fallback,
}

impl MicBadgeState {
    fn from_source(enabled: bool, state: AudioSourceState) -> Self {
        if !enabled {
            Self::Off
        } else {
            match state {
                AudioSourceState::Opening => Self::Opening,
                AudioSourceState::Live => Self::Live,
                AudioSourceState::Failed => Self::Failed,
                AudioSourceState::Fallback => Self::Fallback,
            }
        }
    }
}

fn badge(ui: &mut eframe::egui::Ui, dark: bool, state: MicBadgeState, language: &str) {
    let colors = palette(dark);
    // Vector status dot (no glyph-font dependence) + label.
    let (label, color) = match state {
        MicBadgeState::Live => (pick(language, "AKTIF", "ON"), colors.green),
        MicBadgeState::Opening => (pick(language, "MEMBUKA", "OPENING"), colors.secondary),
        MicBadgeState::Failed => (pick(language, "GAGAL", "FAILED"), colors.amber),
        MicBadgeState::Fallback => (pick(language, "CADANGAN", "FALLBACK"), colors.amber),
        MicBadgeState::Off => (pick(language, "MATI", "OFF"), colors.red),
    };
    eframe::egui::Frame::group(ui.style())
        .fill(colors.card)
        .stroke(eframe::egui::Stroke::new(1.0, color))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(
                    eframe::egui::vec2(9.0, 9.0),
                    eframe::egui::Sense::hover(),
                );
                ui.painter().circle_filled(rect.center(), 4.0, color);
                ui.label(
                    eframe::egui::RichText::new(label)
                        .size(12.0)
                        .strong()
                        .color(color),
                );
            });
        });
}

/// Ikon vektor tombol Hub (RC7 Tahap 3, master 1.5): digambar
/// dengan garis/lingkaran egui, tajam di DPI berapa pun, tanpa
/// berkas gambar/font ikon tambahan.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HubIcon {
    Area,
    Fullscreen,
    Record,
    Edit,
    Keyboard,
    Folder,
    Settings,
    Back,
    Quit,
    Refresh,
    Play,
    Check,
    Copy,
}

fn draw_hub_icon(
    painter: &eframe::egui::Painter,
    icon: HubIcon,
    center: eframe::egui::Pos2,
    size: f32,
    color: eframe::egui::Color32,
    accent: eframe::egui::Color32,
) {
    use eframe::egui::{CornerRadius, Rect, Shape, Stroke, pos2, vec2};
    let h = size / 2.0;
    let stroke = Stroke::new(2.0, color);
    let line = |a: eframe::egui::Pos2, b: eframe::egui::Pos2| {
        painter.line_segment([a, b], stroke);
    };
    match icon {
        HubIcon::Area => {
            // Empat siku crop.
            let arm = size * 0.34;
            for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let corner = center + vec2(sx * h, sy * h);
                line(corner, corner - vec2(sx * arm, 0.0));
                line(corner, corner - vec2(0.0, sy * arm));
            }
        }
        HubIcon::Fullscreen => {
            // Monitor + kaki.
            let rect =
                Rect::from_center_size(center - vec2(0.0, size * 0.08), vec2(size, size * 0.72));
            painter.rect_stroke(
                rect,
                CornerRadius::same(2),
                stroke,
                eframe::egui::StrokeKind::Inside,
            );
            line(pos2(center.x, rect.bottom()), pos2(center.x, center.y + h));
            line(
                pos2(center.x - h * 0.55, center.y + h),
                pos2(center.x + h * 0.55, center.y + h),
            );
        }
        HubIcon::Record => {
            painter.circle_stroke(center, h, stroke);
            painter.circle_filled(center, size * 0.24, accent);
        }
        HubIcon::Edit => {
            // Pensil diagonal + garis bawah.
            let tip = center + vec2(-h * 0.85, h * 0.55);
            let top = center + vec2(h * 0.55, -h * 0.85);
            line(tip, top);
            line(top, top + vec2(h * 0.42, h * 0.42));
            line(
                top + vec2(h * 0.42, h * 0.42),
                tip + vec2(h * 0.42, h * 0.42),
            );
            line(tip + vec2(h * 0.42, h * 0.42), tip);
            line(
                pos2(center.x - h, center.y + h),
                pos2(center.x + h, center.y + h),
            );
        }
        HubIcon::Keyboard => {
            // RC9 3.3: keyboard untuk tombol hotkey (bukan roda
            // gigi): badan membulat + titik tombol + spasi.
            let rect = Rect::from_center_size(center, vec2(size, size * 0.72));
            painter.rect_stroke(
                rect,
                CornerRadius::same(3),
                stroke,
                eframe::egui::StrokeKind::Inside,
            );
            for row in 0..2 {
                for col in 0..4 {
                    painter.circle_filled(
                        pos2(
                            center.x + (col as f32 - 1.5) * size * 0.2,
                            center.y - size * 0.16 + row as f32 * size * 0.2,
                        ),
                        1.6,
                        color,
                    );
                }
            }
            line(
                pos2(center.x - h * 0.45, center.y + size * 0.24),
                pos2(center.x + h * 0.45, center.y + size * 0.24),
            );
        }
        HubIcon::Folder => {
            let points = vec![
                pos2(center.x - h, center.y + h * 0.75),
                pos2(center.x - h, center.y - h * 0.7),
                pos2(center.x - h * 0.25, center.y - h * 0.7),
                pos2(center.x + h * 0.15, center.y - h * 0.25),
                pos2(center.x + h, center.y - h * 0.25),
                pos2(center.x + h, center.y + h * 0.75),
                pos2(center.x - h, center.y + h * 0.75),
            ];
            painter.add(Shape::line(points, stroke));
        }
        HubIcon::Settings => {
            // Roda gigi: lingkaran + 8 jari-jari pendek.
            painter.circle_stroke(center, size * 0.3, stroke);
            for step in 0..8 {
                let angle = step as f32 * std::f32::consts::FRAC_PI_4;
                let dir = vec2(angle.cos(), angle.sin());
                line(center + dir * size * 0.36, center + dir * h);
            }
        }
        HubIcon::Back => {
            line(
                pos2(center.x + h * 0.8, center.y),
                pos2(center.x - h * 0.8, center.y),
            );
            line(
                pos2(center.x - h * 0.8, center.y),
                pos2(center.x - h * 0.1, center.y - h * 0.7),
            );
            line(
                pos2(center.x - h * 0.8, center.y),
                pos2(center.x - h * 0.1, center.y + h * 0.7),
            );
        }
        HubIcon::Quit => {
            line(
                center - vec2(h * 0.7, h * 0.7),
                center + vec2(h * 0.7, h * 0.7),
            );
            line(
                center + vec2(h * 0.7, -h * 0.7),
                center + vec2(-h * 0.7, h * 0.7),
            );
        }
        HubIcon::Refresh => {
            // Busur 300 derajat + kepala panah.
            let points: Vec<_> = (0..=20)
                .map(|step| {
                    let angle = -0.6 + step as f32 / 20.0 * 5.2;
                    center + vec2(angle.cos(), angle.sin()) * h * 0.85
                })
                .collect();
            let tip = points[20];
            painter.add(Shape::line(points, stroke));
            line(tip, tip + vec2(-size * 0.3, -size * 0.05));
            line(tip, tip + vec2(-size * 0.05, size * 0.3));
        }
        HubIcon::Play => {
            painter.add(Shape::convex_polygon(
                vec![
                    pos2(center.x - h * 0.55, center.y - h * 0.8),
                    pos2(center.x - h * 0.55, center.y + h * 0.8),
                    pos2(center.x + h * 0.85, center.y),
                ],
                color,
                Stroke::NONE,
            ));
        }
        HubIcon::Check => {
            painter.add(Shape::line(
                vec![
                    pos2(center.x - h * 0.85, center.y + h * 0.05),
                    pos2(center.x - h * 0.25, center.y + h * 0.7),
                    pos2(center.x + h * 0.9, center.y - h * 0.75),
                ],
                Stroke::new(2.5, color),
            ));
        }
        HubIcon::Copy => {
            let back = Rect::from_min_size(
                pos2(center.x - h * 0.35, center.y - h),
                vec2(size * 0.72, size * 0.85),
            );
            let front = Rect::from_min_size(
                pos2(center.x - h, center.y - h * 0.45),
                vec2(size * 0.72, size * 0.85),
            );
            painter.rect_stroke(
                back,
                CornerRadius::same(2),
                stroke,
                eframe::egui::StrokeKind::Inside,
            );
            painter.rect_filled(front, CornerRadius::same(2), accent);
            painter.rect_stroke(
                front,
                CornerRadius::same(2),
                stroke,
                eframe::egui::StrokeKind::Inside,
            );
        }
    }
}

/// Satu tombol Hub/Review dengan efek visual 4-state penuh
/// (RC7 Tahap 3, master 3.4), digambar manual karena
/// `egui::Button::fill` menimpa efek hover bawaan:
/// - normal: fill dasar + border 1 px,
/// - hover: tint + border aksen 1,5 px + kursor pointing hand,
/// - pressed/active: fill lebih gelap/kuat, label turun 1 px,
/// - focus keyboard: ring aksen 2 px di luar tombol,
/// - disabled: redup tegas (alpha teks/ikon 0,45, fill latar,
///   kursor not-allowed, tidak bisa diklik/focus).
///
/// `kind`: 0 sekunder, 1 primer teal, 2 bahaya, 3 hijau
/// "✓ Tersalin!". Ikon vektor opsional di kiri label (atau di
/// atas label untuk tombol besar >= 60 px).
#[allow(clippy::too_many_arguments)]
pub(crate) fn hub_button_state(
    ui: &mut eframe::egui::Ui,
    dark: bool,
    icon: Option<HubIcon>,
    label: &str,
    tooltip: &str,
    size: eframe::egui::Vec2,
    kind: u8,
    enabled: bool,
) -> eframe::egui::Response {
    use eframe::egui::{Color32, CornerRadius, FontFamily, FontId, Sense, Stroke, StrokeKind};
    let colors = palette(dark);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let green = Color32::from_rgb(0x15, 0x80, 0x3D);
    let (base_fill, base_text, accent) = match kind {
        1 => (colors.primary, Color32::WHITE, colors.primary),
        2 => (colors.card, colors.red, colors.red),
        3 => (green, Color32::WHITE, green),
        _ => (colors.card, colors.text, colors.teal),
    };
    let (fill, text_color, border, border_width) = if !enabled {
        (
            colors.bg,
            colors.secondary.gamma_multiply(0.65),
            colors.border.gamma_multiply(0.6),
            1.0,
        )
    } else if pressed {
        let fill = match kind {
            1 | 3 => mix_color(base_fill, Color32::BLACK, 0.25),
            2 => mix_color(colors.card, colors.red, 0.18),
            _ => colors.border,
        };
        (fill, base_text, accent, 1.5)
    } else if hovered {
        let fill = match kind {
            // Darken on hover: lightening dropped white label
            // text below 4.5:1 on the primary fill.
            1 | 3 => mix_color(base_fill, Color32::BLACK, 0.12),
            2 => mix_color(colors.card, colors.red, 0.08),
            _ => colors.bg,
        };
        (fill, base_text, accent, 1.5)
    } else {
        (
            base_fill,
            base_text,
            if kind == 0 || kind == 2 {
                colors.border
            } else {
                base_fill
            },
            1.0,
        )
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(8), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(border_width, border),
        StrokeKind::Inside,
    );
    if enabled && response.has_focus() {
        painter.rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(9),
            Stroke::new(2.0, accent),
            StrokeKind::Outside,
        );
    }
    let font_size = if kind == 1 || kind == 3 { 15.0 } else { 14.0 };
    let galley = painter.layout_no_wrap(
        label.to_string(),
        FontId::new(font_size, FontFamily::Proportional),
        text_color,
    );
    let press_offset = if pressed { 1.0 } else { 0.0 };
    let icon_accent = if !enabled {
        text_color
    } else if kind == 1 || kind == 3 {
        Color32::WHITE
    } else if icon == Some(HubIcon::Record) {
        colors.red
    } else {
        fill
    };
    match icon {
        Some(icon) if size.y >= 60.0 => {
            // Tombol besar: ikon di atas, label di bawah.
            draw_hub_icon(
                painter,
                icon,
                eframe::egui::pos2(rect.center().x, rect.top() + 24.0 + press_offset),
                26.0,
                text_color,
                icon_accent,
            );
            painter.galley(
                eframe::egui::pos2(
                    rect.center().x - galley.size().x / 2.0,
                    rect.bottom() - 14.0 - galley.size().y / 2.0 + press_offset,
                ),
                galley,
                text_color,
            );
        }
        Some(icon) => {
            let group_width = 20.0 + 8.0 + galley.size().x;
            let start_x = rect.center().x - group_width / 2.0;
            draw_hub_icon(
                painter,
                icon,
                eframe::egui::pos2(start_x + 10.0, rect.center().y + press_offset),
                20.0,
                text_color,
                icon_accent,
            );
            painter.galley(
                eframe::egui::pos2(
                    start_x + 28.0,
                    rect.center().y - galley.size().y / 2.0 + press_offset,
                ),
                galley,
                text_color,
            );
        }
        None => {
            painter.galley(
                eframe::egui::pos2(
                    rect.center().x - galley.size().x / 2.0,
                    rect.center().y - galley.size().y / 2.0 + press_offset,
                ),
                galley,
                text_color,
            );
        }
    }
    response
        .on_hover_cursor(if enabled {
            eframe::egui::CursorIcon::PointingHand
        } else {
            eframe::egui::CursorIcon::NotAllowed
        })
        .on_hover_text(tooltip)
}

pub(crate) fn hub_button(
    ui: &mut eframe::egui::Ui,
    dark: bool,
    label: &str,
    tooltip: &str,
    size: eframe::egui::Vec2,
    kind: u8,
) -> eframe::egui::Response {
    hub_button_state(ui, dark, None, label, tooltip, size, kind, true)
}

fn hub_icon_button(
    ui: &mut eframe::egui::Ui,
    dark: bool,
    icon: HubIcon,
    label: &str,
    tooltip: &str,
    size: eframe::egui::Vec2,
    kind: u8,
) -> eframe::egui::Response {
    hub_button_state(ui, dark, Some(icon), label, tooltip, size, kind, true)
}

fn secondary_button(
    ui: &mut eframe::egui::Ui,
    label: &str,
    tooltip: &str,
) -> eframe::egui::Response {
    // Dark flag only affects palette accents; secondary uses card/text.
    hub_button(
        ui,
        ui.visuals().dark_mode,
        label,
        tooltip,
        eframe::egui::vec2(ui.available_width(), 40.0),
        0,
    )
}

/// Baris slider volume Pre-Record: tombol -/+ aktif (langkah
/// 5%), slider draggable 0..max% (mic 300% RC9, sistem 150%),
/// angka % live, dan toggle mute. Nilai yang sama persis dipakai
/// sebagai gain PCM WASAPI sebelum encoder.
fn volume_slider_row(
    ui: &mut eframe::egui::Ui,
    dark: bool,
    language: &str,
    label: &str,
    percent: &mut u32,
    muted: &mut bool,
    max_percent: u32,
) {
    let colors = palette(dark);
    // Rapat vertikal: label + slider + skala tidak makan tempat
    // agar slider Volume suara sistem terlihat tanpa scroll.
    ui.spacing_mut().item_spacing.y = 3.0;
    *percent = (*percent).min(max_percent);
    // RC8 1.3: slider volume diberi label eksplisit agar tidak
    // tertukar dengan meter level (VU) di atasnya.
    ui.label(
        eframe::egui::RichText::new(format!("{} {label}", pick(language, "Volume", "Volume")))
            .size(12.0)
            .strong()
            .color(colors.secondary),
    );
    ui.horizontal(|ui| {
        if hub_button_state(
            ui,
            dark,
            None,
            "-",
            &format!(
                "{} {label} 5%",
                pick(language, "Kurangi volume", "Decrease")
            ),
            eframe::egui::vec2(36.0, 32.0),
            0,
            *percent > 0,
        )
        .clicked()
        {
            *percent = crate::audio::step_volume_percent_max(*percent, false, max_percent);
        }
        let slider_width = (ui.available_width() - 190.0).max(90.0);
        ui.add_sized(
            eframe::egui::vec2(slider_width, 32.0),
            eframe::egui::Slider::new(percent, 0..=max_percent)
                .show_value(false)
                .step_by(5.0),
        )
        .on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
        .on_hover_text(format!(
            "Volume {label}: {}",
            if max_percent > 150 {
                pick(
                    language,
                    "seret 0-100% normal (tanda 100% di bawah slider), boost 150-300% untuk mic kecil",
                    "drag 0-100% normal (100% mark below the slider), boost 150-300% for a quiet mic",
                )
            } else {
                pick(
                    language,
                    "seret 0-100% (tanda 100% di bawah slider), boost sampai 150%",
                    "drag 0-100% (100% mark below the slider), boost up to 150%",
                )
            }
        ));
        if hub_button_state(
            ui,
            dark,
            None,
            "+",
            &format!("{} {label} 5%", pick(language, "Tambah volume", "Increase")),
            eframe::egui::vec2(36.0, 32.0),
            0,
            *percent < max_percent,
        )
        .clicked()
        {
            *percent = crate::audio::step_volume_percent_max(*percent, true, max_percent);
        }
        ui.add_sized(
            eframe::egui::vec2(52.0, 32.0),
            eframe::egui::Label::new(
                eframe::egui::RichText::new(format!("{percent}%"))
                    .size(14.0)
                    .strong()
                    .color(if *muted || *percent == 0 {
                        colors.red
                    } else {
                        colors.text
                    }),
            ),
        );
        let mute_label = if *muted {
            pick(language, "Mute: AKTIF", "Mute: ON")
        } else {
            "Mute"
        };
        if hub_button(
            ui,
            dark,
            mute_label,
            &format!(
                "{} {label} {}",
                pick(language, "Bisukan", "Mute"),
                pick(
                    language,
                    "tanpa mengubah nilai slider",
                    "without changing the slider value",
                )
            ),
            eframe::egui::vec2(96.0, 32.0),
            if *muted { 2 } else { 0 },
        )
        .clicked()
        {
            *muted = !*muted;
        }
    });
    // Tanda skala: 0% kiri, 100% normal, max% kanan.
    ui.horizontal(|ui| {
        ui.add_space(40.0);
        let track = (ui.available_width() - 190.0).max(90.0);
        let (rect, _) = ui.allocate_exact_size(
            eframe::egui::vec2(track, 14.0),
            eframe::egui::Sense::hover(),
        );
        let painter = ui.painter();
        let tick_x = rect.left() + track * (100.0 / max_percent as f32);
        painter.line_segment(
            [
                eframe::egui::pos2(tick_x, rect.top()),
                eframe::egui::pos2(tick_x, rect.top() + 5.0),
            ],
            eframe::egui::Stroke::new(2.0, colors.secondary),
        );
        let max_label = format!("{max_percent}%");
        for (text, x, align) in [
            ("0%", rect.left(), eframe::egui::Align2::LEFT_TOP),
            ("100%", tick_x, eframe::egui::Align2::CENTER_TOP),
            (
                max_label.as_str(),
                rect.right(),
                eframe::egui::Align2::RIGHT_TOP,
            ),
        ] {
            painter.text(
                eframe::egui::pos2(x, rect.top() + 4.0),
                align,
                text,
                eframe::egui::FontId::proportional(10.0),
                colors.secondary,
            );
        }
    });
}

/// Label peringatan yang selalu wrap di lebar kolom saat ini.
/// `colored_label` polos di dalam kolom Pre-Record memanjang
/// melewati tepi kanan jendela (temuan screenshot CI
/// 04-pre-record: teks galat mikrofon terpotong kanan), karena
/// lebar wrap-nya tidak dibatasi lebar kolom. Di sini lebar
/// maksimum dikunci ke lebar tersedia dan mode wrap eksplisit.
fn wrapped_warning_label(ui: &mut eframe::egui::Ui, color: eframe::egui::Color32, text: String) {
    // Vector warning triangle instead of the U+26A0 glyph, whose
    // rendering depends on the fallback font (S0886).
    let text = text
        .strip_prefix("\u{26a0} ")
        .map(str::to_string)
        .unwrap_or(text);
    let width = ui.available_width().max(80.0);
    ui.horizontal_top(|ui| {
        let (rect, _) =
            ui.allocate_exact_size(eframe::egui::vec2(16.0, 16.0), eframe::egui::Sense::hover());
        let painter = ui.painter();
        let top = eframe::egui::pos2(rect.center().x, rect.top() + 1.0);
        let left = eframe::egui::pos2(rect.left() + 1.0, rect.bottom() - 1.0);
        let right = eframe::egui::pos2(rect.right() - 1.0, rect.bottom() - 1.0);
        painter.add(eframe::egui::Shape::convex_polygon(
            vec![top, right, left],
            color,
            eframe::egui::Stroke::NONE,
        ));
        painter.line_segment(
            [
                eframe::egui::pos2(rect.center().x, rect.top() + 6.0),
                eframe::egui::pos2(rect.center().x, rect.bottom() - 5.0),
            ],
            eframe::egui::Stroke::new(2.0, eframe::egui::Color32::WHITE),
        );
        painter.circle_filled(
            eframe::egui::pos2(rect.center().x, rect.bottom() - 3.0),
            1.2,
            eframe::egui::Color32::WHITE,
        );
        ui.scope(|ui| {
            ui.set_max_width((width - 24.0).max(60.0));
            ui.add(
                eframe::egui::Label::new(eframe::egui::RichText::new(text).size(12.5).color(color))
                    .wrap(),
            );
        });
    });
}

/// Meter level (VU) tersegmentasi RC8 1.3: 16 segmen hijau ->
/// kuning -> merah, berlabel "Level (VU)", jelas berbeda dari
/// slider volume di bawahnya. Ini hanya penunjuk, tidak dapat
/// diseret.
fn vu_meter_row(ui: &mut eframe::egui::Ui, dark: bool, language: &str, label: &str, level: f32) {
    let colors = palette(dark);
    ui.spacing_mut().item_spacing.y = 3.0;
    ui.label(
        eframe::egui::RichText::new(format!(
            "{} {label}",
            pick(language, "Level (VU)", "Level (VU)")
        ))
        .size(12.0)
        .strong()
        .color(colors.secondary),
    );
    let width = (ui.available_width() - 8.0).max(80.0);
    let (rect, _) = ui.allocate_exact_size(
        eframe::egui::vec2(width, 14.0),
        eframe::egui::Sense::hover(),
    );
    let painter = ui.painter();
    let segments = 16;
    let gap = 2.0;
    let segment_width = (width - gap * (segments - 1) as f32) / segments as f32;
    // RC10: 16 segmen dipetakan skala dB -60..0.
    let db = if level > 0.000_001 {
        20.0 * level.clamp(0.0, 1.0).log10()
    } else {
        -60.0
    };
    let fraction = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    let lit = (fraction * segments as f32).ceil() as i32;
    for index in 0..segments {
        let x = rect.left() + index as f32 * (segment_width + gap);
        let segment = eframe::egui::Rect::from_min_size(
            eframe::egui::pos2(x, rect.top()),
            eframe::egui::vec2(segment_width, 14.0),
        );
        let color = if index < lit {
            if index >= 14 {
                eframe::egui::Color32::from_rgb(0xDC, 0x26, 0x26)
            } else if index >= 11 {
                eframe::egui::Color32::from_rgb(0xF5, 0x9E, 0x0B)
            } else {
                eframe::egui::Color32::from_rgb(0x22, 0xC5, 0x5E)
            }
        } else {
            colors.card
        };
        painter.rect_filled(segment, 2.0, color);
    }
}

/// Dropdown perangkat audio (RC8 1.2). Mengembalikan true bila
/// pilihan berubah (level meter harus dibuka ulang).
fn audio_device_dropdown(
    ui: &mut eframe::egui::Ui,
    language: &str,
    id_salt: &str,
    devices: &[crate::audio::windows::AudioDeviceInfo],
    selected_id: &mut String,
) -> bool {
    let default_label = pick(language, "Default Windows", "Windows default");
    let selected_text = if selected_id.trim().is_empty() {
        match devices.iter().find(|device| device.is_default) {
            Some(device) => format!("{default_label} ({})", device.name),
            None => default_label.to_string(),
        }
    } else {
        devices
            .iter()
            .find(|device| &device.id == selected_id)
            .map(|device| device.name.clone())
            .unwrap_or_else(|| {
                pick(
                    language,
                    "Perangkat terpilih tidak ditemukan",
                    "Selected device not found",
                )
                .to_string()
            })
    };
    let mut changed = false;
    eframe::egui::ComboBox::from_id_salt(id_salt)
        .selected_text(selected_text)
        .width((ui.available_width() - 8.0).max(120.0))
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(selected_id.trim().is_empty(), default_label)
                .clicked()
                && !selected_id.trim().is_empty()
            {
                selected_id.clear();
                changed = true;
            }
            for device in devices {
                let label = if device.is_default {
                    format!("{} ({})", device.name, pick(language, "default", "default"))
                } else {
                    device.name.clone()
                };
                if ui
                    .selectable_label(selected_id == &device.id, label)
                    .clicked()
                    && selected_id != &device.id
                {
                    *selected_id = device.id.clone();
                    changed = true;
                }
            }
        })
        .response
        .on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
        .on_hover_text(pick(
            language,
            "Pilih perangkat fisik bila default direbut perangkat virtual",
            "Pick the physical device if a virtual device stole the default",
        ));
    changed
}

/// Baris ringkas profil perangkat + tombol reset rekomendasi.
/// Mengembalikan true bila tombol reset diklik.
fn device_profile_row(
    ui: &mut eframe::egui::Ui,
    dark: bool,
    language: &str,
    profile: &crate::device_profile::DeviceProfile,
) -> bool {
    let colors = palette(dark);
    ui.label(
        eframe::egui::RichText::new(profile.summary_line_lang(language))
            .size(12.0)
            .color(colors.secondary),
    )
    .on_hover_text(pick(
        language,
        "Rekomendasi dari spek perangkat ini (layar, CPU, RAM, encoder). Bukan kunci: preset dan FPS tetap bebas dipilih.",
        "Recommended from this device's specs (display, CPU, RAM, encoder). Not a lock: preset and FPS stay freely selectable.",
    ));
    hub_button(
        ui,
        dark,
        pick(
            language,
            "Reset ke Rekomendasi Perangkat",
            "Reset to Device Recommendation",
        ),
        pick(
            language,
            "Terapkan preset + FPS rekomendasi perangkat ini",
            "Apply this device's recommended preset + FPS",
        ),
        eframe::egui::vec2(280.0, 36.0),
        0,
    )
    .clicked()
}

impl HubApp {
    fn go_back(&mut self) {
        self.stop_level_meter();
        self.view = HubView::Main;
    }

    /// Header halaman dalam. `show_back=false` untuk Pre-Record:
    /// satu-satunya tombol Kembali ada di footer sticky (RC7
    /// Tahap 3, master 1.5 — tidak lagi ganda header+footer).
    fn back_header(&mut self, ui: &mut eframe::egui::Ui, dark: bool, title: &str, show_back: bool) {
        let colors = palette(dark);
        ui.horizontal(|ui| {
            if show_back
                && hub_icon_button(
                    ui,
                    dark,
                    HubIcon::Back,
                    ui_text(&self.prefs.language, "back"),
                    pick(
                        &self.prefs.language,
                        "Kembali ke Menu Utama (Alt+Left)",
                        "Back to Main Menu (Alt+Left)",
                    ),
                    eframe::egui::vec2(124.0, 36.0),
                    0,
                )
                .clicked()
            {
                self.go_back();
            }
            ui.label(
                eframe::egui::RichText::new(title)
                    .size(19.0)
                    .strong()
                    .color(colors.text),
            );
        });
        ui.separator();
    }

    fn start_recording(&mut self, ctx: &eframe::egui::Context) {
        self.prefs.ask_save_location = self.ask_save_record;
        self.save_all();
        let ask = self.ask_save_record;
        match self.record_area_mode.clone().as_str() {
            "area" => {
                if ask {
                    self.launch(ctx, "--record-area", &["--ask-save"]);
                } else {
                    self.launch(ctx, "--record-area", &[]);
                }
            }
            "window" => {
                if let Some(window) = self.record_windows.get(self.record_window_index) {
                    let rect = window.rect;
                    let args = [
                        rect.x.to_string(),
                        rect.y.to_string(),
                        rect.width.to_string(),
                        rect.height.to_string(),
                    ];
                    if ask {
                        self.launch(
                            ctx,
                            "--record",
                            &[&args[0], &args[1], &args[2], &args[3], "--ask-save"],
                        );
                    } else {
                        self.launch(ctx, "--record", &[&args[0], &args[1], &args[2], &args[3]]);
                    }
                } else {
                    self.status = pick(
                        &self.prefs.language,
                        "Pilih jendela dulu sebelum merekam.",
                        "Choose a window before recording.",
                    )
                    .to_string();
                }
            }
            _ => {
                if ask {
                    self.launch(ctx, "--record", &["--ask-save"]);
                } else {
                    self.launch(ctx, "--record", &[]);
                }
            }
        }
    }

    fn main_view(&mut self, ui: &mut eframe::egui::Ui, ctx: &eframe::egui::Context, dark: bool) {
        let colors = palette(dark);
        let lang = self.prefs.language.clone();
        // Maximize/fullscreen: konten terpusat vertikal secukupnya,
        // tidak menempel di atas dengan ruang kosong raksasa di bawah.
        let top_space = ((ui.available_height() - 440.0) / 2.0).clamp(0.0, 140.0);
        ui.add_space(top_space);
        // RC9 5.4: tanpa judul "Luke Capture" duplikat (sudah ada
        // di title bar jendela); header cukup tagline singkat.
        ui.label(
            eframe::egui::RichText::new(ui_text(&lang, "tagline"))
                .size(12.0)
                .color(colors.secondary),
        );
        ui.add_space(4.0);
        // Primary row: three big actions, ikon vektor + label
        // (RC7 Tahap 3, master 1.5).
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 16.0) / 3.0;
            let size = eframe::egui::vec2(width, 76.0);
            if hub_icon_button(
                ui,
                dark,
                HubIcon::Area,
                ui_text(&lang, "capture_area"),
                &format!(
                    "{} ({})",
                    pick(&lang, "Pilih area layar", "Select a screen area"),
                    self.config.hotkeys.screenshot_region
                ),
                size,
                1,
            )
            .clicked()
            {
                self.launch(ctx, "--overlay", &[]);
            }
            if hub_icon_button(
                ui,
                dark,
                HubIcon::Fullscreen,
                ui_text(&lang, "fullscreen"),
                &format!(
                    "{} ({})",
                    pick(&lang, "Ambil seluruh layar", "Capture the whole screen"),
                    self.config.hotkeys.screenshot_fullscreen
                ),
                size,
                0,
            )
            .clicked()
            {
                self.launch(ctx, "--fullscreen", &[]);
            }
            if hub_icon_button(
                ui,
                dark,
                HubIcon::Record,
                ui_text(&lang, "record_screen"),
                &format!(
                    "{} ({})",
                    pick(
                        &lang,
                        "Atur dan mulai rekaman",
                        "Set up and start recording"
                    ),
                    self.config.hotkeys.toggle_recording
                ),
                size,
                0,
            )
            .clicked()
            {
                self.record_windows = list_windows().unwrap_or_default();
                self.view = HubView::Record;
                self.start_level_meter();
            }
        });
        // Secondary actions: Edit Gambar (File) | Edit Video
        // (File) sejajar (RC11 1.4), lalu Folder Hasil |
        // Pengaturan. RC9 5.4: Sematkan dihapus dari Hub (pindah
        // ikon Pin di toolbar Editor).
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 8.0) / 2.0;
            let size = eframe::egui::vec2(width, 44.0);
            if hub_icon_button(
                ui,
                dark,
                HubIcon::Edit,
                ui_text(&lang, "open_editor"),
                pick(
                    &lang,
                    "Pilih gambar dari disk, lalu edit",
                    "Pick an image from disk, then edit it",
                ),
                size,
                0,
            )
            .clicked()
                && let Some(path) = open_image_dialog(&self.config)
            {
                let path = path.display().to_string();
                self.launch(ctx, "--editor", &[&path]);
            }
            if hub_icon_button(
                ui,
                dark,
                HubIcon::Play,
                pick(&lang, "Edit Video (File)", "Edit Video (File)"),
                pick(
                    &lang,
                    "Pilih video lama dari disk, lalu edit",
                    "Pick an existing video from disk, then edit it",
                ),
                size,
                0,
            )
            .clicked()
                && let Some(path) = open_video_dialog(&self.config)
            {
                let path = path.display().to_string();
                self.launch(ctx, "--video-editor", &[&path]);
            }
        });
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 8.0) / 2.0;
            let size = eframe::egui::vec2(width, 44.0);
            if hub_icon_button(
                ui,
                dark,
                HubIcon::Folder,
                ui_text(&lang, "output_folder"),
                pick(
                    &lang,
                    "Buka folder hasil capture",
                    "Open the captures folder",
                ),
                size,
                0,
            )
            .clicked()
            {
                open_captures_folder();
            }
            if hub_icon_button(
                ui,
                dark,
                HubIcon::Settings,
                ui_text(&lang, "settings"),
                pick(
                    &lang,
                    "Folder, tema, hotkey, dan perilaku simpan",
                    "Folder, theme, hotkeys, and save behavior",
                ),
                size,
                0,
            )
            .clicked()
            {
                self.view = HubView::Settings;
            }
        });
        ui.add_space(6.0);
        ui.separator();
        // Honest lifecycle footer, always visible, never clipped.
        ui.label(
            eframe::egui::RichText::new(if self.prefs.close_to_tray {
                ui_text(&lang, "close_to_tray_note")
            } else {
                ui_text(&lang, "close_quits")
            })
            .size(12.0)
            .color(colors.secondary),
        );
        let update_status = self.update_status_text();
        let status_line = if !update_status.is_empty() {
            update_status
        } else {
            self.status.clone()
        };
        ui.add_sized(
            eframe::egui::vec2(ui.available_width(), 18.0),
            eframe::egui::Label::new(
                eframe::egui::RichText::new(status_line)
                    .size(12.0)
                    .color(colors.secondary),
            )
            .truncate(),
        );
        ui.horizontal(|ui| {
            ui.label(
                eframe::egui::RichText::new(format!(
                    "{} {}",
                    ui_text(&lang, "version"),
                    env!("CARGO_PKG_VERSION")
                ))
                .size(12.0)
                .color(colors.secondary),
            );
            if self.update_busy.load(Ordering::Relaxed) {
                ui.spinner();
            }
            // Sibuk memeriksa: tombol disabled redup tegas, bukan
            // tampak aktif tetapi diam saat diklik (master 3.4).
            let busy = self.update_busy.load(Ordering::Relaxed);
            if hub_button_state(
                ui,
                dark,
                Some(HubIcon::Refresh),
                if busy {
                    ui_text(&lang, "checking_update")
                } else {
                    ui_text(&lang, "check_update")
                },
                pick(
                    &lang,
                    "Periksa versi baru; bila ada, unduh, verifikasi, dan pasang",
                    "Check for a new version; download, verify, and install if available",
                ),
                eframe::egui::vec2(168.0, 36.0),
                0,
                !busy,
            )
            .clicked()
            {
                self.check_updates_now();
            }
            ui.with_layout(
                eframe::egui::Layout::right_to_left(eframe::egui::Align::Center),
                |ui| {
                    if hub_icon_button(
                        ui,
                        dark,
                        HubIcon::Quit,
                        ui_text(&lang, "quit"),
                        pick(
                            &lang,
                            "Tutup Luke Capture sepenuhnya, termasuk system tray",
                            "Quit Luke Capture completely, including the system tray",
                        ),
                        eframe::egui::vec2(112.0, 36.0),
                        2,
                    )
                    .clicked()
                    {
                        self.quit_all(ctx);
                    }
                },
            );
        });
    }

    fn record_view(&mut self, ui: &mut eframe::egui::Ui, dark: bool) {
        let colors = palette(dark);
        let lang = self.prefs.language.clone();
        self.ensure_audio_devices();
        // Slider/mute/AGC/toggle changes reach the VU thread on
        // this frame, not only at meter start.
        self.sync_level_controls();
        // Jarak vertikal rapat (4 px, bukan 8) di kedua kolom:
        // seluruh kontrol audio termasuk slider Volume suara
        // sistem terlihat tanpa scroll pada tinggi jendela
        // default; ScrollArea tetap pengaman layar kecil.
        ui.spacing_mut().item_spacing.y = 4.0;
        // Two compact columns; sticky footer is drawn by ui() below.
        ui.columns(2, |columns| {
            // Left: area, preset, FPS.
            let ui = &mut columns[0];
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(
                eframe::egui::RichText::new(ui_text(&lang, "record_area"))
                    .size(15.0)
                    .strong()
                    .color(colors.text),
            );
            for (value, label) in [
                ("fullscreen", ui_text(&lang, "fullscreen")),
                ("area", ui_text(&lang, "area")),
                ("window", ui_text(&lang, "window")),
            ] {
                ui.radio_value(&mut self.record_area_mode, value.to_string(), label)
                    .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
            }
            if self.record_area_mode == "window" {
                if self.record_windows.is_empty() {
                    ui.label(
                        eframe::egui::RichText::new(pick(
                            &lang,
                            "Tidak ada jendela yang dapat dipilih.",
                            "No window can be selected.",
                        ))
                        .size(12.0)
                        .color(colors.secondary),
                    );
                } else {
                    let titles: Vec<String> = self
                        .record_windows
                        .iter()
                        .map(|window| {
                            let title: String = window.title.chars().take(40).collect();
                            format!("{title} ({} x {})", window.rect.width, window.rect.height)
                        })
                        .collect();
                    let selected = titles
                        .get(self.record_window_index)
                        .cloned()
                        .unwrap_or_default();
                    eframe::egui::ComboBox::from_id_salt("record-window")
                        .selected_text(selected)
                        .width(ui.available_width() - 8.0)
                        .show_ui(ui, |ui| {
                            for (index, title) in titles.iter().enumerate() {
                                ui.selectable_value(&mut self.record_window_index, index, title)
                                    .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                            }
                        })
                        .response
                        .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                }
            }
            ui.add_space(4.0);
            ui.label(
                eframe::egui::RichText::new(ui_text(&lang, "quality_preset"))
                    .size(15.0)
                    .strong()
                    .color(colors.text),
            );
            for (value, label, tooltip) in [
                (
                    "hemat",
                    pick(&lang, "Hemat 720p", "Saver 720p"),
                    pick(
                        &lang,
                        "Paling ringan untuk CPU/iGPU lama, file kecil",
                        "Lightest for old CPU/iGPU, small file",
                    ),
                ),
                (
                    "seimbang",
                    pick(&lang, "Seimbang (maks 1080p)", "Balanced (up to 1080p)"),
                    pick(
                        &lang,
                        "Keseimbangan kualitas dan beban",
                        "Balance of quality and load",
                    ),
                ),
                (
                    "tajam",
                    pick(&lang, "Tajam native", "Sharp native"),
                    pick(
                        &lang,
                        "Resolusi penuh layar, beban paling berat",
                        "Full screen resolution, heaviest load",
                    ),
                ),
            ] {
                ui.radio_value(&mut self.config.recording.preset, value.to_string(), label)
                    .on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
                    .on_hover_text(tooltip);
            }
            // RC7 Tahap 2: pilihan FPS mengikuti profil perangkat
            // (rendah 24|30|60; layar refresh tinggi sampai 90/120).
            // Nilai config di-snap ke pilihan perangkat ini, tetapi
            // pengguna tetap bebas memilih 60 di laptop lama.
            self.config.recording.fps = self.profile.effective_fps(self.config.recording.fps);
            ui.horizontal(|ui| {
                ui.label("FPS");
                for fps in self.profile.fps_options.clone() {
                    ui.radio_value(&mut self.config.recording.fps, fps, format!("{fps}"))
                        .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                }
            });
            if crate::device_profile::frame_drop_note_needed(
                self.profile.class,
                self.config.recording.fps,
            ) {
                ui.label(
                    eframe::egui::RichText::new(pick(
                        &lang,
                        "60 FPS di perangkat ini bisa drop frame; 30 FPS lebih mulus.",
                        "60 FPS on this device may drop frames; 30 FPS is smoother.",
                    ))
                    .size(12.0)
                    .color(colors.secondary),
                );
            }
            if self.config.recording.preset == "tajam" {
                ui.label(
                    eframe::egui::RichText::new(pick(
                        &lang,
                        "Tajam = resolusi native; di CPU/iGPU lama bisa drop frame.",
                        "Sharp = native resolution; may drop frames on old CPU/iGPU.",
                    ))
                    .size(12.0)
                    .color(colors.red),
                );
            }
            // RC9 T2: Hitung Mundur + Penyimpanan di kolom kiri
            // (seimbang) agar kolom kanan khusus audio dan slider
            // Volume suara sistem tidak terpotong di bawah tepi.
            ui.add_space(4.0);
            ui.label(
                eframe::egui::RichText::new(ui_text(&lang, "countdown"))
                    .size(15.0)
                    .strong()
                    .color(colors.text),
            );
            ui.horizontal(|ui| {
                for seconds in [0u32, 3, 5] {
                    ui.radio_value(
                        &mut self.countdown_ui,
                        seconds,
                        if seconds == 0 {
                            "0".to_string()
                        } else {
                            format!("{seconds} {}", pick(&lang, "dtk", "s"))
                        },
                    )
                    .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                }
            });
            ui.add_space(4.0);
            ui.label(
                eframe::egui::RichText::new(ui_text(&lang, "storage"))
                    .size(15.0)
                    .strong()
                    .color(colors.text),
            );
            ui.radio_value(
                &mut self.ask_save_record,
                true,
                ui_text(&lang, "ask_location"),
            )
            .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
            ui.radio_value(
                &mut self.ask_save_record,
                false,
                ui_text(&lang, "auto_save"),
            )
            .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
            // Right: audio saja (mikrofon + suara sistem penuh).
            let ui = &mut columns[1];
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(
                eframe::egui::RichText::new(ui_text(&lang, "audio"))
                    .size(15.0)
                    .strong()
                    .color(colors.text),
            );
            // Baca status mic sekali, lalu pakai untuk badge dan peringatan.
            let mic_error = self
                .mic_open_error
                .lock()
                .ok()
                .and_then(|slot| slot.clone());
            let mic_badge = MicBadgeState::from_source(
                self.config.recording.microphone,
                AudioSourceState::from_u32(
                    self.level_controls.mic_state.load(Ordering::Relaxed),
                ),
            );
            ui.horizontal(|ui| {
                ui.checkbox(
                    &mut self.config.recording.microphone,
                    ui_text(&lang, "microphone"),
                )
                .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                badge(ui, dark, mic_badge, &lang);
            });
            let mic_devices = self.mic_devices.clone();
            if audio_device_dropdown(
                ui,
                &lang,
                "mic-device",
                &mic_devices,
                &mut self.config.recording.microphone_device_id,
            ) {
                self.stop_level_meter();
                self.start_level_meter();
            }
            // Peringatan mikrofon kosong/akses ditolak (RC8 1.2).
            // `mic_error` sudah dibaca di atas agar badge dan peringatan
            // memakai nilai yang sama.
            if self.config.recording.microphone
                && matches!(mic_badge, MicBadgeState::Failed | MicBadgeState::Fallback)
            {
                if let Some(error) = mic_error {
                    wrapped_warning_label(
                        ui,
                        colors.red,
                        format!(
                            "⚠ {}: {error}",
                            pick(
                                &lang,
                                "Mikrofon tidak dapat dibuka (akses ditolak/perangkat tidak tersedia)",
                                "Microphone cannot be opened (access denied/device unavailable)",
                            )
                        ),
                    );
                } else if !self.mic_signal_seen.load(Ordering::Relaxed)
                    && self
                        .level_started
                        .is_some_and(|started| started.elapsed().as_secs() >= 2)
                {
                    wrapped_warning_label(
                        ui,
                        colors.amber,
                        pick(
                            &lang,
                            "⚠ Sinyal mikrofon kosong. Periksa pilihan perangkat di atas (mungkin perangkat virtual).",
                            "⚠ Microphone signal is empty. Check the device choice above (possibly a virtual device).",
                        )
                        .to_string(),
                    );
                }
            }
            let level = f32::from_bits(self.mic_level.load(Ordering::Relaxed));
            vu_meter_row(ui, dark, &lang, pick(&lang, "mikrofon", "microphone"), level);
            volume_slider_row(
                ui,
                dark,
                &lang,
                pick(&lang, "mikrofon", "microphone"),
                &mut self.config.recording.microphone_volume_percent,
                &mut self.config.recording.microphone_muted,
                crate::audio::MAX_MIC_VOLUME_PERCENT,
            );
            ui.checkbox(
                &mut self.config.recording.microphone_agc,
                pick(
                    &lang,
                    "Perkuat suara mic otomatis (AGC)",
                    "Auto-boost microphone (AGC)",
                ),
            )
            .on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
            .on_hover_text(pick(
                &lang,
                "Mengangkat suara mic yang kecil secara otomatis; total penguatan dibatasi 300%",
                "Automatically lifts a quiet microphone; total gain is capped at 300%",
            ));
            // Petunjuk level mic Windows <50% (RC9): slider
            // aplikasi penuh pun tetap kecil bila level Windows
            // rendah.
            let windows_level = f32::from_bits(self.mic_windows_level.load(Ordering::Relaxed));
            if self.config.recording.microphone
                && windows_level.is_finite()
                && windows_level < 0.5
            {
                wrapped_warning_label(
                    ui,
                    colors.amber,
                    format!(
                        "⚠ {} {:.0}%. {}",
                        pick(
                            &lang,
                            "Level mikrofon di Windows hanya",
                            "Windows microphone level is only",
                        ),
                        windows_level * 100.0,
                        pick(
                            &lang,
                            "Naikkan di Pengaturan Windows > Suara > Mikrofon agar suara tidak kecil.",
                            "Raise it in Windows Settings > Sound > Microphone so your voice is not quiet.",
                        )
                    ),
                );
            }
            ui.horizontal(|ui| {
                ui.checkbox(
                    &mut self.config.recording.system_audio,
                    ui_text(&lang, "system_audio"),
                )
                .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                badge(
                    ui,
                    dark,
                    MicBadgeState::from_source(
                        self.config.recording.system_audio,
                        AudioSourceState::from_u32(
                            self.level_controls.system_state.load(Ordering::Relaxed),
                        ),
                    ),
                    &lang,
                );
            });
            let loopback_devices = self.loopback_devices.clone();
            if audio_device_dropdown(
                ui,
                &lang,
                "loopback-device",
                &loopback_devices,
                &mut self.config.recording.loopback_device_id,
            ) {
                self.stop_level_meter();
                self.start_level_meter();
            }
            let level = f32::from_bits(self.system_level.load(Ordering::Relaxed));
            vu_meter_row(
                ui,
                dark,
                &lang,
                pick(&lang, "suara sistem", "system audio"),
                level,
            );
            volume_slider_row(
                ui,
                dark,
                &lang,
                pick(&lang, "suara sistem", "system audio"),
                &mut self.config.recording.system_volume_percent,
                &mut self.config.recording.system_muted,
                crate::audio::MAX_VOLUME_PERCENT,
            );
            ui.checkbox(
                &mut self.config.recording.show_cursor,
                pick(&lang, "Tampilkan kursor di rekaman", "Show cursor in recording"),
            )
            .on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
            .on_hover_text(pick(
                &lang,
                "Default ON: kursor mouse ikut terekam (WGC/DXGI/GDI)",
                "Default ON: the mouse cursor is recorded (WGC/DXGI/GDI)",
            ));
            ui.checkbox(
                &mut self.config.recording.save_metadata_sidecar,
                pick(
                    &lang,
                    "Simpan .lcmeta.json di samping MP4",
                    "Save .lcmeta.json beside the MP4",
                ),
            )
            .on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
            .on_hover_text(pick(
                &lang,
                "OFF (default): metadata disimpan internal di %APPDATA%\\LukeCapture\\meta, folder hasil bersih",
                "OFF (default): metadata is stored internally in %APPDATA%\\LukeCapture\\meta, output folder stays clean",
            ));
            // RC8 3.1: Zoom disembunyikan jujur (live zoom belum
            // nyata); tidak ada lagi catatan/tombol penanda zoom.
        });
        ui.add_space(4.0);
        let profile = self.profile.clone();
        if device_profile_row(ui, dark, &lang, &profile) {
            profile.apply_recommendation(&mut self.config.recording);
            self.status = format!(
                "{}: {}",
                pick(&lang, "Diterapkan", "Applied"),
                profile.summary_line_lang(&lang)
            );
        }
        if !self.status.is_empty() {
            ui.label(
                eframe::egui::RichText::new(&self.status)
                    .size(12.0)
                    .color(colors.secondary),
            );
        }
    }

    fn settings_view(&mut self, ui: &mut eframe::egui::Ui, dark: bool) {
        let colors = palette(dark);
        let lang = self.prefs.language.clone();
        eframe::egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.label(
                    eframe::egui::RichText::new(ui_text(&lang, "output_folder"))
                        .size(15.0)
                        .strong()
                        .color(colors.text),
                );
                ui.add_sized(
                    eframe::egui::vec2(ui.available_width(), 36.0),
                    eframe::egui::TextEdit::singleline(&mut self.config.output_directory),
                )
                .on_hover_text(pick(&lang, "Folder tujuan screenshot dan rekaman", "Destination folder for screenshots and recordings"));
                ui.horizontal(|ui| {
                    if hub_button_state(ui, dark, Some(HubIcon::Folder), ui_text(&lang, "choose_folder"), pick(&lang, "Pilih folder hasil dengan dialog Windows", "Pick the output folder with the Windows dialog"), eframe::egui::vec2(160.0, 36.0), 0, true)
                        .clicked()
                        && let Some(folder) =
                            pick_folder_dialog(&self.config.resolved_output_directory())
                    {
                        self.config.output_directory = folder.display().to_string();
                    }
                    if hub_button_state(ui, dark, Some(HubIcon::Folder), pick(&lang, "Buka Folder Hasil", "Open Output Folder"), pick(&lang, "Buka folder hasil di Explorer", "Open the output folder in Explorer"), eframe::egui::vec2(160.0, 36.0), 0, true)
                        .clicked()
                    {
                        open_captures_folder();
                    }
                });
                ui.checkbox(
                    &mut self.prefs.close_to_tray,
                    pick(&lang, "Tetap aktif di system tray saat jendela ditutup (untuk hotkey global)", "Stay in the system tray when the window closes (for global hotkeys)"),
                )
                .on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
                .on_hover_text(
                    pick(&lang, "OFF (default): menutup jendela menutup Luke Capture sepenuhnya; hotkey global hanya aktif selama jendela terbuka. ON: hanya proses tray ringan yang tetap berjalan.", "OFF (default): closing the window quits Luke Capture completely; global hotkeys work only while the window is open. ON: only the light tray process keeps running."),
                );
                ui.checkbox(
                    &mut self.config.run_at_startup,
                    pick(&lang, "Jalankan saat Windows menyala", "Run when Windows starts"),
                )
                .on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
                .on_hover_text(
                    pick(&lang, "OFF (default): tidak ada entri Startup/Registry Run. ON: Luke Capture (tray ringan) jalan saat login; dimatikan di sini atau uninstall mencabutnya bersih.", "OFF (default): no Startup/Registry Run entry. ON: Luke Capture (light tray) runs at login; turning it off here or uninstalling removes it cleanly."),
                );
                ui.checkbox(
                    &mut self.prefs.auto_save_screenshot,
                    pick(&lang, "Simpan otomatis screenshot ke folder default", "Automatically save screenshots to the default folder"),
                )
                .on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
                .on_hover_text(
                    pick(&lang, "OFF (default): screenshot hanya ke clipboard/editor; file ditulis saat Simpan ditekan.", "OFF (default): screenshots go only to clipboard/editor; the file is written when Save is pressed."),
                );
                ui.checkbox(
                    &mut self.prefs.ask_save_location,
                    pick(&lang, "Selalu tanya lokasi penyimpanan setiap kali menyimpan", "Always ask where to save, every time"),
                )
                .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                // RC7 Tahap 2: profil adaptif perangkat di Pengaturan.
                let profile = self.profile.clone();
                if device_profile_row(ui, dark, &lang, &profile) {
                    profile.apply_recommendation(&mut self.config.recording);
                    self.status = format!(
                        "{} ({}). {}",
                        pick(&lang, "Preset/FPS rekomendasi diterapkan", "Recommended preset/FPS applied"),
                        profile.summary_line_lang(&lang),
                        pick(&lang, "Tekan Simpan Pengaturan untuk menyimpan.", "Press Save Settings to store it.")
                    );
                }
                ui.checkbox(&mut self.config.open_editor_after_capture, pick(&lang, "Buka editor setelah capture", "Open the editor after a capture"))
                    .on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
                    .on_hover_text(pick(&lang, "OFF: Quick Action Bar (Salin | Simpan | Edit | Sematkan | Menu Utama)", "OFF: Quick Action Bar (Copy | Save | Edit | Pin | Main Menu)"));
                ui.checkbox(&mut self.config.copy_to_clipboard, pick(&lang, "Salin ke clipboard", "Copy to clipboard"))
                    .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                ui.horizontal(|ui| {
                    ui.label(ui_text(&lang, "language"));
                    ui.radio_value(&mut self.prefs.language, "id".to_string(), "Indonesia")
                        .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                    ui.radio_value(&mut self.prefs.language, "en".to_string(), "English")
                        .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                });
                ui.horizontal(|ui| {
                    ui.label(pick(&lang, "Tema", "Theme"));
                    for (value, label) in
                        [("system", pick(&lang, "Sistem", "System")), ("light", pick(&lang, "Terang", "Light")), ("dark", pick(&lang, "Gelap", "Dark"))]
                    {
                        if ui
                            .radio_value(&mut self.prefs.theme, value.to_string(), label)
                            .on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            self.applied_dark = None;
                        }
                    }
                });
                ui.checkbox(&mut self.prefs.auto_update_check, pick(&lang, "Cek pembaruan otomatis", "Check for updates automatically"))
                    .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                ui.horizontal(|ui| {
                    ui.label(pick(&lang, "Kanal pembaruan", "Update channel"));
                    ui.radio_value(&mut self.config.update_channel, UpdateChannel::Stable, pick(&lang, "Stabil", "Stable"))
                        .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                    ui.radio_value(&mut self.config.update_channel, UpdateChannel::PreRelease, pick(&lang, "Pra-rilis", "Pre-release"))
                        .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                });
                ui.label(
                    eframe::egui::RichText::new(pick(&lang, "Hotkey global", "Global hotkeys"))
                        .size(15.0)
                        .strong()
                        .color(colors.text),
                );
                // RC8 2.3: key-capture. Klik tombol lalu tekan
                // kombinasi apa pun (Ctrl/Alt/Shift/Win + tombol)
                // atau tombol khusus tunggal (F1-F12, PrintScreen,
                // Pause, Numpad). Huruf/angka biasa tanpa modifier
                // meminta konfirmasi eksplisit dulu.
                let hotkey_labels = [
                    ui_text(&lang, "capture_area"),
                    ui_text(&lang, "fullscreen"),
                    ui_text(&lang, "record_screen"),
                ];
                let mut captured: Option<(usize, String)> = None;
                for (index, label) in hotkey_labels.iter().enumerate() {
                    let current = match index {
                        0 => self.config.hotkeys.screenshot_region.clone(),
                        1 => self.config.hotkeys.screenshot_fullscreen.clone(),
                        _ => self.config.hotkeys.toggle_recording.clone(),
                    };
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            eframe::egui::vec2(110.0, 32.0),
                            eframe::egui::Label::new(*label),
                        );
                        let capturing = self.hotkey_capture == Some(index);
                        let button_label = if capturing {
                            pick(&lang, "Tekan tombol...", "Press a key...").to_string()
                        } else {
                            current.clone()
                        };
                        if hub_button_state(
                            ui,
                            dark,
                            // RC9 3.3: ikon keyboard, bukan roda gigi.
                            Some(HubIcon::Keyboard),
                            &button_label,
                            pick(
                                &lang,
                                "Klik lalu tekan kombinasi tombol baru (Esc batal)",
                                "Click then press the new key combination (Esc cancels)",
                            ),
                            eframe::egui::vec2(200.0, 32.0),
                            if capturing { 1 } else { 0 },
                            true,
                        )
                        .clicked()
                        {
                            self.hotkey_capture = if capturing { None } else { Some(index) };
                            self.hotkey_pending_plain = None;
                        }
                    });
                }
                if let Some(index) = self.hotkey_capture {
                    let pressed = ui.input(|input| {
                        input.events.iter().find_map(|event| match event {
                            eframe::egui::Event::Key {
                                key,
                                pressed: true,
                                modifiers,
                                ..
                            } => Some((*key, *modifiers)),
                            _ => None,
                        })
                    });
                    if let Some((key, modifiers)) = pressed {
                        if key == eframe::egui::Key::Escape {
                            self.hotkey_capture = None;
                        } else if let Some(name) = egui_key_name(key) {
                            let combo = name.clone();
                            match hotkey_capture_verdict(
                                modifiers.ctrl,
                                modifiers.alt,
                                modifiers.shift,
                                modifiers.mac_cmd,
                                &name,
                            ) {
                                HotkeyCaptureVerdict::Accepted(combo) => {
                                    captured = Some((index, combo));
                                    self.hotkey_capture = None;
                                }
                                HotkeyCaptureVerdict::NeedsPlainKeyConfirmation(combo) => {
                                    self.hotkey_pending_plain = Some((index, combo));
                                    self.hotkey_capture = None;
                                }
                                HotkeyCaptureVerdict::Rejected => {
                                    self.status = format!(
                                        "{}: {combo}",
                                        pick(
                                            &lang,
                                            "Tombol tidak didukung sebagai hotkey",
                                            "Key not supported as a hotkey",
                                        )
                                    );
                                    self.hotkey_capture = None;
                                }
                            }
                        }
                    }
                }
                if let Some((index, combo)) = captured {
                    match index {
                        0 => self.config.hotkeys.screenshot_region = combo,
                        1 => self.config.hotkeys.screenshot_fullscreen = combo,
                        _ => self.config.hotkeys.toggle_recording = combo,
                    }
                    self.status = pick(
                        &lang,
                        "Hotkey baru tercatat. Tekan Simpan Pengaturan; langsung aktif tanpa restart.",
                        "New hotkey captured. Press Save Settings; it applies immediately without restart.",
                    )
                    .to_string();
                }
                if let Some((index, combo)) = self.hotkey_pending_plain.clone() {
                    ui.colored_label(
                        colors.amber,
                        format!(
                            "{}: {}",
                            pick(&lang, "Peringatan", "Warning"),
                            pick(
                                &lang,
                                "Hotkey huruf/angka biasa tanpa Ctrl/Alt/Shift akan merebut tombol itu di semua aplikasi.",
                                "A plain letter/digit hotkey without Ctrl/Alt/Shift will steal that key in every app.",
                            )
                        ),
                    );
                    ui.horizontal(|ui| {
                        if hub_button_state(
                            ui,
                            dark,
                            Some(HubIcon::Check),
                            &format!("{} {combo}", pick(&lang, "Tetap pakai", "Use anyway")),
                            pick(&lang, "Konfirmasi hotkey tombol biasa", "Confirm plain-key hotkey"),
                            eframe::egui::vec2(200.0, 36.0),
                            2,
                            true,
                        )
                        .clicked()
                        {
                            match index {
                                0 => self.config.hotkeys.screenshot_region = combo.clone(),
                                1 => self.config.hotkeys.screenshot_fullscreen = combo.clone(),
                                _ => self.config.hotkeys.toggle_recording = combo.clone(),
                            }
                            self.hotkey_pending_plain = None;
                        }
                        if hub_button_state(
                            ui,
                            dark,
                            Some(HubIcon::Back),
                            pick(&lang, "Batal", "Cancel"),
                            pick(&lang, "Batalkan hotkey tombol biasa", "Cancel plain-key hotkey"),
                            eframe::egui::vec2(120.0, 36.0),
                            0,
                            true,
                        )
                        .clicked()
                        {
                            self.hotkey_pending_plain = None;
                        }
                    });
                }
                ui.checkbox(&mut self.config.hotkeys.print_screen, pick(&lang, "PrintScreen = Ambil Area", "PrintScreen = Capture Area"))
                    .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                let problems = hotkey_problems(&[
                    (ui_text(&lang, "capture_area"), self.config.hotkeys.screenshot_region.as_str()),
                    (ui_text(&lang, "fullscreen"), self.config.hotkeys.screenshot_fullscreen.as_str()),
                    (ui_text(&lang, "record_screen"), self.config.hotkeys.toggle_recording.as_str()),
                ]);
                for problem in &problems {
                    ui.label(
                        eframe::egui::RichText::new(problem)
                            .size(12.0)
                            .color(colors.red),
                    );
                }
                // RC9 3.3: peringatan bentrok registrasi nyata
                // (aplikasi lain memegang kombinasi yang sama).
                let conflicts = HOTKEY_CONFLICTS
                    .lock()
                    .map(|slot| slot.clone())
                    .unwrap_or_default();
                for conflict in &conflicts {
                    ui.label(
                        eframe::egui::RichText::new(format!(
                            "{}: {}: {conflict}. {}",
                            pick(&lang, "Peringatan", "Warning"),
                            pick(
                                &lang,
                                "Hotkey bentrok dengan aplikasi lain",
                                "Hotkey conflicts with another app",
                            ),
                            pick(
                                &lang,
                                "Pilih kombinasi lain lalu Simpan Pengaturan.",
                                "Choose another combination, then Save Settings.",
                            )
                        ))
                        .size(12.0)
                        .color(colors.red),
                    );
                }
                ui.horizontal(|ui| {
                    ui.label(pick(&lang, "Klik kiri tray", "Tray left-click"));
                    ui.radio_value(&mut self.config.tray_left_click, "hub".to_string(), "Control Hub")
                        .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                    ui.radio_value(&mut self.config.tray_left_click, "snip".to_string(), ui_text(&lang, "capture_area"))
                        .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                });
                // RC9 5.4: tanpa label "FFmpeg opsional" dan tanpa
                // tombol teknis Buka config.toml. Simpan Pengaturan
                // sticky di footer (R6), bukan di ujung scroll ini.
                ui.label(
                    eframe::egui::RichText::new(format!(
                        "{}: {}",
                        ui_text(&lang, "version"),
                        env!("CARGO_PKG_VERSION")
                    ))
                    .size(12.0)
                    .color(colors.secondary),
                );
                ui.add(
                    eframe::egui::Label::new(
                        eframe::egui::RichText::new(format!(
                            "{}: {}",
                            pick(&lang, "Lokasi config aktif", "Active config location"),
                            default_config_path().display()
                        ))
                        .size(12.5)
                        .color(colors.secondary),
                    )
                    .wrap()
                    .selectable(true),
                );
                if secondary_button(
                    ui,
                    pick(&lang, "Reset Pengaturan", "Reset Settings"),
                    pick(
                        &lang,
                        "Kembalikan semua pengaturan ke bawaan",
                        "Restore all settings to defaults",
                    ),
                )
                .clicked()
                {
                    self.confirm_reset_settings = true;
                }
                if !self.status.is_empty() {
                    ui.label(
                        eframe::egui::RichText::new(&self.status)
                            .size(12.0)
                            .color(colors.secondary),
                    );
                }
            });
    }

    /// Aksi Simpan Pengaturan (footer sticky R6): validasi
    /// hotkey, simpan, lalu refresh hotkey Hub/tray langsung
    /// tanpa restart (RC9 3.3) dengan urutan peralihan
    /// kepemilikan yang aman.
    fn save_settings_clicked(&mut self) {
        let lang = self.prefs.language.clone();
        let problems = hotkey_problems(&[
            (
                ui_text(&lang, "capture_area"),
                self.config.hotkeys.screenshot_region.as_str(),
            ),
            (
                ui_text(&lang, "fullscreen"),
                self.config.hotkeys.screenshot_fullscreen.as_str(),
            ),
            (
                ui_text(&lang, "record_screen"),
                self.config.hotkeys.toggle_recording.as_str(),
            ),
        ]);
        if !problems.is_empty() {
            self.status = format!(
                "{}: {}",
                pick(&lang, "Hotkey bermasalah", "Hotkey problem"),
                problems.join("; ")
            );
            self.settings_toast = Some((self.status.clone(), false, std::time::Instant::now()));
            return;
        }
        self.ask_save_record = self.prefs.ask_save_location;
        let was_tray = load_ui_prefs().close_to_tray;
        self.save_all();
        if self.prefs.close_to_tray && !was_tray {
            // Hub melepas hotkey dulu (sinkron), baru tray lahir
            // dan mendaftarkan — tidak bentrok dengan diri sendiri.
            reload_hub_hotkeys();
            spawn_mode("--tray");
        } else if !self.prefs.close_to_tray && was_tray {
            signal_named_event(w!("Local\\LukeCapture.QuitTray"));
            reload_hub_hotkeys();
        } else {
            // Pemilik yang sama: refresh keduanya; yang bukan
            // pemilik mengabaikan (guard close_to_tray).
            reload_hub_hotkeys();
            signal_named_event(w!("Local\\LukeCapture.ReloadHotkeys"));
        }
    }

    /// Dialog konfirmasi Reset Pengaturan (RC9 5.4).
    fn reset_settings_dialog(&mut self, ctx: &eframe::egui::Context, dark: bool) {
        if !self.confirm_reset_settings {
            return;
        }
        let lang = self.prefs.language.clone();
        let mut confirm = false;
        let mut cancel = false;
        eframe::egui::Window::new(pick(&lang, "Reset Pengaturan", "Reset Settings"))
            .collapsible(false)
            .resizable(false)
            .anchor(eframe::egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(400.0);
                ui.label(pick(
                    &lang,
                    "Semua pengaturan kembali ke bawaan (folder hasil, hotkey, tema, bahasa). Hasil screenshot dan rekaman Anda tidak dihapus.",
                    "All settings return to defaults (output folder, hotkeys, theme, language). Your screenshots and recordings are not deleted.",
                ));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if hub_button_state(
                        ui,
                        dark,
                        Some(HubIcon::Check),
                        pick(&lang, "Ya, Reset", "Yes, Reset"),
                        pick(&lang, "Reset semua pengaturan", "Reset all settings"),
                        eframe::egui::vec2(160.0, 40.0),
                        2,
                        true,
                    )
                    .clicked()
                    {
                        confirm = true;
                    }
                    if hub_button_state(
                        ui,
                        dark,
                        Some(HubIcon::Back),
                        pick(&lang, "Batal", "Cancel"),
                        pick(&lang, "Pengaturan tidak diubah", "Settings stay unchanged"),
                        eframe::egui::vec2(140.0, 40.0),
                        0,
                        true,
                    )
                    .clicked()
                    {
                        cancel = true;
                    }
                });
            });
        if confirm {
            self.confirm_reset_settings = false;
            self.reset_settings();
        } else if cancel {
            self.confirm_reset_settings = false;
        }
    }
}

impl eframe::App for HubApp {
    fn ui(&mut self, root_ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        let ctx_owned = root_ui.ctx().clone();
        let ctx = &ctx_owned;
        // RC9 7: repaint TIDAK continuous saat idle (~0% CPU
        // diam). Repaint berkala hanya saat ada kerja latar yang
        // hasilnya harus tampil tanpa input pengguna: cek update
        // berjalan, meter level Pre-Record hidup, atau toast
        // pengaturan tampil. Input keyboard/mouse/resize tetap
        // memicu frame lewat egui sendiri.
        if self.update_busy.load(Ordering::Relaxed)
            || self.level_stop.is_some()
            || self.settings_toast.is_some()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        // Follow a Windows theme change while the Hub is open:
        // re-read the system preference at most every 2 s
        // instead of caching the first frame forever (S0882).
        let theme_stale = self
            .system_dark_checked_at
            .is_none_or(|when| when.elapsed() >= std::time::Duration::from_secs(2));
        if theme_stale {
            self.system_dark_checked_at = Some(std::time::Instant::now());
            self.system_dark = Some(system_prefers_dark());
            // Idle Hub must still notice the change.
            ctx.request_repaint_after(std::time::Duration::from_secs(2));
        }
        let dark = ThemeMode::parse(&self.prefs.theme)
            .unwrap_or_default()
            .resolves_dark(self.system_dark.unwrap_or(false));
        if self.applied_dark != Some(dark) {
            apply_design(ctx, dark);
            self.applied_dark = Some(dark);
        }
        // Ukuran awal per halaman; maximize/fullscreen/resize bebas
        // (RC7 Tahap 3, master 3.1). Saat maximize/fullscreen,
        // perintah InnerSize TIDAK dikirim (akan membatalkan
        // maximize); ukuran halaman diterapkan setelah pengguna
        // mengembalikan jendela ke ukuran normal.
        let (maximized, fullscreen) = ctx.input(|input| {
            (
                input.viewport().maximized.unwrap_or(false),
                input.viewport().fullscreen.unwrap_or(false),
            )
        });
        if self.applied_view != Some(self.view) && !maximized && !fullscreen {
            self.applied_view = Some(self.view);
            let size = match self.view {
                HubView::Main => [560.0, 440.0],
                // Lebih tinggi (clamp work area) agar slider
                // Volume suara sistem terlihat tanpa scroll;
                // ScrollArea tetap pengaman.
                HubView::Record => hub_record_inner_size(),
                HubView::Settings => [640.0, 600.0],
            };
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::InnerSize(
                eframe::egui::vec2(size[0], size[1]),
            ));
            // Jendela yang tumbuh (Pengaturan/Pre-Record) tidak
            // boleh jatuh melewati taskbar: footer sticky harus
            // tetap terlihat dan dapat diklik.
            let position = hub_page_position(ctx, size);
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::OuterPosition(
                eframe::egui::pos2(position[0], position[1]),
            ));
        }
        // F11: fullscreen bolak-balik di Hub/Pengaturan/Pre-Record.
        if ctx.input(|input| input.key_pressed(eframe::egui::Key::F11)) {
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        if HUB_QUIT_REQUESTED.load(Ordering::Relaxed) {
            self.intentional_close = true;
            self.stop_level_meter();
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
        }
        if self.update_exit.load(Ordering::Relaxed) {
            self.quit_all(ctx);
        }
        self.pending_update_dialog(ctx, dark);
        self.up_to_date_dialog_view(ctx, dark);
        self.reset_settings_dialog(ctx, dark);
        self.settings_toast_overlay(ctx);
        if HUB_SHOW_REQUESTED.swap(false, Ordering::Relaxed) {
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Focus);
        }
        if self.view != HubView::Main
            && ctx.input(|input| {
                input.modifiers.alt && input.key_pressed(eframe::egui::Key::ArrowLeft)
            })
        {
            self.go_back();
        }
        let close_requested = ctx.input(|input| input.viewport().close_requested());
        if close_requested && !self.intentional_close {
            self.stop_level_meter();
            match close_action(self.prefs.close_to_tray) {
                CloseAction::QuitAll => {
                    // Default X = keluar total: tray + recording too.
                    signal_named_event(w!("Local\\LukeCapture.QuitTray"));
                    signal_named_event(w!("Local\\LukeCapture.RecordStop"));
                }
                CloseAction::HideToTray => {
                    if !self.prefs.hub_tray_toast_shown {
                        self.prefs.hub_tray_toast_shown = true;
                        if let Err(error) = save_ui_prefs(&self.prefs) {
                            crate::logging::log(&format!(
                                "Preferensi toast tray gagal disimpan: {error}"
                            ));
                        }
                        spawn_mode_args_list(
                            "--toast",
                            &[
                                "Luke Capture",
                                tr(
                                    "Luke Capture tetap aktif di system tray",
                                    "Luke Capture stays in the system tray",
                                ),
                            ],
                        );
                    }
                }
            }
        }
        // Sticky Pre-Record footer: always visible, Mulai Rekam never
        // cut. Ini satu-satunya tombol Kembali di Pre-Record
        // (master 1.5); header hanya judul.
        if self.view == HubView::Record {
            let lang = self.prefs.language.clone();
            eframe::egui::Panel::bottom("record-sticky-footer")
                .exact_size(64.0)
                .show(root_ui, |ui| {
                    centered_column(ui, 880.0, |ui| {
                        ui.horizontal_centered(|ui| {
                            if hub_icon_button(
                                ui,
                                dark,
                                HubIcon::Back,
                                ui_text(&lang, "back"),
                                pick(
                                    &self.prefs.language,
                                    "Kembali ke Menu Utama (Alt+Left)",
                                    "Back to Main Menu (Alt+Left)",
                                ),
                                eframe::egui::vec2(140.0, 44.0),
                                0,
                            )
                            .clicked()
                            {
                                self.go_back();
                            }
                            ui.with_layout(
                                eframe::egui::Layout::right_to_left(eframe::egui::Align::Center),
                                |ui| {
                                    if hub_icon_button(
                                        ui,
                                        dark,
                                        HubIcon::Play,
                                        ui_text(&lang, "start_record"),
                                        pick(
                                            &lang,
                                            "Mulai setelah hitung mundur",
                                            "Start after the countdown",
                                        ),
                                        eframe::egui::vec2(210.0, 48.0),
                                        1,
                                    )
                                    .clicked()
                                    {
                                        self.start_recording(ctx);
                                    }
                                },
                            );
                        });
                    });
                });
        }
        // RC9 R6: Simpan Pengaturan sticky di bawah, selalu
        // terjangkau tanpa scroll panjang.
        if self.view == HubView::Settings {
            let lang = self.prefs.language.clone();
            eframe::egui::Panel::bottom("settings-sticky-footer")
                .exact_size(64.0)
                .show(root_ui, |ui| {
                    centered_column(ui, 780.0, |ui| {
                        ui.horizontal_centered(|ui| {
                            if hub_icon_button(
                                ui,
                                dark,
                                HubIcon::Check,
                                ui_text(&lang, "save_settings"),
                                pick(&lang, "Simpan semua pengaturan", "Save all settings"),
                                eframe::egui::vec2(ui.available_width(), 44.0),
                                1,
                            )
                            .clicked()
                            {
                                self.save_settings_clicked();
                            }
                        });
                    });
                });
        }
        // Layout terpusat max-width per halaman (master 3.1):
        // maximize di 1366/1920 tidak membuat tombol melar.
        let max_width = match self.view {
            HubView::Main => 640.0,
            HubView::Record => 880.0,
            HubView::Settings => 780.0,
        };
        eframe::egui::CentralPanel::default().show(root_ui, |ui| {
            centered_column(ui, max_width, |ui| match self.view {
                HubView::Main => self.main_view(ui, ctx, dark),
                HubView::Record => {
                    self.back_header(
                        ui,
                        dark,
                        ui_text(&self.prefs.language.clone(), "record_screen"),
                        false,
                    );
                    // RC9 T2: ScrollArea vertikal pengaman — semua
                    // kontrol audio (termasuk slider Volume suara
                    // sistem, -/+, Mute) selalu terjangkau di
                    // 1024x768/1366x768; footer sticky tetap terlihat.
                    eframe::egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.record_view(ui, dark));
                }
                HubView::Settings => {
                    self.back_header(
                        ui,
                        dark,
                        ui_text(&self.prefs.language.clone(), "settings"),
                        true,
                    );
                    self.settings_view(ui, dark);
                }
            });
        });
    }
}

/// RC6 startup opt-in: HKCU Run entry exists ONLY while the user has
/// "Jalankan saat Windows menyala" ON (default OFF, installer never
/// creates it). Turning it OFF deletes the value; the Inno uninstaller
/// deletes it too. Value: `"<exe>" --tray` (lightweight tray only).
fn apply_run_at_startup(enabled: bool) -> Result<(), String> {
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
        RegSetValueExW,
    };
    // SAFETY: registry HKCU pengguna saat ini; nama nilai UTF-16 null-terminated dan ukuran buffer diteruskan eksplisit.
    unsafe {
        let mut key = windows::Win32::System::Registry::HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            Some(0),
            KEY_SET_VALUE,
            &mut key,
        );
        if status.0 != 0 {
            return Err(format!(
                "{}: {}",
                tr("RegOpenKeyExW Run gagal", "RegOpenKeyExW Run failed"),
                status.0
            ));
        }
        let result = if enabled {
            let exe = std::env::current_exe().map_err(|error| error.to_string())?;
            let command = format!("\"{}\" --tray", exe.display());
            let wide: Vec<u16> = command.encode_utf16().chain([0]).collect();
            let bytes = std::slice::from_raw_parts(
                wide.as_ptr() as *const u8,
                wide.len() * std::mem::size_of::<u16>(),
            );
            let status = RegSetValueExW(key, w!("LukeCapture"), Some(0), REG_SZ, Some(bytes));
            if status.0 == 0 {
                Ok(())
            } else {
                Err(format!(
                    "{}: {}",
                    tr(
                        "RegSetValueExW LukeCapture gagal",
                        "RegSetValueExW LukeCapture failed"
                    ),
                    status.0
                ))
            }
        } else {
            let status = RegDeleteValueW(key, w!("LukeCapture"));
            // 2 = ERROR_FILE_NOT_FOUND: already absent is success.
            if status.0 == 0 || status.0 == 2 {
                Ok(())
            } else {
                Err(format!(
                    "{}: {}",
                    tr(
                        "RegDeleteValueW LukeCapture gagal",
                        "RegDeleteValueW LukeCapture failed"
                    ),
                    status.0
                ))
            }
        };
        let _ = RegCloseKey(key);
        result
    }
}

fn sweep_stale_pin_files() {
    let dir = std::env::temp_dir().join("LukeCapture");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let is_pin = path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy().to_lowercase();
            name.starts_with("pin-") && name.ends_with(".png")
        });
        if !is_pin {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > std::time::Duration::from_secs(24 * 3600));
        if stale {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn sweep_orphan_sidecars(config: &Config) {
    let dir = crate::paths::internal_meta_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let search_dirs = [
        config.resolved_output_directory(),
        crate::paths::review_temp_dir(),
    ];
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".lcmeta.json") else {
            continue;
        };
        let video_exists = search_dirs
            .iter()
            .any(|d| d.join(format!("{stem}.mp4")).exists());
        if video_exists {
            continue;
        }
        // Hanya yatim yang sudah lama (>30 hari) agar video yang
        // dipindah sementara tidak kehilangan metadatanya.
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > std::time::Duration::from_secs(30 * 24 * 3600));
        if stale {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn run_hub(initial_view: HubView) -> Result<(), String> {
    // RC10: single-instance Hub atomik via mutex bernama; yang
    // kalah memberi sinyal ke Hub yang sudah ada lalu keluar.
    // SAFETY: mutex kernel bernama sesi pengguna; handle sengaja
    // dipertahankan seumur proses Hub.
    unsafe {
        match CreateMutexW(None, false, w!("Local\\LukeCapture.Hub.SingleInstance")) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    // RC12 B15-N1: instans kedua dicatat, tidak hilang diam.
                    crate::logging::log(
                        "Hub: instans kedua ditolak; sinyal dikirim ke Hub yang aktif",
                    );
                    let _ = CloseHandle(handle);
                    signal_existing_hub();
                    return Ok(());
                }
                static HUB_MUTEX: std::sync::atomic::AtomicIsize =
                    std::sync::atomic::AtomicIsize::new(0);
                HUB_MUTEX.store(handle.0 as isize, Ordering::Relaxed);
            }
            Err(error) => {
                crate::logging::log(&format!("mutex Hub gagal dibuat: {error}"));
                if signal_existing_hub() {
                    return Ok(());
                }
            }
        }
    }
    // RC6: tray only when the user opted in (close_to_tray, default OFF).
    // Otherwise nothing runs in the background after the Hub closes.
    if load_ui_prefs().close_to_tray {
        spawn_mode("--tray");
    }
    // RC9 3.3: hotkey global hidup selama Hub terbuka, mode
    // normal maupun tray (kepemilikan diatur di thread-nya).
    spawn_hub_hotkey_thread();
    // Lifecycle events: tray "Keluar" asks the Hub to close; a second
    // launch asks the existing Hub to come to the foreground.
    // SAFETY: thread baru memiliki data yang dipindah ke dalamnya; COM/Win32 diinisialisasi dan dilepas di thread itu sendiri.
    std::thread::spawn(|| unsafe {
        if let Ok(event) = CreateEventW(None, true, false, w!("Local\\LukeCapture.QuitHub")) {
            let _ = WaitForSingleObject(event, INFINITE);
            HUB_QUIT_REQUESTED.store(true, Ordering::Relaxed);
            let _ = CloseHandle(event);
        }
    });
    // SAFETY: pemanggilan Win32 dengan handle/argumen valid dari OS/pemanggil selama pemanggilan sinkron.
    std::thread::spawn(|| unsafe {
        if let Ok(event) = CreateEventW(None, false, false, w!("Local\\LukeCapture.ShowHub")) {
            loop {
                let _ = WaitForSingleObject(event, INFINITE);
                HUB_SHOW_REQUESTED.store(true, Ordering::Relaxed);
            }
        }
    });
    // K1: config rusak -> dialog peringatan + .bak, file asli tidak
    // ditimpa. Hanya tombol Yes (Reset ke Default) yang menulis ulang;
    // No = lanjut sesi ini, dan Config::save menolak menimpa file
    // rusak sehingga Simpan Pengaturan pun aman.
    let config_path = default_config_path();
    let load = Config::load_or_report(&config_path);
    let mut config = if let Some(message) = load.dialog_message() {
        let title: Vec<u16> = load.dialog_title().encode_utf16().chain([0]).collect();
        let body: Vec<u16> = format!(
            "{message}\n\n{}",
            tr(
                "Pilih Yes = Reset ke Default sekarang.\nPilih No = lanjut tanpa mengubah berkas (perbaiki manual; Simpan Pengaturan ditolak sampai berkas valid).",
                "Choose Yes = Reset to Default now.\nChoose No = continue without changing the file (fix it manually; Save Settings is refused until the file is valid).",
            )
        )
        .encode_utf16()
        .chain([0])
        .collect();
        // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
        let choice = unsafe {
            MessageBoxW(
                None,
                PCWSTR(body.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_YESNO | MB_ICONWARNING,
            )
        };
        if choice.0 == 6 {
            // IDYES: konfirmasi eksplisit Reset ke Default.
            Config::reset_to_default(&config_path).unwrap_or_default()
        } else {
            load.config_or_default_in_memory()
        }
    } else {
        load.config_or_default_in_memory()
    };
    if config.output_directory.trim().is_empty() {
        // RC4 bug: the Settings field showed the empty config value instead
        // of the folder actually used.
        config.output_directory = config.resolved_output_directory().display().to_string();
    }
    if crate::capture::RecordingPreset::parse(&config.recording.preset).is_none() {
        config.recording.preset = "hemat".to_string();
    }
    // RC7 1.4: bersihkan *.partial.mp4 0 byte sisa sesi sebelumnya
    // saat startup Hub (tanpa dialog; parsial berisi tetap untuk
    // pemulihan saat rekaman berikutnya dimulai).
    let _ = crate::encode::remove_empty_partial_files(&config.resolved_output_directory());
    // RC7 Tahap 2: folder temp Review juga disapu 0 byte saat
    // startup; rekaman review berisi tidak disentuh.
    let _ = crate::encode::remove_empty_review_files(&crate::paths::review_temp_dir());
    // RC12 B06-N1: parsial review yang lebih tua dari 6 jam adalah sisa
    // crash. Rekaman yang masih berjalan selalu lebih muda.
    let stale = crate::encode::remove_stale_review_partials(
        &crate::paths::review_temp_dir(),
        std::time::Duration::from_secs(6 * 60 * 60),
    );
    if !stale.is_empty() {
        crate::logging::log(&format!(
            "startup: hapus {} parsial review basi",
            stale.len()
        ));
    }
    // RC12 B06-N7: sisa `.partial.gif` dan `.luke-backup` lebih tua dari
    // 7 hari adalah artefak crash, bukan milik pengguna.
    let orphans = crate::encode::remove_stale_orphans(
        &crate::paths::review_temp_dir(),
        std::time::Duration::from_secs(7 * 24 * 3600),
    );
    if !orphans.is_empty() {
        crate::logging::log(&format!("startup: hapus {} artefak sisa", orphans.len()));
    }
    // RC10: sapu pin temp >24 jam + sidecar yatim lama, lalu
    // tawarkan pemulihan parsial saat Hub dibuka.
    sweep_stale_pin_files();
    sweep_orphan_sidecars(&config);
    super::record::recover_partial_files(&config);
    // Deteksi profil perangkat sekali saat startup (tanpa jaringan).
    let profile = crate::device_profile::DeviceProfile::detect().clone();
    let prefs = load_ui_prefs();
    // Merged prefs (config primary, legacy fallback) become the config
    // values the Hub shows and the auto-update toggle obeys.
    prefs.apply_to_config(&mut config);
    let countdown_ui = match config.recording.countdown_seconds {
        3 => 3,
        5 => 5,
        _ => 0,
    };
    let ask_save_record = prefs.ask_save_location;
    let update_status = Arc::new(std::sync::Mutex::new(String::new()));
    let update_busy = Arc::new(AtomicBool::new(false));
    let update_exit = Arc::new(AtomicBool::new(false));
    let pending_update = Arc::new(std::sync::Mutex::new(None));
    let up_to_date_dialog = Arc::new(std::sync::Mutex::new(None));
    if config.check_updates_auto {
        // Automatic check on Hub open: background thread, report only,
        // never blocks or delays the window.
        spawn_update_check(
            config.update_channel,
            false,
            prefs.language.clone(),
            UpdateCheckShared {
                status: update_status.clone(),
                busy: update_busy.clone(),
                exit: update_exit.clone(),
                pending: pending_update.clone(),
                up_to_date_dialog: up_to_date_dialog.clone(),
            },
        );
    }
    let initial_size = match initial_view {
        HubView::Main => [560.0, 440.0],
        HubView::Record => hub_record_inner_size(),
        HubView::Settings => [640.0, 600.0],
    };
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        // RC7 Tahap 3 (master 3.1): Maximize aktif lagi, resize dan
        // fullscreen (F11) bebas; layout terpusat max-width menjaga
        // tombol tidak melar di layar besar.
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Luke Capture")
            .with_inner_size(initial_size)
            .with_min_inner_size([480.0, 380.0])
            .with_maximize_button(true)
            .with_resizable(true),
        ..Default::default()
    };
    eframe::run_native(
        "Luke Capture",
        options,
        Box::new(move |_cc| {
            let mut app = HubApp {
                view: initial_view,
                config,
                prefs,
                status: String::new(),
                applied_view: None,
                intentional_close: false,
                system_dark: None,
                applied_dark: None,
                record_area_mode: "fullscreen".to_string(),
                profile,
                record_window_index: 0,
                record_windows: list_windows().unwrap_or_default(),
                ask_save_record,
                countdown_ui,
                level_stop: None,
                level_join: None,
                mic_level: Arc::new(AtomicU32::new(0)),
                system_level: Arc::new(AtomicU32::new(0)),
                mic_devices: Vec::new(),
                loopback_devices: Vec::new(),
                devices_loaded_at: None,
                level_controls: Arc::new(LevelControls::default()),
                system_dark_checked_at: None,
                mic_open_error: Arc::new(std::sync::Mutex::new(None)),
                mic_signal_seen: Arc::new(AtomicBool::new(false)),
                mic_windows_level: Arc::new(AtomicU32::new(f32::NAN.to_bits())),
                level_started: None,
                hotkey_capture: None,
                hotkey_pending_plain: None,
                pending_update,
                update_status,
                update_busy,
                update_exit,
                settings_toast: None,
                confirm_reset_settings: false,
                up_to_date_dialog,
            };
            if initial_view == HubView::Record {
                app.start_level_meter();
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| {
        format!(
            "{}: {error}",
            tr(
                "Control Hub OpenGL gagal dibuka",
                "Control Hub OpenGL could not be opened"
            )
        )
    })
}

fn run_tray() -> Result<(), String> {
    let _single = match SingleInstance::acquire() {
        Ok(single) => single,
        Err(_) => {
            if !signal_existing_hub() {
                spawn_mode("--hub");
            }
            toast(
                tr(
                    "Luke Capture sudah berjalan",
                    "Luke Capture is already running",
                ),
                tr(
                    "Control Hub dibuka dari system tray.",
                    "Control Hub opened from the system tray.",
                ),
            );
            return Ok(());
        }
    };
    let config = Config::load(&default_config_path()).map_err(|error| error.to_string())?;
    TRAY_STATE.with(|state| *state.borrow_mut() = Some(TrayState { config }));
    // Supervisor root: children assigned to this job die with the tray.
    let supervisor_job = create_supervisor_job();

    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|error| {
            format!(
                "{}: {error}",
                tr("Module handle tidak tersedia", "Module handle unavailable")
            )
        })?;
        let class_name = w!("LukeCaptureTrayWindow");
        let class = WNDCLASSW {
            lpfnWndProc: Some(tray_window_proc),
            hInstance: instance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(format!(
                "{}: {}",
                tr(
                    "Window class tray gagal didaftarkan",
                    "Tray window class could not be registered"
                ),
                GetLastError().0
            ));
        }
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            w!("Luke Capture"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|error| {
            format!(
                "{}: {error}",
                tr(
                    "Jendela tray gagal dibuat",
                    "Tray window could not be created"
                )
            )
        })?;

        add_tray_icon(hwnd)?;
        let _ = register_hotkeys(hwnd);
        // RC8 2.3: Pengaturan memberi sinyal sesudah Simpan;
        // tray membaca ulang config dan mendaftarkan ulang
        // hotkey langsung, tanpa restart.
        let reload_hwnd = hwnd.0 as isize;
        std::thread::spawn(move || {
            if let Ok(event) =
                CreateEventW(None, false, false, w!("Local\\LukeCapture.ReloadHotkeys"))
            {
                loop {
                    let _ = WaitForSingleObject(event, INFINITE);
                    let _ = PostMessageW(
                        Some(HWND(reload_hwnd as *mut c_void)),
                        WM_APP + 77,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        });
        // Hub "Keluar" asks the tray to close everything via this event.
        let tray_hwnd = hwnd.0 as isize;
        std::thread::spawn(move || {
            if let Ok(event) = CreateEventW(None, true, false, w!("Local\\LukeCapture.QuitTray")) {
                let _ = WaitForSingleObject(event, INFINITE);
                let _ = PostMessageW(
                    Some(HWND(tray_hwnd as *mut c_void)),
                    WM_COMMAND,
                    WPARAM(MENU_QUIT),
                    LPARAM(0),
                );
                let _ = CloseHandle(event);
            }
        });

        let mut message = MSG::default();
        loop {
            let result = GetMessageW(&mut message, None, 0, 0);
            if result.0 == -1 {
                remove_tray_icon(hwnd);
                return Err(format!(
                    "{}: {}",
                    tr("Message loop tray gagal", "Tray message loop failed"),
                    GetLastError().0
                ));
            }
            if result.0 == 0 {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        remove_tray_icon(hwnd);
    }
    if let Some(job) = supervisor_job {
        // Brief grace for Hub/record to close cleanly on Quit, then
        // closing the job handle kills anything still assigned.
        std::thread::sleep(std::time::Duration::from_millis(300));
        // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
        unsafe {
            let _ = CloseHandle(job);
        }
    }
    Ok(())
}

fn unregister_hotkeys(hwnd: HWND) {
    // SAFETY: mencabut ID hotkey milik proses tray ini sendiri.
    unsafe {
        for id in [
            HOTKEY_REGION,
            HOTKEY_FULLSCREEN,
            HOTKEY_RECORD,
            HOTKEY_PRINT_SCREEN,
        ] {
            let _ = UnregisterHotKey(Some(hwnd), id);
        }
    }
}

/// Daftarkan semua hotkey global pada jendela pesan `hwnd`
/// (tray ATAU Hub, RC9 3.3) dari config.toml segar. Mengembalikan
/// daftar kegagalan (bentrok); tiap kegagalan dicatat di log
/// beserta kode error Win32-nya dan ditampilkan ke pengguna.
fn register_hotkeys(hwnd: HWND) -> Vec<String> {
    // T3: every hotkey comes from config.toml, not just print_screen.
    let hotkeys = Config::load(&default_config_path())
        .unwrap_or_default()
        .hotkeys;
    let named = [
        ("Ambil Area", hotkeys.screenshot_region.as_str()),
        ("Layar Penuh", hotkeys.screenshot_fullscreen.as_str()),
        ("Rekam Layar", hotkeys.toggle_recording.as_str()),
    ];
    let mut failed: Vec<String> = hotkey_problems(&named);
    let ids = [HOTKEY_REGION, HOTKEY_FULLSCREEN, HOTKEY_RECORD];
    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    unsafe {
        for ((name, text_value), id) in named.iter().zip(ids) {
            let Some(parsed) = parse_hotkey(text_value) else {
                continue;
            };
            let mut modifiers = HOT_KEY_MODIFIERS::default();
            if parsed.ctrl {
                modifiers |= MOD_CONTROL;
            }
            if parsed.shift {
                modifiers |= MOD_SHIFT;
            }
            if parsed.alt {
                modifiers |= MOD_ALT;
            }
            if parsed.win {
                modifiers |= MOD_WIN;
            }
            if let Err(error) = RegisterHotKey(Some(hwnd), id, modifiers, parsed.vk) {
                // RC9 3.3: kode error Win32 per hotkey ke log
                // (1409 = ERROR_HOTKEY_ALREADY_REGISTERED).
                crate::logging::log(&format!(
                    "RegisterHotKey gagal: {name} ({}) id={id} vk=0x{:02X} error Win32 {} (0x{:08X})",
                    parsed.label,
                    parsed.vk,
                    error.code().0 & 0xFFFF,
                    error.code().0 as u32
                ));
                failed.push(format!("{name} ({})", parsed.label));
            }
        }
        // RC8 3.1: Zoom disembunyikan; Ctrl+Shift+Z bebas dipakai
        // pengguna sebagai hotkey sendiri.
        if hotkeys.print_screen
            && let Err(error) = RegisterHotKey(
                Some(hwnd),
                HOTKEY_PRINT_SCREEN,
                HOT_KEY_MODIFIERS::default(),
                VK_SNAPSHOT.0 as u32,
            )
        {
            crate::logging::log(&format!(
                "RegisterHotKey gagal: PrintScreen id={HOTKEY_PRINT_SCREEN} error Win32 {} (0x{:08X})",
                error.code().0 & 0xFFFF,
                error.code().0 as u32
            ));
            failed.push("PrintScreen".to_string());
        }
    }
    if let Ok(mut slot) = HOTKEY_CONFLICTS.lock() {
        *slot = failed.clone();
    }
    if !failed.is_empty() {
        let message = format!(
            "{}: {}",
            tr(
                "Hotkey gagal didaftarkan (konflik aplikasi lain)",
                "Hotkey registration failed (conflict with another app)",
            ),
            failed.join(", ")
        );
        crate::logging::log(&message);
        // K3: toast has its own window proc; destroying it can never
        // PostQuitMessage the tray loop.
        toast(
            tr(
                "Luke Capture - Hotkey konflik",
                "Luke Capture - Hotkey conflict",
            ),
            &message,
        );
    }
    failed
}

/// RC9 3.3: thread pesan Win32 milik Hub yang mendaftarkan
/// hotkey global selama Hub terbuka (mode normal
/// close_to_tray=false, tanpa proses tray). Sebelumnya
/// RegisterHotKey hanya hidup di --tray sehingga F3 mati saat
/// aplikasi terbuka dengan pengaturan default. Bila
/// close_to_tray=true, kepemilikan hotkey ada di proses tray
/// dan thread ini tidak mendaftarkan apa pun (menghindari
/// bentrok dengan diri sendiri); peralihan kepemilikan terjadi
/// sinkron saat Simpan Pengaturan (SendMessage reload).
fn spawn_hub_hotkey_thread() {
    // SAFETY: thread baru memiliki data yang dipindah ke dalamnya; COM/Win32 diinisialisasi dan dilepas di thread itu sendiri.
    std::thread::spawn(|| unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            crate::logging::log("hotkey Hub: module handle tidak tersedia");
            return;
        };
        let class_name = w!("LukeCaptureHubHotkeyWindow");
        let class = WNDCLASSW {
            lpfnWndProc: Some(hub_hotkey_window_proc),
            hInstance: instance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            crate::logging::log(&format!(
                "hotkey Hub: RegisterClassW gagal, error Win32 {}",
                GetLastError().0
            ));
            return;
        }
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            w!("Luke Capture Hotkeys"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(error) => {
                crate::logging::log(&format!("hotkey Hub: jendela pesan gagal dibuat: {error}"));
                return;
            }
        };
        HUB_HOTKEY_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        // Registrasi awal mengikuti kepemilikan saat ini.
        let _ = PostMessageW(Some(hwnd), WM_HOTKEY_RELOAD, WPARAM(0), LPARAM(0));
        let mut message = MSG::default();
        loop {
            let result = GetMessageW(&mut message, None, 0, 0);
            if result.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        unregister_hotkeys(hwnd);
        HUB_HOTKEY_HWND.store(0, Ordering::Relaxed);
    });
}

// SAFETY: window proc hotkey Hub; hanya dipanggil thread pesan
// hotkey Hub, handle dari OS valid selama pemanggilan.
unsafe extern "system" fn hub_hotkey_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: pemanggilan Win32 dengan handle/argumen valid dari OS/pemanggil selama pemanggilan sinkron.
    unsafe {
        match message {
            WM_HOTKEY => {
                // RC10: hotkey screenshot disuspend selama overlay
                // capture terbuka (tidak menumpuk overlay).
                let overlay_open = FindWindowW(w!("LukeCaptureOverlayWindow"), None)
                    .is_ok_and(|hwnd| !hwnd.is_invalid());
                match wparam.0 as i32 {
                    HOTKEY_REGION | HOTKEY_PRINT_SCREEN if !overlay_open => spawn_mode("--overlay"),
                    HOTKEY_REGION | HOTKEY_PRINT_SCREEN => {}
                    HOTKEY_FULLSCREEN => spawn_mode("--fullscreen"),
                    HOTKEY_RECORD => toggle_recording(),
                    _ => {}
                }
                LRESULT(0)
            }
            x if x == WM_HOTKEY_RELOAD || x == WM_HOTKEY_RETRY => {
                unregister_hotkeys(hwnd);
                if load_ui_prefs().close_to_tray {
                    // Tray yang memiliki hotkey; Hub melepas.
                    if let Ok(mut slot) = HOTKEY_CONFLICTS.lock() {
                        slot.clear();
                    }
                    crate::logging::log("hotkey Hub: close_to_tray aktif, kepemilikan di tray");
                } else {
                    let failed = register_hotkeys(hwnd);
                    crate::logging::log(&format!(
                        "hotkey Hub: terdaftar dari config ({} gagal)",
                        failed.len()
                    ));
                    // Peralihan dari tray: proses tray lama bisa
                    // masih memegang registrasi sesaat. Coba sekali
                    // lagi setelah jeda singkat.
                    if !failed.is_empty() && x == WM_HOTKEY_RELOAD {
                        let target = hwnd.0 as isize;
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(800));
                            let _ = PostMessageW(
                                Some(HWND(target as *mut c_void)),
                                WM_HOTKEY_RETRY,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        });
                    }
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

/// Muat ulang hotkey Hub secara sinkron (Simpan Pengaturan):
/// kembali setelah registrasi baru benar-benar terpasang/lepas,
/// tanpa restart aplikasi.
fn reload_hub_hotkeys() {
    let raw = HUB_HOTKEY_HWND.load(Ordering::Relaxed);
    if raw != 0 {
        // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
        unsafe {
            let _ = SendMessageW(
                HWND(raw as *mut c_void),
                WM_HOTKEY_RELOAD,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            );
        }
    }
}

fn tray_icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: TRAY_MESSAGE,
        ..Default::default()
    };
    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        data.hIcon = LoadIconW(Some(instance.into()), PCWSTR(1 as _))
            .unwrap_or_else(|_| LoadIconW(None, IDI_APPLICATION).unwrap_or_default());
    }
    let tip: Vec<u16> = tr(
        "Luke Capture - klik kiri Control Hub, klik kanan menu",
        "Luke Capture - left-click Control Hub, right-click menu",
    )
    .encode_utf16()
    .collect();
    data.szTip[..tip.len()].copy_from_slice(&tip);
    data
}

fn add_tray_icon(hwnd: HWND) -> Result<(), String> {
    let data = tray_icon_data(hwnd);
    // RC11 B15-N3: NIM_ADD bisa gagal sesaat saat Explorer/taskbar
    // belum siap (mis. tray start bersamaan login); catat
    // GetLastError dan coba sekali lagi sesudah 1 detik sebelum
    // menyerah, bukan langsung error tanpa kode penyebab.
    for attempt in 1..=2 {
        // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
        if ok.as_bool() {
            if attempt > 1 {
                crate::logging::log("add_tray_icon berhasil pada percobaan kedua (NIM_ADD)");
            }
            return Ok(());
        }
        // SAFETY: GetLastError dibaca tepat sesudah pemanggilan
        // Shell_NotifyIconW yang gagal di thread yang sama.
        let error_code = unsafe { GetLastError() }.0;
        crate::logging::log(&format!(
            "add_tray_icon gagal percobaan {attempt} (Shell_NotifyIconW NIM_ADD, GetLastError={error_code})"
        ));
        if attempt == 1 {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    Err(tr(
        "Ikon system tray gagal ditambahkan.",
        "The system tray icon could not be added.",
    )
    .to_string())
}

fn remove_tray_icon(hwnd: HWND) {
    let data = tray_icon_data(hwnd);
    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

// SAFETY: window proc tray; semua state di thread_local TRAY_STATE
// dan hanya disentuh thread message loop tray. Handle Win32 yang
// diterima dari OS valid selama pemanggilan.
unsafe extern "system" fn tray_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: pemanggilan Win32/COM dengan handle milik proses ini; argumen pointer/string valid selama pemanggilan sinkron dan handle dibebaskan berpasangan pada jalur yang sama.
    unsafe {
        match message {
            TRAY_MESSAGE => {
                let event = lparam.0 as u32;
                if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                    show_tray_menu(hwnd);
                } else if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                    let snip = TRAY_STATE.with(|state| {
                        state.borrow().as_ref().is_some_and(|state| {
                            state.config.tray_left_click.eq_ignore_ascii_case("snip")
                        })
                    });
                    spawn_mode(if snip { "--overlay" } else { "--hub" });
                }
                LRESULT(0)
            }
            // Reload hotkey dari Pengaturan (RC8 2.3).
            x if x == WM_HOTKEY_RELOAD => {
                if let Ok(config) = Config::load(&default_config_path()) {
                    TRAY_STATE.with(|state| {
                        if let Some(state) = state.borrow_mut().as_mut() {
                            state.config = config;
                        }
                    });
                }
                unregister_hotkeys(hwnd);
                // RC9 3.3: tray hanya memiliki hotkey bila
                // close_to_tray aktif; selain itu Hub pemiliknya
                // dan tray basi tidak boleh merebut registrasi.
                if load_ui_prefs().close_to_tray {
                    let _ = register_hotkeys(hwnd);
                    crate::logging::log("tray: hotkey dimuat ulang dari config");
                } else {
                    crate::logging::log("tray: close_to_tray nonaktif, hotkey milik Hub");
                }
                LRESULT(0)
            }
            WM_HOTKEY => {
                match wparam.0 as i32 {
                    HOTKEY_REGION | HOTKEY_PRINT_SCREEN => spawn_mode("--overlay"),
                    HOTKEY_FULLSCREEN => spawn_mode("--fullscreen"),
                    HOTKEY_RECORD => toggle_recording(),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let command = wparam.0 & 0xffff;
                if (3000..3100).contains(&command) {
                    spawn_mode_args("--monitor", &(command - 3000).to_string());
                } else if (3100..3200).contains(&command) {
                    spawn_mode_args("--window", &(command - 3100).to_string());
                } else if (3200..3300).contains(&command) {
                    open_recent_capture(command - 3200);
                }
                match command {
                    MENU_REGION => spawn_mode("--overlay"),
                    MENU_FULLSCREEN => spawn_mode("--fullscreen"),
                    MENU_RECORD => toggle_recording(),
                    MENU_EDITOR => spawn_mode("--editor"),
                    MENU_HUB => spawn_mode("--hub"),
                    MENU_FOLDER => open_captures_folder(),
                    MENU_SETTINGS => spawn_mode_args_list("--hub", &["--settings"]),
                    MENU_QUIT => {
                        // Keluar = tutup total: Hub, recording, and tray.
                        signal_named_event(w!("Local\\LukeCapture.QuitHub"));
                        signal_named_event(w!("Local\\LukeCapture.RecordStop"));
                        remove_tray_icon(hwnd);
                        PostQuitMessage(0);
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

fn show_tray_menu(hwnd: HWND) {
    let hotkeys = TRAY_STATE.with(|state| {
        state
            .borrow()
            .as_ref()
            .map(|state| state.config.hotkeys.clone())
            .unwrap_or_default()
    });
    let region_label = wide_null(&format!(
        "{}\t{}",
        tr("Screenshot area", "Capture area"),
        hotkeys.screenshot_region
    ));
    let fullscreen_label = wide_null(&format!(
        "{}\t{}",
        tr("Screenshot layar penuh", "Capture fullscreen"),
        hotkeys.screenshot_fullscreen
    ));
    let record_label = wide_null(&format!(
        "{}\t{}",
        tr("Rekam layar", "Record screen"),
        hotkeys.toggle_recording
    ));
    let editor_label = wide_null(tr("Buka editor", "Open editor"));
    let folder_label = wide_null(tr("Folder Hasil", "Output Folder"));
    let settings_label = wide_null(tr("Pengaturan", "Settings"));
    let monitor_label = wide_null(tr("Screenshot monitor", "Capture monitor"));
    let window_label = wide_null(tr("Screenshot jendela", "Capture window"));
    let quit_label = wide_null(tr("Keluar", "Quit"));
    // SAFETY: pemanggilan Win32/COM dengan handle milik proses ini; argumen pointer/string valid selama pemanggilan sinkron dan handle dibebaskan berpasangan pada jalur yang sama.
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, MENU_REGION, PCWSTR(region_label.as_ptr()));
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_FULLSCREEN,
            PCWSTR(fullscreen_label.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_STRING, MENU_RECORD, PCWSTR(record_label.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, MENU_HUB, w!("Control Hub"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_EDITOR, PCWSTR(editor_label.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, MENU_FOLDER, PCWSTR(folder_label.as_ptr()));
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_SETTINGS,
            PCWSTR(settings_label.as_ptr()),
        );
        if let Ok(monitors) = list_monitors() {
            let submenu = CreatePopupMenu().unwrap_or_default();
            for (index, monitor) in monitors.iter().enumerate() {
                let label = format!(
                    "Monitor {} {}x{} ({})",
                    index + 1,
                    monitor.rect.width,
                    monitor.rect.height,
                    monitor.device_name
                );
                let wide: Vec<u16> = label.encode_utf16().chain([0]).collect();
                let _ = AppendMenuW(submenu, MF_STRING, 3000 + index, PCWSTR(wide.as_ptr()));
            }
            let _ = AppendMenuW(
                menu,
                MF_POPUP,
                submenu.0 as usize,
                PCWSTR(monitor_label.as_ptr()),
            );
        }
        if let Ok(windows) = list_windows() {
            let submenu = CreatePopupMenu().unwrap_or_default();
            for (index, window) in windows.iter().take(12).enumerate() {
                let title: String = window.title.chars().take(48).collect();
                let wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
                let _ = AppendMenuW(submenu, MF_STRING, 3100 + index, PCWSTR(wide.as_ptr()));
            }
            let _ = AppendMenuW(
                menu,
                MF_POPUP,
                submenu.0 as usize,
                PCWSTR(window_label.as_ptr()),
            );
        }
        let recent = recent_captures();
        if !recent.is_empty() {
            let submenu = CreatePopupMenu().unwrap_or_default();
            for (index, path) in recent.iter().enumerate() {
                let label = path.file_name().unwrap_or_default().to_string_lossy();
                let wide: Vec<u16> = label.encode_utf16().chain([0]).collect();
                let _ = AppendMenuW(submenu, MF_STRING, 3200 + index, PCWSTR(wide.as_ptr()));
            }
            let _ = AppendMenuW(menu, MF_POPUP, submenu.0 as usize, w!("Recent Captures"));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, PCWSTR(quit_label.as_ptr()));
        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, point.x, point.y, None, hwnd, None);
        let _ = DestroyMenu(menu);
    }
}

pub fn spawn_mode(mode: &str) {
    spawn_mode_args_list(mode, &[]);
}

fn spawn_mode_args(mode: &str, argument: &str) {
    spawn_mode_args_list(mode, &[argument]);
}

pub fn spawn_mode_args_list(mode: &str, arguments: &[&str]) {
    let result = std::env::current_exe()
        .map_err(|e| e.to_string())
        .and_then(|exe| {
            let mut command = Command::new(exe);
            command.arg(mode);
            for argument in arguments {
                if !argument.is_empty() {
                    command.arg(argument);
                }
            }
            let child = command.spawn().map_err(|e| e.to_string())?;
            assign_child_to_job(&child);
            Ok(child)
        });
    if let Err(error) = result {
        let message = format!(
            "{} {mode}: {error}",
            tr("Mode gagal dibuka", "Failed to open mode")
        );
        crate::logging::log(&message);
        show_error_box(
            tr(
                "Luke Capture gagal membuka fitur",
                "Luke Capture failed to open a feature",
            ),
            &message,
        );
    }
}

fn open_path(path: &std::path::Path) {
    let result = Command::new("explorer.exe").arg(path).spawn();
    if let Err(error) = result {
        let message = format!(
            "{}: {error}",
            tr("Folder/file gagal dibuka", "Failed to open folder/file")
        );
        crate::logging::log(&message);
        show_error_box("Luke Capture", &message);
    }
}

fn open_captures_folder() {
    let config = Config::load(&default_config_path()).unwrap_or_default();
    let directory = config.resolved_output_directory();
    if let Err(error) = std::fs::create_dir_all(&directory) {
        show_error_box(
            "Luke Capture",
            &format!(
                "{}: {error}",
                tr(
                    "Folder output gagal dibuat",
                    "Failed to create output folder"
                )
            ),
        );
        return;
    }
    open_path(&directory);
}

fn recent_captures() -> Vec<PathBuf> {
    let config = Config::load(&default_config_path()).unwrap_or_default();
    let directory = config.resolved_output_directory();
    let mut entries: Vec<_> = std::fs::read_dir(directory)
        .map(|read| {
            read.filter_map(Result::ok)
                .filter(|entry| {
                    entry.path().extension().is_some_and(|ext| {
                        matches!(
                            ext.to_string_lossy().to_ascii_lowercase().as_str(),
                            "png" | "jpg" | "jpeg" | "webp" | "mp4"
                        )
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    entries
        .sort_by_key(|entry| std::cmp::Reverse(entry.metadata().and_then(|m| m.modified()).ok()));
    entries
        .into_iter()
        .take(8)
        .map(|entry| entry.path())
        .collect()
}

fn open_recent_capture(index: usize) {
    if let Some(path) = recent_captures().get(index) {
        if path.extension().is_some_and(|ext| ext == "mp4") {
            spawn_mode_args("--video-editor", &path.display().to_string());
        } else {
            spawn_mode_args("--editor", &path.display().to_string());
        }
    }
}

/// K3: toast windows use this proc, NEVER tray_window_proc. Destroying a
/// toast must not PostQuitMessage the tray message loop (RC5 bug: a
/// hotkey-conflict toast killed the whole tray).
// SAFETY: window proc toast terpisah dari tray (K3); state
// thread_local, handle dari OS valid selama pemanggilan.
unsafe extern "system" fn toast_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: pemanggilan Win32 dengan handle/argumen valid dari OS/pemanggil selama pemanggilan sinkron.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// Notifikasi tray. RC8 2.4: sleep masa hidup balloon berjalan
/// di thread sendiri, TIDAK memblokir UI/tray thread pemanggil.
pub fn toast(title: &str, message: &str) {
    let title = title.to_string();
    let message = message.to_string();
    std::thread::spawn(move || toast_blocking(&title, &message));
}

/// Varian blocking untuk mode --toast terpisah (proses tidak
/// boleh keluar sebelum balloon tampil).
pub fn toast_blocking(title: &str, message: &str) {
    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("LukeCaptureToastWindow");
        let class = WNDCLASSW {
            lpfnWndProc: Some(toast_window_proc),
            hInstance: instance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&class);
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            w!("Luke Capture"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            return;
        };
        let mut data = tray_icon_data(hwnd);
        data.uFlags = NIF_INFO | NIF_ICON;
        let title_wide: Vec<u16> = title.encode_utf16().take(63).collect();
        data.szInfoTitle[..title_wide.len()].copy_from_slice(&title_wide);
        let message_wide: Vec<u16> = message.encode_utf16().take(255).collect();
        data.szInfo[..message_wide.len()].copy_from_slice(&message_wide);
        // RC13: satu panggilan saja. NIM_ADD sudah menampilkan
        // balloon; NIM_MODIFY sesudahnya menampilkan balloon KEDUA
        // (pengguna melihat dua notifikasi "Rekaman tersimpan"
        // berdampingan pada screenshot fisik). MODIFY hanya dipakai
        // bila ikon belum terdaftar.
        // `||` memendek: NIM_MODIFY hanya dijalankan bila NIM_ADD
        // gagal, jadi tetap satu balloon.
        if Shell_NotifyIconW(NIM_ADD, &data).as_bool()
            || Shell_NotifyIconW(NIM_MODIFY, &data).as_bool()
        {
            // Wine hardware test, 31 Dec 2026: the icon was deleted
            // after 900 ms, before the shell showed the balloon.
            // Keep the icon alive for 6 seconds so the balloon text
            // is shown. This runs on the toast thread, or in the
            // dedicated --toast process, so the UI does not block.
            std::thread::sleep(std::time::Duration::from_millis(6_000));
        }
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        let _ = DestroyWindow(hwnd);
    }
}

pub fn capture_gdi(rect: Rect) -> Result<ImageBuffer, String> {
    capture_gdi_cursor(rect, false)
}

pub fn capture_gdi_cursor(rect: Rect, include_cursor: bool) -> Result<ImageBuffer, String> {
    if rect.is_empty() {
        return Err(tr("Area screenshot kosong.", "The screenshot area is empty.").to_string());
    }
    // SAFETY: GDI: handle dibuat dan dibebaskan berpasangan di jalur ini; pointer piksel/DIB valid selama pemanggilan sinkron dan ukuran buffer sesuai dimensi bitmap.
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(tr(
                "Device context layar tidak tersedia.",
                "Screen device context unavailable.",
            )
            .to_string());
        }
        let memory_dc = CreateCompatibleDC(Some(screen_dc));
        if memory_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return Err(tr(
                "Device context memori gagal dibuat.",
                "Memory device context could not be created.",
            )
            .to_string());
        }
        let bitmap = CreateCompatibleBitmap(screen_dc, rect.width as i32, rect.height as i32);
        if bitmap.is_invalid() {
            let _ = DeleteDC(memory_dc);
            ReleaseDC(None, screen_dc);
            return Err(tr(
                "Bitmap screenshot gagal dibuat.",
                "Screenshot bitmap could not be created.",
            )
            .to_string());
        }
        let old = SelectObject(memory_dc, bitmap.into());
        let copied = BitBlt(
            memory_dc,
            0,
            0,
            rect.width as i32,
            rect.height as i32,
            Some(screen_dc),
            rect.x,
            rect.y,
            SRCCOPY | CAPTUREBLT,
        );

        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = rect.width as i32;
        info.bmiHeader.biHeight = -(rect.height as i32);
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB.0;
        let mut bgra = vec![0u8; rect.width as usize * rect.height as usize * 4];
        let lines = if copied.is_ok() {
            GetDIBits(
                memory_dc,
                bitmap,
                0,
                rect.height,
                Some(bgra.as_mut_ptr() as *mut c_void),
                &mut info,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };

        SelectObject(memory_dc, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory_dc);
        ReleaseDC(None, screen_dc);

        if include_cursor && copied.is_ok() && lines != 0 {
            // RC8 2.2: gambar manual dengan hotspot dikurangkan
            // (DrawIconEx lama menaruh sudut kiri-atas ikon di
            // posisi klik, meleset sejauh hotspot).
            crate::capture::windows::draw_cursor_into_pixels(
                &mut bgra,
                rect.width,
                rect.height,
                rect,
                true,
            );
        }
        if copied.is_err() || lines == 0 {
            return Err(tr("Screenshot GDI gagal. Coba tutup aplikasi fullscreen eksklusif atau gunakan mode monitor lain.", "GDI screenshot failed. Try closing exclusive-fullscreen apps or use another monitor mode.").to_string());
        }
        ImageBuffer::from_bgra_top_down(rect.width, rect.height, &bgra)
            .map_err(|error| error.to_string())
    }
}

/// Simpan screenshot lewat native Save As 3 filter terpisah
/// (PNG/JPEG/WebP, folder terakhir diingat). `None` = batal/gagal;
/// pemanggil TIDAK boleh diam-diam menulis ke folder default
/// (RC7 Tahap 4, master 3.8).
fn save_capture_via_dialog(
    image: &ImageBuffer,
    config: &Config,
    file_name: &str,
) -> Option<PathBuf> {
    let initial = last_save_dir_or(&config.resolved_output_directory());
    let chosen = save_as_image_dialog(
        tr("Simpan Screenshot Sebagai", "Save Screenshot As"),
        &initial,
        file_name,
        config.image_format.extension(),
    )?;
    let format = match chosen
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => crate::config::ImageFormat::Jpeg,
        Some("webp") => crate::config::ImageFormat::Webp,
        _ => crate::config::ImageFormat::Png,
    };
    match image.save(&chosen, format) {
        Ok(()) => {
            toast(
                tr("Screenshot tersimpan", "Screenshot saved"),
                &format!("{} {}", tr("Disimpan ke", "Saved to"), chosen.display()),
            );
            Some(chosen)
        }
        Err(error) => {
            show_error_box(
                "Luke Capture",
                &format!("{}: {error}", tr("Gagal menyimpan", "Save failed")),
            );
            None
        }
    }
}

fn capture_and_finish(rect: Rect) -> Result<(), String> {
    let config = Config::load(&default_config_path()).map_err(|error| error.to_string())?;
    if config.delay_seconds > 0 {
        std::thread::sleep(std::time::Duration::from_secs(config.delay_seconds as u64));
    }
    // Hub/overlay was just hidden or closed; give DWM 200 ms to remove it
    // from the composited desktop before reading pixels.
    std::thread::sleep(std::time::Duration::from_millis(200));
    let (image, _backend) = capture_with_fallback(rect, config.include_cursor, |area| {
        capture_gdi_cursor(area, config.include_cursor)
    })?;
    if config.copy_to_clipboard
        && let Err(error) = copy_image_to_clipboard(&image)
    {
        crate::logging::log(&format!("Clipboard gagal: {error}"));
        toast(
            "Luke Capture",
            tr(
                "Gagal menyalin ke clipboard.",
                "Failed to copy to the clipboard.",
            ),
        );
    }
    let prefs = load_ui_prefs();
    // Uniform name: LukeCapture_YYYY-MM-DD_HH-mm-ss.{ext} (WIB).
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let file_name =
        crate::editor_image::screenshot_filename_wib(unix, config.image_format.extension());
    match capture_finish(prefs.auto_save_screenshot, config.open_editor_after_capture) {
        CaptureFinish::EditorFromTemp | CaptureFinish::QuickActionFromTemp => {
            // RC6 default: NO auto-save. Editor/Quick Action work from a
            // temp file; only Simpan writes to a real folder.
            let temp_dir = std::env::temp_dir().join("LukeCapture");
            std::fs::create_dir_all(&temp_dir).map_err(|error| {
                format!(
                    "{}: {error}",
                    tr(
                        "Folder temp tidak dapat dibuat",
                        "Temp folder could not be created"
                    )
                )
            })?;
            let temp_path = temp_dir.join(&file_name);
            image
                .save(&temp_path, config.image_format)
                .map_err(|error| error.to_string())?;
            if config.open_editor_after_capture {
                open_editor_foreground(temp_path, true);
            } else {
                quick_action_bar(&temp_path, &image, true);
            }
        }
        CaptureFinish::SavedThenEditor | CaptureFinish::SavedThenQuickAction
            if prefs.ask_save_location =>
        {
            // RC7 Tahap 4 (master 3.8): auto-save ON + selalu-tanya
            // ON = selesai Layar Penuh/Area langsung membuka native
            // Save As, bukan diam-diam menulis ke folder default.
            // Batal dialog: screenshot tidak hilang, jatuh ke temp +
            // Editor/Quick Action agar Simpan bisa dicoba lagi.
            match save_capture_via_dialog(&image, &config, &file_name) {
                Some(path) => {
                    if config.open_editor_after_capture {
                        open_editor_foreground(path, false);
                    } else {
                        quick_action_bar(&path, &image, false);
                    }
                }
                None => {
                    let temp_dir = std::env::temp_dir().join("LukeCapture");
                    std::fs::create_dir_all(&temp_dir).map_err(|error| {
                        format!(
                            "{}: {error}",
                            tr(
                                "Folder temp tidak dapat dibuat",
                                "Temp folder could not be created"
                            )
                        )
                    })?;
                    let temp_path = temp_dir.join(&file_name);
                    image
                        .save(&temp_path, config.image_format)
                        .map_err(|error| error.to_string())?;
                    if config.open_editor_after_capture {
                        open_editor_foreground(temp_path, true);
                    } else {
                        quick_action_bar(&temp_path, &image, true);
                    }
                }
            }
        }
        CaptureFinish::SavedThenEditor | CaptureFinish::SavedThenQuickAction => {
            // Opt-in auto-save + selalu-tanya OFF: straight to the
            // output folder.
            let directory = config.resolved_output_directory();
            std::fs::create_dir_all(&directory).map_err(|error| {
                format!(
                    "{}: {error}",
                    tr(
                        "Folder output tidak dapat dibuat",
                        "Output folder could not be created"
                    )
                )
            })?;
            let stem = file_name
                .rsplit_once('.')
                .map(|(stem, _)| stem.to_string())
                .unwrap_or_else(|| file_name.clone());
            let path = unique_output_path(&directory, &stem, config.image_format.extension());
            image
                .save(&path, config.image_format)
                .map_err(|error| error.to_string())?;
            toast(
                tr("Screenshot tersimpan", "Screenshot saved"),
                &format!("{} {}", tr("Disimpan ke", "Saved to"), path.display()),
            );
            if config.open_editor_after_capture {
                open_editor_foreground(path, false);
            } else {
                quick_action_bar(&path, &image, false);
            }
        }
    }
    Ok(())
}

fn open_editor_foreground(path: PathBuf, temporary: bool) {
    match open_editor_with_handoff(path.clone(), temporary) {
        Ok(()) => bring_window_to_foreground(w!("Luke Capture Editor")),
        Err(error) => {
            crate::logging::log(&format!(
                "{}: {error}",
                tr("Editor gagal dibuka", "Editor could not be opened")
            ));
            show_error_box(
                tr(
                    "Luke Capture - Editor gagal dibuka",
                    "Luke Capture - Editor failed to open",
                ),
                &format!(
                    "{error}\n\n{} {}. {}",
                    tr("Screenshot ada di", "The screenshot is at"),
                    path.display(),
                    tr("Folder akan dibuka.", "The folder will open.")
                ),
            );
            open_path(path.parent().unwrap_or(&path));
        }
    }
}

/// Polls briefly for a just-spawned window and brings it to the foreground.
fn bring_window_to_foreground(title: PCWSTR) {
    for _ in 0..30 {
        // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
        unsafe {
            if let Ok(hwnd) = FindWindowW(None, title)
                && !hwnd.is_invalid()
            {
                let _ = SetForegroundWindow(hwnd);
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Screenshot finished without auto-editor: Quick Action Bar
/// (Salin | Simpan | Edit | Sematkan | Menu Utama). With auto-save OFF
/// the image lives in temp until Simpan writes it via Save-As.
fn quick_action_bar(path: &Path, image: &ImageBuffer, temporary: bool) {
    let mut saved_path: Option<PathBuf> = if temporary {
        None
    } else {
        Some(path.to_path_buf())
    };
    loop {
        let body = match &saved_path {
            Some(saved) => format!(
                "✓ {}:\n{}",
                tr("Tersimpan di", "Saved to"),
                saved.display()
            ),
            None => tr(
                "Screenshot belum disimpan ke disk.\nSudah disalin ke clipboard (bila aktif).",
                "The screenshot is not saved to disk yet.\nIt was copied to the clipboard (if enabled).",
            )
            .to_string(),
        };
        // Salin (indeks 0) ditangani di dalam dialog: hijau
        // "✓ Tersalin!" 1,8 detik + toast, dialog tetap terbuka
        // (master 3.3). Cabang Some(0) tidak pernah tercapai.
        // RC8 2.4: sesudah tersimpan ada Buka Folder + Salin Path.
        let mut buttons: Vec<&str> = vec![
            tr("Salin", "Copy"),
            tr("Simpan", "Save"),
            tr("Edit", "Edit"),
            tr("Sematkan", "Pin"),
        ];
        if saved_path.is_some() {
            buttons.push(tr("Buka Folder", "Open Folder"));
            buttons.push(tr("Salin Path", "Copy Path"));
        }
        buttons.push(tr("Menu Utama", "Main Menu"));
        let main_menu_index = buttons.len() - 1;
        match action_dialog_with_copy(
            tr("Screenshot Selesai", "Screenshot Done"),
            &body,
            &buttons,
            0,
            ActionCopy::Image(image.clone()),
        ) {
            Some(0) => {}
            Some(1) => {
                // Simpan menghormati selalu-tanya (default ON):
                // ON = native Save As 3 filter; OFF = langsung ke
                // folder hasil. Batal = kembali ke bar, tidak ada
                // file ditulis diam-diam (master 3.8).
                let config = Config::load(&default_config_path()).unwrap_or_default();
                let unix = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_secs() as i64)
                    .unwrap_or(0);
                let default_name = crate::editor_image::screenshot_filename_wib(
                    unix,
                    config.image_format.extension(),
                );
                if load_ui_prefs().ask_save_location {
                    if let Some(chosen) = save_capture_via_dialog(image, &config, &default_name) {
                        saved_path = Some(chosen);
                    }
                } else {
                    let directory = config.resolved_output_directory();
                    let stem = default_name
                        .rsplit_once('.')
                        .map(|(stem, _)| stem.to_string())
                        .unwrap_or_else(|| default_name.clone());
                    let target =
                        unique_output_path(&directory, &stem, config.image_format.extension());
                    let written = std::fs::create_dir_all(&directory)
                        .map_err(|error| error.to_string())
                        .and_then(|()| {
                            image
                                .save(&target, config.image_format)
                                .map_err(|error| error.to_string())
                        });
                    match written {
                        Ok(()) => {
                            toast(
                                tr("Screenshot tersimpan", "Screenshot saved"),
                                &format!("{} {}", tr("Disimpan ke", "Saved to"), target.display()),
                            );
                            saved_path = Some(target);
                        }
                        Err(error) => {
                            show_error_box(
                                "Luke Capture",
                                &format!("{}: {error}", tr("Gagal menyimpan", "Save failed")),
                            );
                        }
                    }
                }
            }
            Some(2) => {
                open_editor_foreground(path.to_path_buf(), temporary);
                return;
            }
            Some(3) => spawn_mode_args("--pin", &path.display().to_string()),
            Some(index) if index == main_menu_index => {
                spawn_mode("--hub");
                bring_window_to_foreground(w!("Luke Capture"));
                return;
            }
            Some(4) if saved_path.is_some() => {
                if let Some(saved) = &saved_path {
                    let select = crate::utils::explorer_select_argument(saved);
                    if let Err(error) = Command::new("explorer.exe").arg(select).spawn() {
                        crate::logging::log(&format!("Folder hasil gagal dibuka: {error}"));
                        toast(
                            "Luke Capture",
                            tr("Gagal membuka folder.", "Failed to open the folder."),
                        );
                    }
                }
            }
            Some(5) if saved_path.is_some() => {
                if let Some(saved) = &saved_path {
                    match copy_text_to_clipboard(&saved.display().to_string()) {
                        Ok(()) => toast(
                            "Luke Capture",
                            tr(
                                "✓ Path tersalin ke clipboard.",
                                "✓ Path copied to clipboard.",
                            ),
                        ),
                        Err(error) => toast("Luke Capture", &error),
                    }
                }
            }
            _ => {
                // Esc/X: Hub back to the foreground, never a dead end.
                spawn_mode("--hub");
                bring_window_to_foreground(w!("Luke Capture"));
                return;
            }
        }
    }
}

fn open_editor_with_handoff(media_path: PathBuf, temporary: bool) -> Result<(), String> {
    let handoff = Handoff::new(HandoffKind::Screenshot, media_path, temporary);
    let state_path = temp_handoff_path();
    handoff
        .write(&state_path)
        .map_err(|error| error.to_string())?;
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    match Command::new(exe).arg("--editor").arg(&state_path).spawn() {
        Ok(child) => {
            assign_child_to_job(&child);
            Ok(())
        }
        Err(error) => {
            let cleanup = HandoffCleanup::new(state_path, &handoff);
            drop(cleanup);
            Err(format!(
                "{}: {error}",
                tr("Editor gagal dibuka", "Editor could not be opened")
            ))
        }
    }
}

pub fn copy_image_to_clipboard(image: &ImageBuffer) -> Result<(), String> {
    let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
    let pixel_bytes = image.width as usize * image.height as usize * 4;
    let total = header_size + pixel_bytes;
    // SAFETY: memori global clipboard; setelah SetClipboardData sukses kepemilikan berpindah ke OS dan tidak disentuh lagi.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, total).map_err(|error| {
            format!(
                "{}: {error}",
                tr(
                    "Memori clipboard gagal dialokasikan",
                    "Clipboard memory could not be allocated"
                )
            )
        })?;
        let pointer = GlobalLock(memory) as *mut u8;
        if pointer.is_null() {
            let _ = GlobalFree(Some(memory));
            return Err(tr(
                "Memori clipboard gagal dikunci.",
                "Clipboard memory could not be locked.",
            )
            .to_string());
        }
        let header = BITMAPINFOHEADER {
            biSize: header_size as u32,
            biWidth: image.width as i32,
            biHeight: -(image.height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: pixel_bytes as u32,
            ..Default::default()
        };
        std::ptr::copy_nonoverlapping(
            &header as *const BITMAPINFOHEADER as *const u8,
            pointer,
            header_size,
        );
        let pixels = pointer.add(header_size);
        for (index, rgba) in image.rgba.as_chunks::<4>().0.iter().enumerate() {
            let offset = index * 4;
            *pixels.add(offset) = rgba[2];
            *pixels.add(offset + 1) = rgba[1];
            *pixels.add(offset + 2) = rgba[0];
            *pixels.add(offset + 3) = 255;
        }
        let _ = GlobalUnlock(memory);

        if OpenClipboard(None).is_err() {
            let _ = GlobalFree(Some(memory));
            return Err(tr(
                "Clipboard sedang dipakai aplikasi lain. Screenshot tetap dapat disimpan ke file.",
                "Clipboard is in use by another app. The screenshot can still be saved to a file.",
            )
            .to_string());
        }
        let _ = EmptyClipboard();
        let result = SetClipboardData(CF_DIB.0 as u32, Some(HANDLE(memory.0)));
        let _ = CloseClipboard();
        if result.is_err() {
            let _ = GlobalFree(Some(memory));
            return Err(tr(
                "Screenshot gagal disalin ke clipboard.",
                "Screenshot could not be copied to the clipboard.",
            )
            .to_string());
        }
    }
    Ok(())
}

/// Salin teks ke clipboard sebagai CF_UNICODETEXT (13), mis. path
/// rekaman dari layar Review. Kegagalan dilaporkan, tidak diam-diam.
pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: memori global clipboard; setelah SetClipboardData sukses kepemilikan berpindah ke OS dan tidak disentuh lagi.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).map_err(|error| {
            format!(
                "{}: {error}",
                tr(
                    "Memori clipboard gagal dialokasikan",
                    "Clipboard memory could not be allocated"
                )
            )
        })?;
        let pointer = GlobalLock(memory) as *mut u16;
        if pointer.is_null() {
            let _ = GlobalFree(Some(memory));
            return Err(tr(
                "Memori clipboard gagal dikunci.",
                "Clipboard memory could not be locked.",
            )
            .to_string());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), pointer, wide.len());
        let _ = GlobalUnlock(memory);
        if OpenClipboard(None).is_err() {
            let _ = GlobalFree(Some(memory));
            return Err(tr(
                "Clipboard sedang dipakai aplikasi lain.",
                "Clipboard is in use by another app.",
            )
            .to_string());
        }
        let _ = EmptyClipboard();
        let result = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(memory.0)));
        let _ = CloseClipboard();
        if result.is_err() {
            let _ = GlobalFree(Some(memory));
            return Err(tr(
                "Teks gagal disalin ke clipboard.",
                "Text could not be copied to the clipboard.",
            )
            .to_string());
        }
    }
    Ok(())
}

#[derive(Default, Clone, Copy, PartialEq)]
enum OverlayMode {
    #[default]
    Area,
    Window,
    Fullscreen,
}

#[derive(Default)]
struct OverlayState {
    virtual_rect: Rect,
    start: Option<(i32, i32)>,
    current: Option<(i32, i32)>,
    dragging: bool,
    selected: Option<Rect>,
    cancelled: bool,
    background: Option<ImageBuffer>,
    dimmed_bgra: Vec<u8>,
    clean_bgra: Vec<u8>,
    window_edges: Vec<Rect>,
    mode: OverlayMode,
    hover_window: Option<Rect>,
    hover_segment: Option<usize>,
    /// Selection made; resize handles shown until Enter/double-click.
    adjusting: bool,
    drag_handle: Option<usize>,
    move_offset: Option<(i32, i32)>,
    /// Measured mode-bar segment widths per DPI scale bits,
    /// filled by GetTextExtentPoint32W on first use so hit
    /// testing and painting always agree (S0251).
    segment_widths: std::cell::Cell<Option<(u32, [i32; 4])>>,
}

/// 8 resize-handle centres (virtual-screen coords): TL T TR R BR B BL L.
fn overlay_handle_points(rect: Rect) -> [(i32, i32); 8] {
    let (x, y) = (rect.x, rect.y);
    let (r, b) = (rect.right(), rect.bottom());
    let (cx, cy) = (x + rect.width as i32 / 2, y + rect.height as i32 / 2);
    [
        (x, y),
        (cx, y),
        (r, y),
        (r, cy),
        (r, b),
        (cx, b),
        (x, b),
        (x, cy),
    ]
}

thread_local! {
    static OVERLAY_STATE: RefCell<OverlayState> = RefCell::new(OverlayState::default());
}

/// Mode bar segments: (label, mode). `None` mode = Batal.
/// Label mengikuti bahasa antarmuka (master 1.3).
fn overlay_segments() -> [(&'static str, Option<OverlayMode>); 4] {
    [
        (tr("Area", "Area"), Some(OverlayMode::Area)),
        (tr("Jendela", "Window"), Some(OverlayMode::Window)),
        (
            tr("Layar Penuh", "Fullscreen"),
            Some(OverlayMode::Fullscreen),
        ),
        (tr("Batal (Esc)", "Cancel (Esc)"), None),
    ]
}

const OVERLAY_BAR_TOP: i32 = 16;
const OVERLAY_BAR_HEIGHT: i32 = 40;

/// Segment width for one measured label: icon room + label +
/// padding, with a minimum touch target. Pure, unit-tested.
fn overlay_segment_width(text_width: i32, scale: f32) -> i32 {
    (text_width.max(0) + scaled(52, scale)).max(scaled(72, scale))
}

/// Segment rects from measured widths, centred in `width`.
/// Pure layout: painting and hit testing share this result.
fn overlay_segment_rects_from_widths(width: i32, scale: f32, widths: [i32; 4]) -> Vec<RECT> {
    let total: i32 = widths.iter().sum();
    let top = scaled(OVERLAY_BAR_TOP, scale);
    let height = scaled(OVERLAY_BAR_HEIGHT, scale);
    let mut x = (width - total) / 2;
    widths
        .into_iter()
        .map(|segment_width| {
            let rect = RECT {
                left: x,
                top,
                right: x + segment_width,
                bottom: top + height,
            };
            x += segment_width;
            rect
        })
        .collect()
}

/// Measure the four segment labels with the overlay font at
/// this window's DPI (S0251/S0264). Falls back to a per-character
/// estimate if text measurement fails, never to a fixed width
/// that clips long labels.
fn overlay_measured_widths(hwnd: HWND, scale: f32) -> [i32; 4] {
    if let Some((bits, widths)) = OVERLAY_STATE.with(|state| state.borrow().segment_widths.get())
        && bits == scale.to_bits()
    {
        return widths;
    }
    // SAFETY: screen DC borrowed and released on this path; the
    // font is created, selected, restored, and deleted here.
    let widths = unsafe {
        let hdc = GetDC(Some(hwnd));
        let font = segoe_font(14, 600, scale, false);
        let old_font = SelectObject(hdc, font.into());
        let mut widths = [0i32; 4];
        for (index, (label, _)) in overlay_segments().iter().enumerate() {
            let wide: Vec<u16> = label.encode_utf16().collect();
            let mut extent = SIZE::default();
            let measured =
                GetTextExtentPoint32W(hdc, &wide, &mut extent).as_bool() && extent.cx > 0;
            let text_width = if measured {
                extent.cx
            } else {
                scaled((label.chars().count() as i32) * 8, scale)
            };
            widths[index] = overlay_segment_width(text_width, scale);
        }
        SelectObject(hdc, old_font);
        let _ = DeleteObject(font.into());
        let _ = ReleaseDC(Some(hwnd), hdc);
        widths
    };
    OVERLAY_STATE.with(|state| {
        state
            .borrow()
            .segment_widths
            .set(Some((scale.to_bits(), widths)));
    });
    widths
}

/// Mode-bar rects for this overlay window at its own DPI.
fn overlay_segment_rects(hwnd: HWND, width: i32) -> Vec<RECT> {
    let scale = dpi_scale_for(hwnd);
    overlay_segment_rects_from_widths(width, scale, overlay_measured_widths(hwnd, scale))
}

fn run_overlay() -> Result<(), String> {
    match run_overlay_select()? {
        Some(rect) => capture_and_finish(rect),
        None => {
            // Esc/Batal: Hub foreground lagi.
            spawn_mode("--hub");
            bring_window_to_foreground(w!("Luke Capture"));
            Ok(())
        }
    }
}

/// Shows the selection overlay and returns the chosen rectangle, or `None`
/// on Esc/Batal/right-click. Shared by screenshot and record-area.
pub fn run_overlay_select() -> Result<Option<Rect>, String> {
    let virtual_rect = virtual_screen_rect()?;
    // Hub was just hidden/closed: wait for DWM before the background shot.
    std::thread::sleep(std::time::Duration::from_millis(200));
    let background = capture_gdi(virtual_rect).ok();
    let (dimmed_bgra, clean_bgra) = match &background {
        Some(image) => {
            let mut clean = image.rgba.clone();
            for pixel in clean.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
            let mut dimmed = clean.clone();
            for pixel in dimmed.as_chunks_mut::<4>().0 {
                pixel[0] = (pixel[0] as u16 * 62 / 100) as u8;
                pixel[1] = (pixel[1] as u16 * 62 / 100) as u8;
                pixel[2] = (pixel[2] as u16 * 62 / 100) as u8;
            }
            (dimmed, clean)
        }
        None => (Vec::new(), Vec::new()),
    };
    let window_edges = list_windows()
        .map(|windows| windows.into_iter().map(|window| window.rect).collect())
        .unwrap_or_default();
    OVERLAY_STATE.with(|state| {
        *state.borrow_mut() = OverlayState {
            virtual_rect,
            background,
            dimmed_bgra,
            clean_bgra,
            window_edges,
            ..Default::default()
        }
    });

    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|error| {
            format!(
                "{}: {error}",
                tr("Module handle tidak tersedia", "Module handle unavailable")
            )
        })?;
        let class_name = w!("LukeCaptureOverlayWindow");
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(overlay_window_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(format!(
                "{}: {}",
                tr(
                    "Window class overlay gagal didaftarkan",
                    "Overlay window class could not be registered"
                ),
                GetLastError().0
            ));
        }
        let overlay_title = wide_null(tr("Pilih area screenshot", "Select screenshot area"));
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            PCWSTR(overlay_title.as_ptr()),
            WS_POPUP | WS_VISIBLE,
            virtual_rect.x,
            virtual_rect.y,
            virtual_rect.width as i32,
            virtual_rect.height as i32,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|error| {
            format!(
                "{}: {error}",
                tr(
                    "Overlay screenshot gagal dibuat",
                    "Screenshot overlay could not be created"
                )
            )
        })?;
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));

        let mut message = MSG::default();
        loop {
            let result = GetMessageW(&mut message, None, 0, 0);
            if result.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = DestroyWindow(hwnd);
    }

    let (selected, cancelled) = OVERLAY_STATE.with(|state| {
        let state = state.borrow();
        (state.selected, state.cancelled)
    });
    if cancelled {
        return Ok(None);
    }
    match selected {
        Some(rect) if rect.width >= 2 && rect.height >= 2 => Ok(Some(rect)),
        _ => Ok(None),
    }
}

fn overlay_local_point(lparam: LPARAM) -> (i32, i32) {
    (
        (lparam.0 & 0xffff) as i16 as i32,
        ((lparam.0 >> 16) & 0xffff) as i16 as i32,
    )
}

// SAFETY: window proc overlay; OVERLAY_STATE thread_local di
// thread overlay, buffer BGRA dimiliki state dan tidak dibagikan
// antar-thread. Pointer DIB hanya dipakai selama paint sinkron.
unsafe extern "system" fn overlay_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: pemanggilan Win32/COM dengan handle milik proses ini; argumen pointer/string valid selama pemanggilan sinkron dan handle dibebaskan berpasangan pada jalur yang sama.
    unsafe {
        match message {
            WM_LBUTTONDOWN => {
                let local = overlay_local_point(lparam);
                let point = overlay_point(lparam);
                let mut finished = false;
                OVERLAY_STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    // Mode bar first: Area | Jendela | Layar Penuh | Batal.
                    let segments = overlay_segment_rects(hwnd, state.virtual_rect.width as i32);
                    for (index, segment) in segments.iter().enumerate() {
                        if local.0 >= segment.left
                            && local.0 < segment.right
                            && local.1 >= segment.top
                            && local.1 < segment.bottom
                        {
                            match overlay_segments()[index].1 {
                                Some(OverlayMode::Fullscreen) => {
                                    state.selected = Some(state.virtual_rect);
                                    finished = true;
                                }
                                Some(mode) => state.mode = mode,
                                None => {
                                    state.cancelled = true;
                                    finished = true;
                                }
                            }
                            return;
                        }
                    }
                    if state.adjusting
                        && let Some(rect) = state.selected
                    {
                        // Resize handles first, then move-inside, else new drag.
                        for (index, handle) in overlay_handle_points(rect).iter().enumerate() {
                            if (point.0 - handle.0).abs() <= 10 && (point.1 - handle.1).abs() <= 10
                            {
                                state.drag_handle = Some(index);
                                state.dragging = true;
                                return;
                            }
                        }
                        if point.0 >= rect.x
                            && point.0 < rect.right()
                            && point.1 >= rect.y
                            && point.1 < rect.bottom()
                        {
                            state.move_offset = Some((point.0 - rect.x, point.1 - rect.y));
                            state.dragging = true;
                            return;
                        }
                        state.adjusting = false;
                        state.selected = None;
                    }
                    match state.mode {
                        OverlayMode::Window => {
                            if let Some(rect) = state.hover_window {
                                state.selected = Some(rect);
                                finished = true;
                            }
                        }
                        _ => {
                            state.start = Some(point);
                            state.current = Some(point);
                            state.dragging = true;
                        }
                    }
                });
                if finished {
                    PostQuitMessage(0);
                } else {
                    SetCapture(hwnd);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let local = overlay_local_point(lparam);
                let point = overlay_point(lparam);
                OVERLAY_STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    state.current = Some(point);
                    let segments = overlay_segment_rects(hwnd, state.virtual_rect.width as i32);
                    state.hover_segment = segments.iter().position(|segment| {
                        local.0 >= segment.left
                            && local.0 < segment.right
                            && local.1 >= segment.top
                            && local.1 < segment.bottom
                    });
                    if state.dragging
                        && let Some(rect) = state.selected
                    {
                        if let Some(handle) = state.drag_handle {
                            let (mut x, mut y) = (rect.x, rect.y);
                            let (mut r, mut b) = (rect.right(), rect.bottom());
                            match handle {
                                0 => {
                                    x = point.0;
                                    y = point.1;
                                }
                                1 => y = point.1,
                                2 => {
                                    r = point.0;
                                    y = point.1;
                                }
                                3 => r = point.0,
                                4 => {
                                    r = point.0;
                                    b = point.1;
                                }
                                5 => b = point.1,
                                6 => {
                                    x = point.0;
                                    b = point.1;
                                }
                                _ => x = point.0,
                            }
                            let resized = Rect::from_corners(x, y, r, b);
                            if resized.width >= 2 && resized.height >= 2 {
                                state.selected = Some(resized);
                            }
                        } else if let Some(offset) = state.move_offset {
                            let max_x = state.virtual_rect.right() - rect.width as i32;
                            let max_y = state.virtual_rect.bottom() - rect.height as i32;
                            state.selected = Some(Rect::new(
                                (point.0 - offset.0).clamp(state.virtual_rect.x, max_x),
                                (point.1 - offset.1).clamp(state.virtual_rect.y, max_y),
                                rect.width,
                                rect.height,
                            ));
                        }
                    }
                    if state.mode == OverlayMode::Window {
                        state.hover_window = state
                            .window_edges
                            .iter()
                            .filter(|rect| {
                                point.0 >= rect.x
                                    && point.0 < rect.right()
                                    && point.1 >= rect.y
                                    && point.1 < rect.bottom()
                                    && rect.width >= 40
                                    && rect.height >= 40
                            })
                            .min_by_key(|rect| rect.width as u64 * rect.height as u64)
                            .copied();
                    }
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let point = overlay_point(lparam);
                OVERLAY_STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    if state.dragging {
                        if state.drag_handle.is_some() || state.move_offset.is_some() {
                            // Finished resizing/moving: stay in adjust mode.
                            state.drag_handle = None;
                            state.move_offset = None;
                        } else if let Some(start) = state.start {
                            let rect = Rect::from_corners(start.0, start.1, point.0, point.1);
                            if rect.width >= 2 && rect.height >= 2 {
                                state.selected = Some(rect);
                                state.adjusting = true;
                            }
                        }
                        state.dragging = false;
                    }
                });
                let _ = ReleaseCapture();
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_LBUTTONDBLCLK => {
                let adjusting = OVERLAY_STATE.with(|state| state.borrow().adjusting);
                if adjusting {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            WM_KEYDOWN if wparam.0 == VK_RETURN.0 as usize => {
                let adjusting = OVERLAY_STATE.with(|state| state.borrow().adjusting);
                if adjusting {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let hover = OVERLAY_STATE.with(|state| state.borrow().hover_segment);
                let cursor = if hover.is_some() { IDC_HAND } else { IDC_CROSS };
                let _ = SetCursor(Some(LoadCursorW(None, cursor).unwrap_or_default()));
                LRESULT(1)
            }
            WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
                OVERLAY_STATE.with(|state| state.borrow_mut().cancelled = true);
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                OVERLAY_STATE.with(|state| state.borrow_mut().cancelled = true);
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_DISPLAYCHANGE => {
                // Monitor/resolution changed under the overlay:
                // adopt the new virtual rect, drop the stale
                // background snapshot, and resize to cover it
                // (S0261). Selection outside the new desktop is
                // cleared rather than captured blind.
                if let Ok(rect) = virtual_screen_rect() {
                    OVERLAY_STATE.with(|state| {
                        let mut state = state.borrow_mut();
                        state.virtual_rect = rect;
                        state.background = None;
                        state.dimmed_bgra.clear();
                        state.clean_bgra.clear();
                        state.segment_widths.set(None);
                        if state
                            .selected
                            .is_some_and(|selected| selected.intersection(rect) != Some(selected))
                        {
                            state.selected = None;
                            state.adjusting = false;
                        }
                    });
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        rect.x,
                        rect.y,
                        rect.width as i32,
                        rect.height as i32,
                        SWP_NOACTIVATE,
                    );
                }
                let _ = InvalidateRect(Some(hwnd), None, true);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                // Per-monitor DPI change: follow the OS suggested
                // rect and re-measure the mode bar at the new
                // scale (S0262).
                OVERLAY_STATE.with(|state| state.borrow().segment_widths.set(None));
                let suggested = lparam.0 as *const RECT;
                if !suggested.is_null() {
                    // SAFETY: lparam of WM_DPICHANGED points to the
                    // OS suggested RECT, valid during this message.
                    let rect = unsafe { *suggested };
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                }
                let _ = InvalidateRect(Some(hwnd), None, true);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                paint_overlay(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

fn overlay_point(lparam: LPARAM) -> (i32, i32) {
    let (x, y) = overlay_local_point(lparam);
    OVERLAY_STATE.with(|state| {
        let state = state.borrow();
        let mut point = (state.virtual_rect.x + x, state.virtual_rect.y + y);
        if state.mode == OverlayMode::Area {
            for rect in &state.window_edges {
                for edge in [rect.x, rect.right()] {
                    if (point.0 - edge).abs() <= 8 {
                        point.0 = edge;
                    }
                }
                for edge in [rect.y, rect.bottom()] {
                    if (point.1 - edge).abs() <= 8 {
                        point.1 = edge;
                    }
                }
            }
        }
        point
    })
}

/// Pill membulat overlay (RC9 5.2): isi gelap + border tipis.
/// Warna COLORREF format BGR.
// SAFETY: GDI: handle dibuat dan dibebaskan berpasangan di jalur ini; pointer piksel/DIB valid selama pemanggilan sinkron dan ukuran buffer sesuai dimensi bitmap.
unsafe fn overlay_pill(dc: HDC, rect: RECT, radius: i32, fill: COLORREF, border: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, 1, border);
        let old_brush = SelectObject(dc, brush.into());
        let old_pen = SelectObject(dc, pen.into());
        let _ = RoundRect(
            dc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            radius,
            radius,
        );
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(pen.into());
    }
}

/// Ikon vektor mode bar overlay (RC9 5.2), digambar garis GDI
/// 18x14 di sekitar (cx, cy): 0 Area (persegi putus-putus),
/// 1 Jendela (persegi + bilah judul), 2 Layar Penuh (sudut
/// bingkai), 3 Batal (silang).
// SAFETY: GDI: handle dibuat dan dibebaskan berpasangan di jalur ini; pointer piksel/DIB valid selama pemanggilan sinkron dan ukuran buffer sesuai dimensi bitmap.
unsafe fn overlay_mode_icon(dc: HDC, index: usize, cx: i32, cy: i32) {
    unsafe {
        let style = if index == 0 { PS_DASH } else { PS_SOLID };
        let pen = CreatePen(style, 2, COLORREF(0x00FF_FFFF));
        let old_pen = SelectObject(dc, pen.into());
        let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
        match index {
            0 | 1 => {
                let _ = Rectangle(dc, cx - 9, cy - 7, cx + 9, cy + 7);
                if index == 1 {
                    let _ = MoveToEx(dc, cx - 9, cy - 2, None);
                    let _ = LineTo(dc, cx + 9, cy - 2);
                }
            }
            2 => {
                for (dx, dy) in [(-1, -1), (1, -1), (1, 1), (-1, 1)] {
                    let _ = MoveToEx(dc, cx + dx * 9, cy + dy * 3, None);
                    let _ = LineTo(dc, cx + dx * 9, cy + dy * 7);
                    let _ = LineTo(dc, cx + dx * 3, cy + dy * 7);
                }
            }
            _ => {
                let _ = MoveToEx(dc, cx - 6, cy - 6, None);
                let _ = LineTo(dc, cx + 6, cy + 6);
                let _ = MoveToEx(dc, cx + 6, cy - 6, None);
                let _ = LineTo(dc, cx - 6, cy + 6);
            }
        }
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        let _ = DeleteObject(pen.into());
    }
}

/// Mode bar + hint pill of the selection overlay, split out of
/// the giant paint block (batch 04) so each unsafe region stays
/// reviewable.
///
/// # Safety
/// `memory_dc` must be a live DC with the overlay font selected;
/// all GDI objects created here are freed before returning.
unsafe fn paint_overlay_mode_bar(
    hwnd: HWND,
    memory_dc: HDC,
    width: i32,
    mode: OverlayMode,
    hover_segment: Option<usize>,
    adjusting: bool,
) {
    // SAFETY: see the function safety contract above.
    unsafe {
        // Floating pill mode bar (RC9 5.2): satu kapsul gelap
        // membulat, segmen aktif teal membulat, ikon vektor +
        // label. Putih di atas gelap (kontras > 14:1).
        let segments = overlay_segment_rects(hwnd, width);
        if let (Some(first), Some(last)) = (segments.first(), segments.last()) {
            let bar = RECT {
                left: first.left - 6,
                top: first.top - 6,
                right: last.right + 6,
                bottom: last.bottom + 6,
            };
            overlay_pill(
                memory_dc,
                bar,
                26,
                COLORREF(0x0027_1811), // #111827 in BGR
                COLORREF(0x006E_760F), // teal #0F766E border
            );
        }
        for (index, segment) in segments.iter().enumerate() {
            let active = overlay_segments()[index].1 == Some(mode);
            let hovered = hover_segment == Some(index);
            if active || hovered {
                let inset = RECT {
                    left: segment.left + 2,
                    top: segment.top + 2,
                    right: segment.right - 2,
                    bottom: segment.bottom - 2,
                };
                overlay_pill(
                    memory_dc,
                    inset,
                    18,
                    if active {
                        COLORREF(0x006E_760F) // teal #0F766E
                    } else {
                        COLORREF(0x0037_291F) // #1F2937 hover
                    },
                    if active {
                        COLORREF(0x00A6_B814) // teal terang #14B8A6
                    } else {
                        COLORREF(0x0037_291F)
                    },
                );
            }
            let label: Vec<u16> = overlay_segments()[index].0.encode_utf16().collect();
            let mut extent = SIZE::default();
            let _ = GetTextExtentPoint32W(memory_dc, &label, &mut extent);
            let cy = (segment.top + segment.bottom) / 2;
            let group_width = 24 + extent.cx;
            let group_left = segment.left + (segment.right - segment.left - group_width) / 2;
            overlay_mode_icon(memory_dc, index, group_left + 9, cy);
            let _ = SetTextColor(memory_dc, COLORREF(0x00FF_FFFF));
            let _ = TextOutW(memory_dc, group_left + 24, cy - extent.cy / 2, &label);
        }

        // Tooltip for the hovered mode + persistent hint line.
        let hint = if adjusting {
            tr(
                "Enter / klik dua kali untuk ambil \u{2022} seret handle untuk ubah ukuran \u{2022} Esc batal",
                "Enter / double-click to capture \u{2022} drag handles to resize \u{2022} Esc cancels",
            )
        } else if let Some(index) = hover_segment {
            match index {
                0 => tr(
                    "Area: seret untuk memilih area",
                    "Area: drag to select an area",
                ),
                1 => tr(
                    "Jendela: klik jendela yang disorot",
                    "Window: click the highlighted window",
                ),
                2 => tr(
                    "Layar Penuh: ambil seluruh layar",
                    "Fullscreen: capture the whole screen",
                ),
                _ => tr(
                    "Batal (Esc): kembali ke Menu Utama",
                    "Cancel (Esc): back to Main Menu",
                ),
            }
        } else {
            tr("Seret untuk memilih area", "Drag to select an area")
        };
        {
            let wide: Vec<u16> = hint.encode_utf16().collect();
            let mut extent = SIZE::default();
            let _ = GetTextExtentPoint32W(memory_dc, &wide, &mut extent);
            let hint_rect = RECT {
                left: (width - extent.cx - 16) / 2,
                top: 62,
                right: (width + extent.cx + 16) / 2,
                bottom: 62 + extent.cy + 10,
            };
            overlay_pill(
                memory_dc,
                hint_rect,
                hint_rect.bottom - hint_rect.top,
                COLORREF(0x0027_1811),
                COLORREF(0x006E_760F),
            );
            let _ = SetTextColor(memory_dc, COLORREF(0x00FF_FFFF));
            let _ = TextOutW(memory_dc, hint_rect.left + 8, hint_rect.top + 5, &wide);
        }
    }
}

fn paint_overlay(hwnd: HWND) {
    // Paint is synchronous on the overlay thread; the state is
    // borrowed for the paint and BGRA buffers are not cloned.
    // SAFETY: BeginPaint/EndPaint pair on this hwnd; GDI handles
    // are created and freed inside paint_overlay_locked.
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut paint);
        OVERLAY_STATE.with(|state| {
            paint_overlay_locked(hwnd, hdc, &state.borrow());
        });
        let _ = EndPaint(hwnd, &paint);
    }
}

// SAFETY: pemanggilan Win32/COM dengan handle milik proses ini; argumen pointer/string valid selama pemanggilan sinkron dan handle dibebaskan berpasangan pada jalur yang sama.
unsafe fn paint_overlay_locked(hwnd: HWND, hdc: HDC, state: &OverlayState) {
    unsafe {
        let selection = if state.adjusting {
            state.selected
        } else {
            match state.mode {
                OverlayMode::Window => state.hover_window,
                _ => match (state.start, state.current) {
                    (Some(start), Some(current)) if state.dragging => {
                        Some(Rect::from_corners(start.0, start.1, current.0, current.1))
                    }
                    _ => None,
                },
            }
        };
        let virtual_rect = state.virtual_rect;
        let background = &state.background;
        let dimmed = &state.dimmed_bgra;
        let clean = &state.clean_bgra;
        let current = state.current;
        let mode = state.mode;
        let hover_segment = state.hover_segment;
        let adjusting = state.adjusting;
        let width = virtual_rect.width as i32;
        let height = virtual_rect.height as i32;
        let memory_dc = CreateCompatibleDC(Some(hdc));
        let bitmap = CreateCompatibleBitmap(hdc, width, height);
        let old_bitmap = SelectObject(memory_dc, bitmap.into());
        // This window's DPI, not the system DPI (S0264).
        let scale = dpi_scale_for(hwnd);
        let font = segoe_font(14, 600, scale, false);
        let small_font = segoe_font(12, 400, scale, true);
        let old_font = SelectObject(memory_dc, font.into());
        let _ = SetBkMode(memory_dc, TRANSPARENT);

        if let Some(background) = &background {
            let mut info = BITMAPINFO::default();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = background.width as i32;
            info.bmiHeader.biHeight = -(background.height as i32);
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB.0;
            let _ = StretchDIBits(
                memory_dc,
                0,
                0,
                width,
                height,
                0,
                0,
                background.width as i32,
                background.height as i32,
                Some(dimmed.as_ptr() as *const c_void),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            if let Some(selection) = selection {
                let left = selection.x - virtual_rect.x;
                let top = selection.y - virtual_rect.y;
                let _ = StretchDIBits(
                    memory_dc,
                    left,
                    top,
                    selection.width as i32,
                    selection.height as i32,
                    left,
                    top,
                    selection.width as i32,
                    selection.height as i32,
                    Some(clean.as_ptr() as *const c_void),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
        }

        // SAFETY: memory_dc/font are live for this paint; the
        // helper only draws into that DC.
        paint_overlay_mode_bar(hwnd, memory_dc, width, mode, hover_segment, adjusting);
        if let Some(selection) = selection {
            let left = selection.x - virtual_rect.x;
            let top = selection.y - virtual_rect.y;
            let right = left + selection.width as i32;
            let bottom = top + selection.height as i32;
            // Border tipis tegas (RC9 5.2): putih di luar, teal
            // di dalam, terbaca di latar terang maupun gelap.
            let old_brush = SelectObject(memory_dc, GetStockObject(NULL_BRUSH));
            let white_pen = CreatePen(PS_SOLID, 3, COLORREF(0x00FF_FFFF));
            let old_pen = SelectObject(memory_dc, white_pen.into());
            let _ = Rectangle(memory_dc, left - 1, top - 1, right + 1, bottom + 1);
            let teal_pen = CreatePen(PS_SOLID, 2, COLORREF(0x00A6_B814)); // #14B8A6
            SelectObject(memory_dc, teal_pen.into());
            let _ = Rectangle(memory_dc, left, top, right, bottom);
            SelectObject(memory_dc, old_brush);
            SelectObject(memory_dc, old_pen);
            let _ = DeleteObject(white_pen.into());
            let _ = DeleteObject(teal_pen.into());
            // Pill dimensi halus: "400 \u{00d7} 240".
            let label = format!("{} \u{00d7} {}", selection.width, selection.height);
            let wide: Vec<u16> = label.encode_utf16().collect();
            let mut extent = SIZE::default();
            let _ = GetTextExtentPoint32W(memory_dc, &wide, &mut extent);
            let label_rect = RECT {
                left,
                top: (top - extent.cy - 12).max(64),
                right: left + extent.cx + 16,
                bottom: (top - 4).max(64 + extent.cy + 8),
            };
            overlay_pill(
                memory_dc,
                label_rect,
                label_rect.bottom - label_rect.top,
                COLORREF(0x0027_1811),
                COLORREF(0x00A6_B814),
            );
            let _ = SetTextColor(memory_dc, COLORREF(0x00FF_FFFF));
            let _ = TextOutW(memory_dc, label_rect.left + 8, label_rect.top + 4, &wide);
        }

        // Loupe 8x: nearest-neighbour, pixel grid, crosshair, XY/WxH/HEX.
        if let (Some(background), Some(current)) = (&background, current) {
            let local_x = current.0 - virtual_rect.x;
            let local_y = current.1 - virtual_rect.y;
            if local_x >= 0
                && local_y >= 0
                && local_x < background.width as i32
                && local_y < background.height as i32
            {
                let source_size = 21;
                let loupe_size = source_size * 8;
                let source_x = (local_x - source_size / 2)
                    .clamp(0, (background.width as i32 - source_size).max(0));
                let source_y = (local_y - source_size / 2)
                    .clamp(0, (background.height as i32 - source_size).max(0));
                let dest_x = if local_x + 32 + loupe_size < width {
                    local_x + 32
                } else {
                    (local_x - 32 - loupe_size).max(0)
                };
                let mut dest_y = if local_y + 32 + loupe_size + 64 < height {
                    local_y + 32
                } else {
                    (local_y - 32 - loupe_size - 64).max(64)
                };
                // RC10: loupe tidak menimpa pill dimensi seleksi
                // (pill di atas-kiri seleksi); geser ke bawah
                // seleksi bila bertabrakan.
                if let Some(selection) = selection {
                    let sel_left = selection.x - virtual_rect.x;
                    let sel_top = selection.y - virtual_rect.y;
                    let pill_bottom = sel_top.max(64);
                    let overlaps = dest_x < sel_left + 180
                        && dest_x + loupe_size > sel_left
                        && dest_y < pill_bottom
                        && dest_y + loupe_size + 40 > sel_top - 40;
                    if overlaps {
                        dest_y = (sel_top + selection.height as i32 + 12)
                            .min((height - loupe_size - 48).max(64));
                    }
                }
                let mut info = BITMAPINFO::default();
                info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                info.bmiHeader.biWidth = background.width as i32;
                info.bmiHeader.biHeight = -(background.height as i32);
                info.bmiHeader.biPlanes = 1;
                info.bmiHeader.biBitCount = 32;
                info.bmiHeader.biCompression = BI_RGB.0;
                // Loupe membulat (RC9 5.2): clip sudut membulat,
                // zoom piksel tajam COLORONCOLOR (nearest).
                let clip = CreateRoundRectRgn(
                    dest_x,
                    dest_y,
                    dest_x + loupe_size + 1,
                    dest_y + loupe_size + 1,
                    36,
                    36,
                );
                let _ = SelectClipRgn(memory_dc, Some(clip));
                let _ = SetStretchBltMode(memory_dc, COLORONCOLOR);
                let _ = StretchDIBits(
                    memory_dc,
                    dest_x,
                    dest_y,
                    loupe_size,
                    loupe_size,
                    source_x,
                    source_y,
                    source_size,
                    source_size,
                    Some(clean.as_ptr() as *const c_void),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
                // Pixel grid every 8 px.
                let grid_pen = CreatePen(PS_SOLID, 1, COLORREF(0x0040_4040));
                let old_pen = SelectObject(memory_dc, grid_pen.into());
                for step in 0..=source_size {
                    let offset = step * 8;
                    let _ = MoveToEx(memory_dc, dest_x + offset, dest_y, None);
                    let _ = LineTo(memory_dc, dest_x + offset, dest_y + loupe_size);
                    let _ = MoveToEx(memory_dc, dest_x, dest_y + offset, None);
                    let _ = LineTo(memory_dc, dest_x + loupe_size, dest_y + offset);
                }
                // Crosshair tipis teal pada piksel tengah +
                // kotak piksel tengah putih.
                let cross_pen = CreatePen(PS_SOLID, 1, COLORREF(0x00A6_B814));
                SelectObject(memory_dc, cross_pen.into());
                let centre = loupe_size / 2;
                let _ = MoveToEx(memory_dc, dest_x + centre, dest_y, None);
                let _ = LineTo(memory_dc, dest_x + centre, dest_y + loupe_size);
                let _ = MoveToEx(memory_dc, dest_x, dest_y + centre, None);
                let _ = LineTo(memory_dc, dest_x + loupe_size, dest_y + centre);
                let centre_pen = CreatePen(PS_SOLID, 2, COLORREF(0x00FF_FFFF));
                SelectObject(memory_dc, centre_pen.into());
                let centre_brush = SelectObject(memory_dc, GetStockObject(NULL_BRUSH));
                let _ = Rectangle(
                    memory_dc,
                    dest_x + centre - 4,
                    dest_y + centre - 4,
                    dest_x + centre + 4,
                    dest_y + centre + 4,
                );
                SelectObject(memory_dc, centre_brush);
                let _ = DeleteObject(centre_pen.into());
                let _ = SelectClipRgn(memory_dc, None);
                let _ = DeleteObject(clip.into());
                // Border loupe membulat: putih luar + teal dalam,
                // terbaca di latar terang maupun gelap.
                let old_brush = SelectObject(memory_dc, GetStockObject(NULL_BRUSH));
                let border_pen = CreatePen(PS_SOLID, 3, COLORREF(0x00FF_FFFF));
                SelectObject(memory_dc, border_pen.into());
                let _ = RoundRect(
                    memory_dc,
                    dest_x - 1,
                    dest_y - 1,
                    dest_x + loupe_size + 1,
                    dest_y + loupe_size + 1,
                    38,
                    38,
                );
                let inner_pen = CreatePen(PS_SOLID, 1, COLORREF(0x00A6_B814));
                SelectObject(memory_dc, inner_pen.into());
                let _ = RoundRect(
                    memory_dc,
                    dest_x + 2,
                    dest_y + 2,
                    dest_x + loupe_size - 1,
                    dest_y + loupe_size - 1,
                    34,
                    34,
                );
                let _ = DeleteObject(border_pen.into());
                let _ = DeleteObject(inner_pen.into());
                SelectObject(memory_dc, old_brush);
                SelectObject(memory_dc, old_pen);
                let _ = DeleteObject(grid_pen.into());
                let _ = DeleteObject(cross_pen.into());
                // Badge pill di bawah loupe: swatch warna + HEX +
                // koordinat ringkas (RC9 5.2).
                let pixel_index =
                    (local_y as usize * background.width as usize + local_x as usize) * 4;
                let (red, green, blue) = if pixel_index + 2 < background.rgba.len() {
                    (
                        background.rgba[pixel_index],
                        background.rgba[pixel_index + 1],
                        background.rgba[pixel_index + 2],
                    )
                } else {
                    (0, 0, 0)
                };
                let info_text = format!(
                    "#{:02X}{:02X}{:02X}  \u{2022}  X {}  Y {}",
                    red, green, blue, current.0, current.1
                );
                SelectObject(memory_dc, small_font.into());
                let wide: Vec<u16> = info_text.encode_utf16().collect();
                let mut extent = SIZE::default();
                let _ = GetTextExtentPoint32W(memory_dc, &wide, &mut extent);
                let strip = RECT {
                    left: dest_x,
                    top: dest_y + loupe_size + 6,
                    right: dest_x + loupe_size.max(extent.cx + 40),
                    bottom: dest_y + loupe_size + 6 + extent.cy + 12,
                };
                overlay_pill(
                    memory_dc,
                    strip,
                    strip.bottom - strip.top,
                    COLORREF(0x0027_1811),
                    COLORREF(0x00A6_B814),
                );
                // Swatch warna piksel tengah di dalam badge.
                let swatch = RECT {
                    left: strip.left + 10,
                    top: strip.top + 6,
                    right: strip.left + 24,
                    bottom: strip.bottom - 6,
                };
                overlay_pill(
                    memory_dc,
                    swatch,
                    8,
                    COLORREF((blue as u32) << 16 | (green as u32) << 8 | red as u32),
                    COLORREF(0x00FF_FFFF),
                );
                let _ = SetTextColor(memory_dc, COLORREF(0x00FF_FFFF));
                let _ = TextOutW(memory_dc, strip.left + 32, strip.top + 6, &wide);
            }
        }

        // Pegangan sudut elegan (RC9 5.2): sudut membulat putih
        // bertepi teal, tengah sisi lingkaran kecil.
        if adjusting && let Some(selection) = selection {
            for (index, handle) in overlay_handle_points(selection).iter().enumerate() {
                let hx = handle.0 - virtual_rect.x;
                let hy = handle.1 - virtual_rect.y;
                let corner = matches!(index, 0 | 2 | 4 | 6);
                let half = if corner { 6 } else { 5 };
                let handle_rect = RECT {
                    left: hx - half,
                    top: hy - half,
                    right: hx + half + 1,
                    bottom: hy + half + 1,
                };
                let brush = CreateSolidBrush(COLORREF(0x00FF_FFFF));
                let pen = CreatePen(PS_SOLID, 2, COLORREF(0x006E_760F));
                let old_brush = SelectObject(memory_dc, brush.into());
                let old_pen = SelectObject(memory_dc, pen.into());
                if corner {
                    let _ = RoundRect(
                        memory_dc,
                        handle_rect.left,
                        handle_rect.top,
                        handle_rect.right,
                        handle_rect.bottom,
                        6,
                        6,
                    );
                } else {
                    let _ = Ellipse(
                        memory_dc,
                        handle_rect.left,
                        handle_rect.top,
                        handle_rect.right,
                        handle_rect.bottom,
                    );
                }
                SelectObject(memory_dc, old_brush);
                SelectObject(memory_dc, old_pen);
                let _ = DeleteObject(brush.into());
                let _ = DeleteObject(pen.into());
            }
        }

        SelectObject(memory_dc, old_font);
        let _ = DeleteObject(font.into());
        let _ = DeleteObject(small_font.into());
        let _ = BitBlt(hdc, 0, 0, width, height, Some(memory_dc), 0, 0, SRCCOPY);
        SelectObject(memory_dc, old_bitmap);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory_dc);
    }
}

/// Editor window size clamped to the primary monitor work area so it
/// never opens wider/taller than a small laptop screen (1366x768,
/// taskbar included). Found by CI screenshot inspection at 1024x768.
fn editor_inner_size() -> [f32; 2] {
    let work = list_monitors()
        .ok()
        .and_then(|monitors| {
            monitors
                .iter()
                .find(|monitor| monitor.primary)
                .or_else(|| monitors.first())
                .map(|monitor| monitor.work_rect)
        })
        .unwrap_or(Rect::new(0, 0, 1280, 720));
    [
        (work.width as f32 - 32.0).clamp(760.0, 1180.0),
        (work.height as f32 - 72.0).clamp(520.0, 760.0),
    ]
}

/// Top-left position keeping the clamped editor fully on screen
/// (eframe otherwise centers the pre-clamp size and the right edge
/// can fall off a small screen, found by CI screenshot inspection).
fn editor_position() -> [f32; 2] {
    let work = list_monitors()
        .ok()
        .and_then(|monitors| {
            monitors
                .iter()
                .find(|monitor| monitor.primary)
                .or_else(|| monitors.first())
                .map(|monitor| monitor.work_rect)
        })
        .unwrap_or(Rect::new(0, 0, 1280, 720));
    let [width, height] = editor_inner_size();
    [
        work.x as f32 + ((work.width as f32 - width) / 2.0).max(0.0),
        work.y as f32 + ((work.height as f32 - height) / 2.0).max(0.0),
    ]
}

fn run_video_editor(
    argument: Option<PathBuf>,
    from_review: bool,
    saved: bool,
) -> Result<(), String> {
    let Some(path) = argument else {
        return Err(tr(
            "Editor video membutuhkan file MP4. Buka dari Recent Captures.",
            "The video editor needs an MP4 file. Open it from Recent Captures.",
        )
        .to_string());
    };
    let app = crate::editor_video::windows_ui::VideoEditorApp::new(path, from_review, saved)?;
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size(editor_inner_size())
            .with_position(editor_position())
            // RC9 1.2: langsung maximized, restore/resize bebas.
            .with_maximized(true)
            .with_min_inner_size([820.0, 560.0])
            .with_maximize_button(true)
            .with_resizable(true),
        ..Default::default()
    };
    eframe::run_native(
        "Luke Capture Video Editor",
        options,
        Box::new(move |_cc| Ok(Box::new(app))),
    )
    .map_err(|error| {
        format!(
            "{}: {error}",
            tr(
                "Editor video OpenGL gagal dibuka",
                "Video editor OpenGL could not be opened"
            )
        )
    })
}

fn run_editor(argument: Option<PathBuf>) -> Result<(), String> {
    let mut cleanup = None;
    let mut media_path = None;
    let mut source_is_temp = false;
    if let Some(path) = argument {
        if path.extension().is_some_and(|ext| ext == "toml") {
            let handoff = Handoff::read(&path).map_err(|error| error.to_string())?;
            media_path = Some(handoff.media_path.clone());
            source_is_temp = handoff.temporary;
            cleanup = Some(HandoffCleanup::new(path, &handoff));
        } else {
            media_path = Some(path);
        }
    }
    let media_path = match media_path {
        Some(path) => path,
        None => {
            let config = Config::load(&default_config_path()).unwrap_or_default();
            match open_image_dialog(&config) {
                Some(path) => path,
                None => return Ok(()),
            }
        }
    };
    // S142a: galat baca gambar menyebut path lengkap + "tidak
    // dapat dibaca" (bukan "ditulis"), mengikuti bahasa UI.
    let base = ImageBuffer::load(&media_path).map_err(|error| {
        format!(
            "{}: {}\n{error}",
            tr("Gambar tidak dapat dibaca", "Image could not be read"),
            media_path.display()
        )
    })?;
    let fallback_base = base.clone();
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size(editor_inner_size())
            .with_position(editor_position())
            // RC9 1.2: Editor langsung maximized agar Simpan/
            // Hapus Objek tidak terpotong di 1024x768/1366x768;
            // restore/resize tetap bebas, ukuran restore adalah
            // editor_inner_size() yang sudah di-clamp work area.
            .with_maximized(true)
            .with_min_inner_size([760.0, 520.0])
            .with_maximize_button(true)
            .with_resizable(true),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Luke Capture Editor",
        options,
        Box::new(move |_cc| {
            Ok(Box::new(
                crate::editor_image::windows_ui::ImageEditorApp::new(
                    base,
                    Some(media_path),
                    cleanup,
                    copy_image_to_clipboard,
                    source_is_temp,
                ),
            ))
        }),
    );
    if let Err(error) = result {
        // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
        let body = wide_null(tr(
            "Editor OpenGL tidak dapat dibuka di driver grafis ini. Screenshot mentah tetap aman.\n\nPilih Yes untuk menyalin screenshot ke clipboard, No untuk menutup.",
            "The OpenGL editor could not be opened on this graphics driver. The raw screenshot is still safe.\n\nChoose Yes to copy the screenshot to the clipboard, No to close.",
        ));
        let title = wide_null(tr(
            "Luke Capture - Pemulihan Editor",
            "Luke Capture - Editor Recovery",
        ));
        unsafe {
            let choice = MessageBoxW(
                None,
                PCWSTR(body.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_YESNO | MB_ICONWARNING,
            );
            if choice == IDYES {
                copy_image_to_clipboard(&fallback_base)?;
            }
        }
        return Err(format!(
            "{}: {error}",
            tr(
                "Editor OpenGL gagal dibuka",
                "Editor OpenGL could not be opened"
            )
        ));
    }
    Ok(())
}

/// Runs the encode-test request through the same MF pipeline as a real
/// recording and prints one report line per scenario. Exit status is the
/// contract CI checks; the printed report is for humans/log capture.
fn run_encode_test_cli(request: &crate::encode::EncodeTestRequest) -> Result<(), String> {
    let reports = crate::encode::windows::run_encode_test_request(request)?;
    for entry in &reports {
        let report = &entry.report;
        let validation = &report.validation;
        println!(
            "Encode test {} OK: {} ({} byte, {:.2} {}, {}x{}, audio={}, encoder={}, frame={}, drop={}, silence={}, hardware=[{}])",
            entry.scenario.name(),
            validation.path.display(),
            validation.file_bytes,
            validation.duration_seconds(),
            tr("detik", "seconds"),
            validation.video_width,
            validation.video_height,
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
            report.encoder_mode.name(),
            report.video_frames_written,
            report.dropped_duplicate_video_frames,
            report.silence_frames_written,
            report.hardware_encoders_found.join(", "),
        );
        crate::logging::log(&format!(
            "encode-test {} ok path={} bytes={} duration_hns={} encoder={}",
            entry.scenario.name(),
            validation.path.display(),
            validation.file_bytes,
            validation.duration_hns,
            report.encoder_mode.name(),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// RC5 shared helpers: UI prefs, lifecycle events, zoom markers, native
// dialogs (Save As / Open / folder), action dialog, countdown, pin window.
// ---------------------------------------------------------------------------

pub fn unix_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn ui_prefs_path() -> PathBuf {
    app_data_directory().join("ui-prefs.txt")
}

/// True when `config.toml` text carries `key = ...` at top level (before
/// any `[section]`). Distinguishes "user/config set this RC5 field" from
/// "serde default because the config predates the field".
fn config_has_top_level_key(text: &str, key: &str) -> bool {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            break;
        }
        if let Some((name, _)) = line.split_once('=')
            && name.trim() == key
        {
            return true;
        }
    }
    false
}

/// Merged preferences, `config.toml` first (RC5 primary source):
/// per mirrored field the config value wins when its key is present in
/// the file; otherwise the legacy `ui-prefs.txt` value wins over the
/// serde default, so an RC4 install keeps its ask-save/theme/update
/// choices. When a legacy file exists and the config file exists but
/// lacks RC5 keys, the merged values are written back into the config
/// once (migration); failures only log, never block the caller.
/// Raw top-level `key = value` text from config.toml (before any
/// `[section]`), for RC6 fields config.rs does not model yet.
fn config_top_level_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            break;
        }
        if let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            return Some(value.split('#').next().unwrap_or(value).trim());
        }
    }
    None
}

pub fn load_ui_prefs() -> UiPrefs {
    let legacy_text = std::fs::read_to_string(ui_prefs_path()).ok();
    let legacy = legacy_text
        .as_deref()
        .map(UiPrefs::parse)
        .unwrap_or_default();
    let config_path = default_config_path();
    let config_text = std::fs::read_to_string(&config_path).ok();
    let Some(config_text) = config_text else {
        // No config file yet: legacy prefs (or defaults) are the truth
        // until Settings/save creates the config and syncs both ways.
        return legacy;
    };
    // RC6 fields: config.toml wins when the key is present, otherwise
    // the ui-prefs.txt value (older install) wins over the default.
    let rc6_from_config = |key: &str| -> Option<bool> {
        config_top_level_value(&config_text, key).and_then(|value| match value.trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        })
    };
    let config = match toml_config_from_text(&config_text) {
        Some(config) => config,
        None => return legacy,
    };
    let mut prefs = UiPrefs::from_config(&config, legacy.hub_tray_toast_shown);
    prefs.close_to_tray = rc6_from_config("close_to_tray").unwrap_or(legacy.close_to_tray);
    prefs.auto_save_screenshot =
        rc6_from_config("auto_save_screenshots").unwrap_or(legacy.auto_save_screenshot);
    prefs.language = config_top_level_value(&config_text, "language")
        .map(|value| value.trim().trim_matches('"').to_string())
        .filter(|value| matches!(value.as_str(), "id" | "en"))
        .unwrap_or_else(|| legacy.language.clone());
    let mut migrated = false;
    if legacy_text.is_some() {
        if !config_has_top_level_key(&config_text, "always_ask_save_location") {
            prefs.ask_save_location = legacy.ask_save_location;
            migrated = true;
        }
        if !config_has_top_level_key(&config_text, "check_updates_auto") {
            prefs.auto_update_check = legacy.auto_update_check;
            migrated = true;
        }
        if !config_has_top_level_key(&config_text, "theme") {
            prefs.theme = legacy.theme.clone();
            migrated = true;
        }
        if !config_has_top_level_key(&config_text, "last_save_folder")
            && !legacy.last_save_dir.trim().is_empty()
        {
            prefs.last_save_dir = legacy.last_save_dir.clone();
            migrated = true;
        }
    }
    if migrated {
        let mut migrated_config = config;
        prefs.apply_to_config(&mut migrated_config);
        if let Err(error) = migrated_config.save(&config_path) {
            crate::logging::log(&format!("Migrasi preferensi ke config.toml gagal: {error}"));
        }
    }
    prefs
}

fn toml_config_from_text(text: &str) -> Option<Config> {
    // A broken config must not break prefs: fall back to legacy/default.
    match Config::parse(text) {
        Ok(config) => Some(config),
        Err(error) => {
            crate::logging::log(&format!(
                "config.toml tidak terbaca saat memuat preferensi: {error}"
            ));
            None
        }
    }
}

/// Saves preferences to BOTH stores: the legacy `ui-prefs.txt` (toast
/// flag + fallback) and the mirrored fields in `config.toml` (primary).
/// The config is reloaded first so unrelated fields (update channel,
/// hotkeys, recording) are preserved exactly.
pub fn save_ui_prefs(prefs: &UiPrefs) -> Result<(), String> {
    let path = ui_prefs_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(&path, prefs.serialize()).map_err(|error| error.to_string())?;
    let config_path = default_config_path();
    let mut config = Config::load(&config_path).unwrap_or_default();
    prefs.apply_to_config(&mut config);
    config.save(&config_path).map_err(|error| error.to_string())
}

/// Sets a named event if it exists (the owning process created it).
pub fn signal_named_event(name: PCWSTR) {
    // SAFETY: objek kernel bernama Local\ milik sesi pengguna; handle ditutup pada jalur yang sama, tanpa berbagi pointer.
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_ALL_ACCESS, false, name) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
    }
}

pub fn recording_active() -> bool {
    // SAFETY: objek kernel bernama Local\ milik sesi pengguna; handle ditutup pada jalur yang sama, tanpa berbagi pointer.
    unsafe {
        match OpenEventW(EVENT_ALL_ACCESS, false, w!("Local\\LukeCapture.RecordStop")) {
            Ok(event) => {
                let _ = CloseHandle(event);
                true
            }
            Err(_) => false,
        }
    }
}

/// Ctrl+Shift+R / tray Rekam: stop when recording, otherwise open the
/// Pre-Record screen in the Hub.
fn toggle_recording() {
    if recording_active() {
        spawn_mode("--record");
    } else {
        spawn_mode_args_list("--hub", &["--record"]);
    }
}

pub fn zoom_marker_path() -> PathBuf {
    std::env::temp_dir().join("luke-capture-zoom-markers.txt")
}

/// Appends one zoom marker (tray hotkey and toolbar button share this).
/// Errors are returned to the caller to log — never silently dropped.
pub fn append_zoom_marker() -> Result<(), String> {
    let mut point = POINT::default();
    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    unsafe {
        let _ = GetCursorPos(&mut point);
    }
    let marker = ZoomMarker {
        unix_ms: unix_ms_now(),
        x: point.x,
        y: point.y,
    };
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(zoom_marker_path())
        .map_err(|error| error.to_string())?;
    writeln!(file, "{}", marker.to_line()).map_err(|error| error.to_string())
}

pub fn read_zoom_markers() -> Vec<ZoomMarker> {
    std::fs::read_to_string(zoom_marker_path())
        .map(|text| {
            text.lines()
                .filter_map(ZoomMarker::parse_line)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

pub fn clear_zoom_markers() {
    if let Err(error) = std::fs::remove_file(zoom_marker_path())
        && error.kind() != std::io::ErrorKind::NotFound
    {
        crate::logging::log(&format!("File penanda zoom gagal dibersihkan: {error}"));
    }
}

/// DPI scale of the system (1.0 = 100%, 1.5 = 150%) for Win32 surfaces
/// that are laid out in logical pixels.
pub fn dpi_scale() -> f32 {
    // SAFETY: panggilan Win32 tanpa pointer.
    let dpi = unsafe { GetDpiForSystem() };
    (dpi as f32 / 96.0).clamp(1.0, 2.5)
}

/// RC10 M-4: skala DPI jendela tertentu (multi-monitor DPI
/// campuran), bukan DPI sistem global.
pub fn dpi_scale_for(hwnd: HWND) -> f32 {
    // SAFETY: hwnd milik pemanggil; panggilan baca saja.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        dpi_scale()
    } else {
        (dpi as f32 / 96.0).clamp(1.0, 2.5)
    }
}

pub fn scaled(value: i32, scale: f32) -> i32 {
    (value as f32 * scale).round() as i32
}

/// Segoe UI font at a point size; caller deletes it after the window dies.
///
/// # Safety
/// The returned `HFONT` is a raw GDI handle: the caller must delete it
/// exactly once with `DeleteObject` and must not use it afterwards.
/// SAFETY: pemanggil wajib DeleteObject HFONT hasil bila tidak
/// lagi dipakai; fungsi ini hanya membuat font GDI baru.
pub unsafe fn segoe_font(point_size: i32, weight: i32, scale: f32, monospace: bool) -> HFONT {
    let height = -((point_size as f32 * scale * 96.0 / 72.0).round() as i32);
    // SAFETY: CreateFontW with a static null-terminated face
    // name; the returned HFONT is owned by the caller.
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            if monospace {
                w!("Consolas")
            } else {
                w!("Segoe UI")
            },
        )
    }
}

pub fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

// --- Native file dialogs ---------------------------------------------------
// GetSaveFileNameW/GetOpenFileNameW live in comdlg32; the `windows` crate
// feature for them (Win32_UI_Controls) is not enabled in Cargo.toml, so the
// two functions and OPENFILENAMEW are declared directly. Layout is the
// documented x64 OPENFILENAMEW (152 bytes).

#[repr(C)]
struct OpenFileNameW {
    l_struct_size: u32,
    hwnd_owner: HWND,
    h_instance: HINSTANCE,
    lpstr_filter: PCWSTR,
    lpstr_custom_filter: PWSTR,
    n_max_cust_filter: u32,
    n_filter_index: u32,
    lpstr_file: PWSTR,
    n_max_file: u32,
    lpstr_file_title: PWSTR,
    n_max_file_title: u32,
    lpstr_initial_dir: PCWSTR,
    lpstr_title: PCWSTR,
    flags: u32,
    n_file_offset: u16,
    n_file_extension: u16,
    lpstr_def_ext: PCWSTR,
    l_cust_data: isize,
    lpfn_hook: *mut c_void,
    lp_template_name: PCWSTR,
    pv_reserved: *mut c_void,
    dw_reserved: u32,
    flags_ex: u32,
}

#[link(name = "comdlg32")]
// SAFETY: deklarasi FFI Win32; tanda tangan sesuai dokumentasi OS, pemanggil wajib memenuhi invariant tiap fungsi.
unsafe extern "system" {
    fn GetSaveFileNameW(ofn: *mut OpenFileNameW) -> i32;
    fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
    fn CommDlgExtendedError() -> u32;
}

const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
const OFN_HIDEREADONLY: u32 = 0x0000_0004;
const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
const OFN_EXPLORER: u32 = 0x0008_0000;

/// RC11: jendela pemilik dialog berkas = jendela aktif proses ini.
/// Akar dialog Save di belakang layar: `hwndOwner` dulu NULL dan
/// tidak ada `SetForegroundWindow`, jadi Windows bebas menaruh
/// dialog di belakang jendela lain (harus klik taskbar).
fn active_owner_hwnd() -> HWND {
    // SAFETY: panggilan baca Win32; handle hasil milik OS/proses
    // ini dan hanya dipakai sebagai owner dialog sinkron.
    unsafe {
        let active = GetActiveWindow();
        if !active.is_invalid() {
            return active;
        }
        let foreground = GetForegroundWindow();
        if !foreground.is_invalid() && window_process_id(foreground) == std::process::id() {
            return foreground;
        }
        let mut found = HWND::default();
        let _ = EnumWindows(
            Some(enum_owner_proc),
            LPARAM(&mut found as *mut HWND as isize),
        );
        found
    }
}

fn window_process_id(hwnd: HWND) -> u32 {
    let mut pid = 0_u32;
    // SAFETY: pointer pid lokal valid selama pemanggilan.
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

// SAFETY: callback EnumWindows; lparam menunjuk HWND lokal di
// active_owner_hwnd yang hidup selama EnumWindows sinkron.
unsafe extern "system" fn enum_owner_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lihat komentar fungsi; handle dari OS.
    unsafe {
        let slot = lparam.0 as *mut HWND;
        if slot.is_null() {
            return BOOL(0);
        }
        if IsWindowVisible(hwnd).as_bool()
            && GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| owner.is_invalid())
            && window_process_id(hwnd) == std::process::id()
        {
            *slot = hwnd;
            return BOOL(0);
        }
        BOOL(1)
    }
}

/// Bawa pemilik ke depan sebelum dialog modal dibuka, lalu
/// kembalikan handle-nya untuk `hwndOwner`.
fn foreground_owner() -> HWND {
    let owner = active_owner_hwnd();
    if !owner.is_invalid() {
        // SAFETY: owner jendela proses ini dari active_owner_hwnd.
        unsafe {
            let _ = BringWindowToTop(owner);
            let _ = SetForegroundWindow(owner);
        }
    }
    owner
}

fn file_dialog(
    save: bool,
    title: &str,
    initial_dir: &Path,
    default_name: &str,
    filter_label: &str,
    filter_pattern: &str,
    default_extension: &str,
) -> Option<PathBuf> {
    file_dialog_filters(
        save,
        title,
        initial_dir,
        default_name,
        &[(filter_label, filter_pattern)],
        1,
        default_extension,
    )
}

fn file_dialog_filters(
    save: bool,
    title: &str,
    initial_dir: &Path,
    default_name: &str,
    filters: &[(&str, &str)],
    filter_index: u32,
    default_extension: &str,
) -> Option<PathBuf> {
    debug_assert_eq!(std::mem::size_of::<OpenFileNameW>(), 152);
    let mut filter: Vec<u16> = Vec::new();
    for (label, pattern) in filters {
        filter.extend(label.encode_utf16());
        filter.push(0);
        filter.extend(pattern.encode_utf16());
        filter.push(0);
    }
    filter.push(0);
    let mut file_buffer = vec![0u16; 32_768];
    let name_wide: Vec<u16> = default_name.encode_utf16().collect();
    let copy_len = name_wide.len().min(file_buffer.len() - 1);
    file_buffer[..copy_len].copy_from_slice(&name_wide[..copy_len]);
    let initial_wide = wide_null(&initial_dir.display().to_string());
    let title_wide = wide_null(title);
    let extension_wide = wide_null(default_extension);
    let mut ofn = OpenFileNameW {
        l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        // RC11: owner aktif + foreground (bukan NULL) agar dialog
        // Save/Open tidak pernah muncul di belakang layar.
        hwnd_owner: foreground_owner(),
        h_instance: HINSTANCE::default(),
        lpstr_filter: PCWSTR(filter.as_ptr()),
        lpstr_custom_filter: PWSTR::null(),
        n_max_cust_filter: 0,
        n_filter_index: filter_index,
        lpstr_file: PWSTR(file_buffer.as_mut_ptr()),
        n_max_file: file_buffer.len() as u32,
        lpstr_file_title: PWSTR::null(),
        n_max_file_title: 0,
        lpstr_initial_dir: PCWSTR(initial_wide.as_ptr()),
        lpstr_title: PCWSTR(title_wide.as_ptr()),
        flags: OFN_EXPLORER
            | OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | OFN_HIDEREADONLY
            | if save {
                OFN_OVERWRITEPROMPT
            } else {
                OFN_FILEMUSTEXIST
            },
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: PCWSTR(extension_wide.as_ptr()),
        l_cust_data: 0,
        lpfn_hook: std::ptr::null_mut(),
        lp_template_name: PCWSTR::null(),
        pv_reserved: std::ptr::null_mut(),
        dw_reserved: 0,
        flags_ex: 0,
    };
    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    let accepted = unsafe {
        if save {
            GetSaveFileNameW(&mut ofn)
        } else {
            GetOpenFileNameW(&mut ofn)
        }
    };
    if accepted == 0 {
        // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
        let error = unsafe { CommDlgExtendedError() };
        if error != 0 {
            // 0 means the user pressed Cancel — not an error.
            crate::logging::log(&format!("Dialog file gagal (CommDlgExtendedError {error})"));
        }
        return None;
    }
    let path = wide_to_string(&file_buffer);
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

/// Native "Simpan Sebagai..." dialog. `None` = user cancelled (not an error).
/// Remembers the chosen folder as the last Save-As folder.
pub fn save_as_dialog(
    title: &str,
    initial_dir: &Path,
    default_name: &str,
    filter_label: &str,
    filter_pattern: &str,
    default_extension: &str,
) -> Option<PathBuf> {
    let chosen = file_dialog(
        true,
        title,
        initial_dir,
        default_name,
        filter_label,
        filter_pattern,
        default_extension,
    )?;
    if let Some(parent) = chosen.parent() {
        let mut prefs = load_ui_prefs();
        prefs.last_save_dir = parent.display().to_string();
        if let Err(error) = save_ui_prefs(&prefs) {
            crate::logging::log(&format!("Folder terakhir gagal diingat: {error}"));
        }
    }
    Some(chosen)
}

/// Image Save-As with three separate type choices (Gambar PNG / JPEG /
/// WebP). The chosen extension decides the encoded format.
pub fn save_as_image_dialog(
    title: &str,
    initial_dir: &Path,
    default_name: &str,
    default_extension: &str,
) -> Option<PathBuf> {
    let chosen = file_dialog_filters(
        true,
        title,
        initial_dir,
        default_name,
        super::image_save_filters(ui_language()),
        image_filter_index(default_extension),
        default_extension,
    )?;
    if let Some(parent) = chosen.parent() {
        let mut prefs = load_ui_prefs();
        prefs.last_save_dir = parent.display().to_string();
        if let Err(error) = save_ui_prefs(&prefs) {
            crate::logging::log(&format!("Folder terakhir gagal diingat: {error}"));
        }
    }
    Some(chosen)
}

/// Folder the next Save-As should start in: last chosen, else `fallback`.
pub fn last_save_dir_or(fallback: &Path) -> PathBuf {
    let prefs = load_ui_prefs();
    if prefs.last_save_dir.trim().is_empty() {
        fallback.to_path_buf()
    } else {
        PathBuf::from(prefs.last_save_dir)
    }
}

pub fn open_image_dialog(config: &Config) -> Option<PathBuf> {
    let initial = last_save_dir_or(&config.resolved_output_directory());
    file_dialog(
        false,
        tr("Buka Gambar", "Open Image"),
        &initial,
        "",
        tr(
            "Gambar (*.png;*.jpg;*.jpeg;*.webp)",
            "Images (*.png;*.jpg;*.jpeg;*.webp)",
        ),
        "*.png;*.jpg;*.jpeg;*.webp",
        "png",
    )
}

/// RC11 1.4: pemilih berkas video lama untuk Hub "Edit Video
/// (File)". Format = yang dapat dibuka Source Reader Media
/// Foundation (MP4/MOV/M4V/WMV/AVI).
pub fn open_video_dialog(config: &Config) -> Option<PathBuf> {
    let initial = last_save_dir_or(&config.resolved_output_directory());
    file_dialog(
        false,
        tr("Buka Video", "Open Video"),
        &initial,
        "",
        tr(
            "Video (*.mp4;*.mov;*.m4v;*.wmv;*.avi)",
            "Video (*.mp4;*.mov;*.m4v;*.wmv;*.avi)",
        ),
        "*.mp4;*.mov;*.m4v;*.wmv;*.avi",
        "mp4",
    )
}

/// Native folder picker for Settings "Pilih Folder...".
/// BROWSEINFOW/SHBrowseForFolderW need the Win32_UI_Shell_Common crate
/// feature (not enabled in Cargo.toml), so they are declared directly
/// against shell32, like the comdlg32 dialogs above.
#[repr(C)]
struct BrowseInfoW {
    hwnd_owner: HWND,
    pidl_root: *mut c_void,
    psz_display_name: PWSTR,
    lpsz_title: PCWSTR,
    ul_flags: u32,
    // SAFETY: deklarasi FFI Win32; tanda tangan sesuai dokumentasi OS, pemanggil wajib memenuhi invariant tiap fungsi.
    lpfn: Option<unsafe extern "system" fn(HWND, u32, LPARAM, LPARAM) -> i32>,
    l_param: LPARAM,
    i_image: i32,
}

#[link(name = "shell32")]
// SAFETY: pemanggilan Win32 dengan handle/argumen valid dari OS/pemanggil selama pemanggilan sinkron.
unsafe extern "system" {
    fn SHBrowseForFolderW(browse: *const BrowseInfoW) -> *mut c_void;
    fn SHGetPathFromIDListW(pidl: *const c_void, path: PWSTR) -> i32;
}

const BIF_RETURNONLYFSDIRS: u32 = 0x0001;
const BIF_EDITBOX: u32 = 0x0010;
const BIF_NEWDIALOGSTYLE: u32 = 0x0040;

/// `B10-N5`: `CoInitializeEx` yang berhasil wajib dipasangkan dengan
/// `CoUninitialize`. Dulu panggilan itu diabaikan, sehingga setiap
/// dialog folder menambah hitungan COM yang tidak pernah turun.
struct ComApartment {
    must_uninitialize: bool,
}

impl ComApartment {
    fn init() -> Self {
        // SAFETY: panggilan Win32 tanpa pointer keluar; nilai balik
        // HRESULT dibaca langsung.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        // SUCCEEDED mencakup S_OK (baru) dan S_FALSE (sudah aktif di
        // thread ini). Keduanya menambah satu referensi yang harus
        // dilepas. RPC_E_CHANGED_MODE tidak boleh dilepas.
        Self {
            must_uninitialize: hr.0 >= 0,
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.must_uninitialize {
            // SAFETY: hanya dilepas bila init di atas berhasil.
            unsafe { CoUninitialize() };
        }
    }
}

pub fn pick_folder_dialog(initial_dir: &Path) -> Option<PathBuf> {
    // SAFETY: COM/Media Foundation di thread ini; interface dimiliki lokal dan dilepas (Drop/Release) pada jalur yang sama, pointer buffer valid selama pemanggilan sinkron.
    let _com = ComApartment::init();
    unsafe {
        let mut display_name = vec![0u16; 260];
        let title = wide_null(tr(
            "Pilih folder hasil Luke Capture",
            "Choose the Luke Capture output folder",
        ));
        let browse = BrowseInfoW {
            hwnd_owner: foreground_owner(),
            pidl_root: std::ptr::null_mut(),
            psz_display_name: PWSTR(display_name.as_mut_ptr()),
            lpsz_title: PCWSTR(title.as_ptr()),
            ul_flags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
            lpfn: None,
            l_param: LPARAM(0),
            i_image: 0,
        };
        let pidl = SHBrowseForFolderW(&browse);
        if pidl.is_null() {
            return None;
        }
        let mut path_buffer = vec![0u16; 32_768];
        let ok = SHGetPathFromIDListW(pidl, PWSTR(path_buffer.as_mut_ptr()));
        CoTaskMemFree(Some(pidl as *const c_void));
        if ok == 0 {
            crate::logging::log("Folder pilihan tidak dapat dibaca jalurnya.");
            return None;
        }
        let path = wide_to_string(&path_buffer);
        let _ = initial_dir; // SHBrowse starts at Desktop; kept for API symmetry.
        if path.is_empty() {
            None
        } else {
            Some(PathBuf::from(path))
        }
    }
}

/// Moves a file, falling back to copy+delete across volumes.
pub fn move_file_with_fallback(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            std::fs::copy(from, to).map_err(|error| error.to_string())?;
            std::fs::remove_file(from).map_err(|error| error.to_string())
        }
    }
}

// --- Action dialog (Quick Action Bar + record result) ----------------------

/// Payload tombol Salin di action dialog (Quick Action Bar /
/// Review fallback). Klik Salin TIDAK menutup dialog: tombol
/// berubah hijau "✓ Tersalin!" 1,8 detik (master 3.3), lalu
/// kembali normal; pengguna lanjut Simpan/Edit/Menu Utama.
pub enum ActionCopy {
    Image(ImageBuffer),
    Text(String),
}

thread_local! {
    static ACTION_RESULT: RefCell<Option<usize>> = const { RefCell::new(None) };
    static ACTION_DARK: RefCell<bool> = const { RefCell::new(false) };
    /// (indeks tombol, payload, label normal) selama dialog terbuka.
    static ACTION_COPY: RefCell<Option<(usize, ActionCopy, String)>> =
        const { RefCell::new(None) };
    static ACTION_COPIED: RefCell<CopiedFeedback> =
        const { RefCell::new(CopiedFeedback::new()) };
    static ACTION_HOVER: RefCell<Option<usize>> = const { RefCell::new(None) };
}

/// DRAWITEMSTRUCT (Win32_UI_Controls tidak diaktifkan di
/// Cargo.toml; layout ABI terdokumentasi, sama seperti comdlg32
/// di editor). Hanya field yang dibaca yang diberi nama jelas.
#[repr(C)]
struct DrawItemStruct {
    ctl_type: u32,
    ctl_id: u32,
    _item_id: u32,
    _item_action: u32,
    item_state: u32,
    _hwnd_item: HWND,
    hdc: HDC,
    rc_item: RECT,
    _item_data: usize,
}

fn dialog_is_dark() -> bool {
    // Merged prefs: config.toml theme is primary; "system"
    // resolves against the live Windows preference, the same
    // answer the Hub gives (S0884).
    ThemeMode::parse(&load_ui_prefs().theme)
        .unwrap_or_default()
        .resolves_dark(system_prefers_dark())
}

/// Small native dialog with stacked full-width buttons (40 px logical,
/// Segoe UI 14, DPI-scaled). Returns the chosen button index, or `None`
/// for Esc/X. Used for the screenshot Quick Action Bar and the record
/// result dialog so both share one lifecycle surface.
pub fn action_dialog(title: &str, body: &str, buttons: &[&str]) -> Option<usize> {
    action_dialog_inner(title, body, buttons, None)
}

/// Seperti [`action_dialog`], tetapi tombol `copy_index` menyalin
/// payload ke clipboard tanpa menutup dialog dan menampilkan
/// umpan balik hijau "✓ Tersalin!" 1,8 detik + toast (master 3.3).
pub fn action_dialog_with_copy(
    title: &str,
    body: &str,
    buttons: &[&str],
    copy_index: usize,
    copy: ActionCopy,
) -> Option<usize> {
    let normal_label = buttons
        .get(copy_index)
        .copied()
        .unwrap_or_else(|| tr("Salin", "Copy"))
        .to_string();
    action_dialog_inner(title, body, buttons, Some((copy_index, copy, normal_label)))
}

fn action_dialog_inner(
    title: &str,
    body: &str,
    buttons: &[&str],
    copy: Option<(usize, ActionCopy, String)>,
) -> Option<usize> {
    ACTION_RESULT.with(|result| *result.borrow_mut() = None);
    ACTION_DARK.with(|dark| *dark.borrow_mut() = dialog_is_dark());
    ACTION_COPY.with(|slot| *slot.borrow_mut() = copy);
    ACTION_COPIED.with(|feedback| feedback.borrow_mut().clear());
    ACTION_HOVER.with(|hover| *hover.borrow_mut() = None);
    let scale = dpi_scale();
    let width = scaled(480, scale);
    let padding = scaled(24, scale);
    let button_height = scaled(40, scale);
    let gap = scaled(8, scale);
    // Estimate wrapped lines per explicit line (~52 chars at 14 pt in
    // the 432 px text column); underestimating clips the report text.
    let body_lines = body
        .lines()
        .map(|line| (line.chars().count() / 52 + 1) as i32)
        .sum::<i32>()
        .max(1);
    let heading_height = scaled(28, scale);
    let body_height = scaled(20, scale) * body_lines;
    let height = padding * 2
        + heading_height
        + gap
        + body_height
        + gap * 2
        + (button_height + gap) * buttons.len() as i32;
    let monitors = list_monitors().unwrap_or_default();
    let work = monitors
        .iter()
        .find(|monitor| monitor.primary)
        .or_else(|| monitors.first())
        .map(|monitor| monitor.work_rect)
        .unwrap_or(Rect::new(0, 0, 1280, 720));
    let x = work.x + (work.width as i32 - width) / 2;
    let y = work.y + (work.height as i32 - height) / 2;
    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("LukeCaptureActionDialog");
        let class = WNDCLASSW {
            lpfnWndProc: Some(action_dialog_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as *mut c_void),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&class);
        let title_wide = wide_null(title);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST,
            class_name,
            PCWSTR(title_wide.as_ptr()),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            return None;
        };
        // RC11 audit dialog: TOPMOST + foreground eksplisit.
        let _ = SetForegroundWindow(hwnd);
        let font = segoe_font(14, 400, scale, false);
        let heading_font = segoe_font(16, 600, scale, false);
        let mut cursor_y = padding;
        let heading_wide = wide_null(title);
        if let Ok(heading) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            PCWSTR(heading_wide.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            padding,
            cursor_y,
            width - padding * 2,
            heading_height,
            Some(hwnd),
            None,
            Some(instance.into()),
            None,
        ) {
            let _ = SendMessageW(
                heading,
                WM_SETFONT,
                Some(WPARAM(heading_font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
        cursor_y += heading_height + gap;
        let body_wide = wide_null(body);
        if let Ok(body_control) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            PCWSTR(body_wide.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            padding,
            cursor_y,
            width - padding * 2,
            body_height,
            Some(hwnd),
            None,
            Some(instance.into()),
            None,
        ) {
            let _ = SendMessageW(
                body_control,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
        cursor_y += body_height + gap * 2;
        let copy_index =
            ACTION_COPY.with(|slot| slot.borrow().as_ref().map(|(index, _, _)| *index));
        for (index, label) in buttons.iter().enumerate() {
            let label_wide = wide_null(label);
            // Tombol Salin owner-draw agar bisa hijau "✓ Tersalin!"
            // (BS_PUSHBUTTON bertema tidak bisa diwarnai); tombol
            // lain tetap pushbutton bertema Common Controls v6
            // (hover/pressed/focus bawaan Windows).
            let style = if copy_index == Some(index) {
                BS_OWNERDRAW as u32
            } else {
                BS_PUSHBUTTON as u32
            };
            if let Ok(button) = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("BUTTON"),
                PCWSTR(label_wide.as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(style),
                padding,
                cursor_y,
                width - padding * 2,
                button_height,
                Some(hwnd),
                Some(HMENU((100 + index) as *mut c_void)),
                Some(instance.into()),
                None,
            ) {
                let _ = SendMessageW(
                    button,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
                if index == 0 {
                    let _ = SetFocus(Some(button));
                }
            }
            cursor_y += button_height + gap;
        }
        let _ = SetForegroundWindow(hwnd);
        let mut message = MSG::default();
        loop {
            let result = GetMessageW(&mut message, None, 0, 0);
            if result.0 <= 0 {
                break;
            }
            if IsDialogMessageW(hwnd, &message).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = DeleteObject(font.into());
        let _ = DeleteObject(heading_font.into());
    }
    ACTION_COPY.with(|slot| *slot.borrow_mut() = None);
    ACTION_COPIED.with(|feedback| feedback.borrow_mut().clear());
    ACTION_HOVER.with(|hover| *hover.borrow_mut() = None);
    ACTION_RESULT.with(|result| *result.borrow())
}

// SAFETY: window proc dialog aksi; state ACTION_* thread_local di
// thread dialog, payload salin dimiliki state sampai dialog tutup.
unsafe extern "system" fn action_dialog_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Timer pemulihan label tombol Salin setelah "✓ Tersalin!".
    const COPIED_TIMER: usize = 77;
    // SAFETY: pemanggilan Win32/COM dengan handle milik proses ini; argumen pointer/string valid selama pemanggilan sinkron dan handle dibebaskan berpasangan pada jalur yang sama.
    unsafe {
        match message {
            WM_COMMAND => {
                let command = wparam.0 & 0xffff;
                if (100..200).contains(&command) {
                    let index = command - 100;
                    let is_copy = ACTION_COPY
                        .with(|slot| slot.borrow().as_ref().map(|(i, _, _)| *i))
                        == Some(index);
                    if is_copy {
                        // Salin tanpa menutup dialog (master 3.3):
                        // hijau "✓ Tersalin!" 1,8 detik + toast.
                        let result = ACTION_COPY.with(|slot| {
                            slot.borrow().as_ref().map(|(_, copy, _)| match copy {
                                ActionCopy::Image(image) => copy_image_to_clipboard(image),
                                ActionCopy::Text(text) => copy_text_to_clipboard(text),
                            })
                        });
                        match result {
                            Some(Ok(())) => {
                                ACTION_COPIED
                                    .with(|feedback| feedback.borrow_mut().trigger(unix_ms_now()));
                                let _ = SetTimer(
                                    Some(hwnd),
                                    COPIED_TIMER,
                                    super::COPIED_FEEDBACK_MS as u32,
                                    None,
                                );
                                toast(
                                    "Luke Capture",
                                    tr("✓ Tersalin ke clipboard.", "✓ Copied to clipboard."),
                                );
                            }
                            Some(Err(error)) => {
                                ACTION_COPIED.with(|feedback| feedback.borrow_mut().clear());
                                crate::logging::log(&format!("Salin gagal: {error}"));
                                toast(
                                    "Luke Capture",
                                    tr(
                                        "Gagal menyalin ke clipboard.",
                                        "Failed to copy to the clipboard.",
                                    ),
                                );
                            }
                            None => {}
                        }
                        if let Ok(button) = GetDlgItem(Some(hwnd), command as i32) {
                            let _ = InvalidateRect(Some(button), None, true);
                        }
                    } else {
                        ACTION_RESULT.with(|result| *result.borrow_mut() = Some(index));
                        let _ = DestroyWindow(hwnd);
                    }
                } else if command == 2 {
                    // IDCANCEL from Esc via IsDialogMessage.
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == COPIED_TIMER => {
                let _ = KillTimer(Some(hwnd), COPIED_TIMER);
                ACTION_COPIED.with(|feedback| feedback.borrow_mut().clear());
                if let Some(index) =
                    ACTION_COPY.with(|slot| slot.borrow().as_ref().map(|(i, _, _)| *i))
                    && let Ok(button) = GetDlgItem(Some(hwnd), (100 + index) as i32)
                {
                    let _ = InvalidateRect(Some(button), None, true);
                }
                LRESULT(0)
            }
            WM_DRAWITEM => {
                // Owner-draw hanya tombol Salin: 4-state penuh
                // (normal/hover/pressed/focus) + hijau tersalin.
                let item = &*(lparam.0 as *const DrawItemStruct);
                let index = item.ctl_id.saturating_sub(100) as usize;
                let dark = ACTION_DARK.with(|dark| *dark.borrow());
                let copied =
                    ACTION_COPIED.with(|feedback| feedback.borrow().is_active(unix_ms_now()));
                let hovered = ACTION_HOVER.with(|hover| *hover.borrow()) == Some(index);
                const ODS_SELECTED: u32 = 0x0001;
                const ODS_FOCUS: u32 = 0x0010;
                let pressed = item.item_state & ODS_SELECTED != 0;
                let focused = item.item_state & ODS_FOCUS != 0;
                // COLORREF format BGR.
                let (fill, text_color, border) = if copied {
                    (0x003D_8015, 0x00FF_FFFF, 0x003D_8015)
                } else if pressed {
                    if dark {
                        (0x003D_3630, 0x00F6_F4F3, 0x00A6_B814)
                    } else {
                        (0x00DE_D7D0, 0x0027_1811, 0x006E_760F)
                    }
                } else if hovered {
                    if dark {
                        (0x0017_1311, 0x00F6_F4F3, 0x00A6_B814)
                    } else {
                        (0x00F8_F6F5, 0x0027_1811, 0x006E_760F)
                    }
                } else if dark {
                    (0x0026_1F1B, 0x00F6_F4F3, 0x003D_3630)
                } else {
                    (0x00FF_FFFF, 0x0027_1811, 0x00DE_D7D0)
                };
                let brush = CreateSolidBrush(COLORREF(fill));
                let _ = FillRect(item.hdc, &item.rc_item, brush);
                let _ = DeleteObject(brush.into());
                let border_brush = CreateSolidBrush(COLORREF(border));
                let _ = FrameRect(item.hdc, &item.rc_item, border_brush);
                if focused {
                    // Ring focus keyboard 2 px di dalam tepi.
                    let inner = RECT {
                        left: item.rc_item.left + 2,
                        top: item.rc_item.top + 2,
                        right: item.rc_item.right - 2,
                        bottom: item.rc_item.bottom - 2,
                    };
                    let _ = FrameRect(item.hdc, &inner, border_brush);
                }
                let _ = DeleteObject(border_brush.into());
                let label = ACTION_COPIED.with(|feedback| {
                    let normal = ACTION_COPY.with(|slot| {
                        slot.borrow()
                            .as_ref()
                            .map(|(_, _, label)| label.clone())
                            .unwrap_or_else(|| tr("Salin", "Copy").to_string())
                    });
                    feedback
                        .borrow()
                        .label_lang(unix_ms_now(), &normal, ui_language())
                        .to_string()
                });
                let font = segoe_font(14, 600, dpi_scale(), false);
                let old_font = SelectObject(item.hdc, font.into());
                let _ = SetBkMode(item.hdc, TRANSPARENT);
                let _ = SetTextColor(item.hdc, COLORREF(text_color));
                let mut wide: Vec<u16> = label.encode_utf16().collect();
                let mut rect = item.rc_item;
                if pressed {
                    rect.top += 1;
                    rect.bottom += 1;
                }
                let _ = DrawTextW(
                    item.hdc,
                    &mut wide,
                    &mut rect,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
                SelectObject(item.hdc, old_font);
                let _ = DeleteObject(font.into());
                LRESULT(1)
            }
            WM_CTLCOLORSTATIC => {
                let dark = ACTION_DARK.with(|dark| *dark.borrow());
                let hdc = HDC(wparam.0 as *mut c_void);
                if dark {
                    let _ = SetTextColor(hdc, COLORREF(0x00F6_F4F3));
                    let _ = SetBkColor(hdc, COLORREF(0x0026_1F1B));
                    LRESULT(CreateSolidBrush(COLORREF(0x0026_1F1B)).0 as isize)
                } else {
                    let _ = SetTextColor(hdc, COLORREF(0x0027_1811));
                    let _ = SetBkColor(hdc, COLORREF(0x00FF_FFFF));
                    LRESULT(CreateSolidBrush(COLORREF(0x00FF_FFFF)).0 as isize)
                }
            }
            WM_SETCURSOR => {
                // Pointing hand over the action buttons only; catat
                // hover untuk owner-draw tombol Salin.
                let control = HWND(wparam.0 as *mut c_void);
                let id = GetDlgCtrlID(control);
                if (100..200).contains(&id) {
                    let index = (id - 100) as usize;
                    let changed = ACTION_HOVER.with(|hover| {
                        let mut hover = hover.borrow_mut();
                        let changed = *hover != Some(index);
                        *hover = Some(index);
                        changed
                    });
                    if changed
                        && let Some(copy_index) =
                            ACTION_COPY.with(|slot| slot.borrow().as_ref().map(|(i, _, _)| *i))
                        && let Ok(button) = GetDlgItem(Some(hwnd), (100 + copy_index) as i32)
                    {
                        let _ = InvalidateRect(Some(button), None, true);
                    }
                    let _ = SetCursor(Some(LoadCursorW(None, IDC_HAND).unwrap_or_default()));
                    return LRESULT(1);
                }
                DefWindowProcW(hwnd, message, wparam, lparam)
            }
            WM_MOUSEMOVE => {
                // Kursor di area dialog (bukan tombol): hover bersih.
                let had_hover = ACTION_HOVER.with(|hover| hover.borrow_mut().take().is_some());
                if had_hover
                    && let Some(copy_index) =
                        ACTION_COPY.with(|slot| slot.borrow().as_ref().map(|(i, _, _)| *i))
                    && let Ok(button) = GetDlgItem(Some(hwnd), (100 + copy_index) as i32)
                {
                    let _ = InvalidateRect(Some(button), None, true);
                }
                DefWindowProcW(hwnd, message, wparam, lparam)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

// --- Countdown overlay ------------------------------------------------------

thread_local! {
    static COUNTDOWN_STATE: RefCell<(u32, bool)> = const { RefCell::new((0, false)) };
}

/// Big-number countdown (5-4-3-2-1) with a Batal button and Esc. Capture,
/// encoder, and WASAPI are initialised by the record threads while this
/// runs. Returns false when the user cancels.
pub fn run_countdown(seconds: u32) -> bool {
    let sequence = super::countdown_sequence(seconds);
    if sequence.is_empty() {
        return true;
    }
    COUNTDOWN_STATE.with(|state| *state.borrow_mut() = (sequence[0], false));
    let scale = dpi_scale();
    let size = scaled(320, scale);
    let monitors = list_monitors().unwrap_or_default();
    let work = monitors
        .iter()
        .find(|monitor| monitor.primary)
        .or_else(|| monitors.first())
        .map(|monitor| monitor.work_rect)
        .unwrap_or(Rect::new(0, 0, 1280, 720));
    let x = work.x + (work.width as i32 - size) / 2;
    let y = work.y + (work.height as i32 - size) / 2;
    // SAFETY: GDI: handle dibuat dan dibebaskan berpasangan di jalur ini; pointer piksel/DIB valid selama pemanggilan sinkron dan ukuran buffer sesuai dimensi bitmap.
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("LukeCaptureCountdown");
        let class = WNDCLASSW {
            lpfnWndProc: Some(countdown_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(COLORREF(0x0017_1311)),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&class);
        let title_wide = wide_null(tr(
            "Luke Capture - Hitung Mundur",
            "Luke Capture - Countdown",
        ));
        let cancel_wide = wide_null(tr("Batal (Esc)", "Cancel (Esc)"));
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            PCWSTR(title_wide.as_ptr()),
            WS_POPUP | WS_VISIBLE,
            x,
            y,
            size,
            size,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            return true;
        };
        let radius = scaled(16, scale);
        let region = CreateRoundRectRgn(0, 0, size + 1, size + 1, radius, radius);
        let _ = SetWindowRgn(hwnd, Some(region), true);
        if crate::capture::supports_exclude_from_capture(
            crate::capture::windows::windows_build_number(),
        ) {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        }
        let font = segoe_font(14, 600, scale, false);
        let button_width = scaled(160, scale);
        let button_height = scaled(40, scale);
        if let Ok(button) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            PCWSTR(cancel_wide.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            (size - button_width) / 2,
            size - button_height - scaled(24, scale),
            button_width,
            button_height,
            Some(hwnd),
            // Child-window control ID 1, carried in the HMENU slot.
            Some(HMENU(std::ptr::dangling_mut::<c_void>())),
            Some(instance.into()),
            None,
        ) {
            let _ = SendMessageW(
                button,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let _ = SetTimer(Some(hwnd), 1, 50, None);
        let started = std::time::Instant::now();
        let total = std::time::Duration::from_secs(seconds.min(10) as u64);
        let mut message = MSG::default();
        loop {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            let cancelled = COUNTDOWN_STATE.with(|state| state.borrow().1);
            if cancelled {
                break;
            }
            let elapsed = started.elapsed();
            if elapsed >= total {
                break;
            }
            let remaining = (total - elapsed).as_secs() as u32 + 1;
            let shown = remaining.min(sequence[0]);
            let changed = COUNTDOWN_STATE.with(|state| {
                let mut state = state.borrow_mut();
                if state.0 != shown {
                    state.0 = shown;
                    true
                } else {
                    false
                }
            });
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        let _ = KillTimer(Some(hwnd), 1);
        let _ = DestroyWindow(hwnd);
        let _ = DeleteObject(font.into());
    }
    !COUNTDOWN_STATE.with(|state| state.borrow().1)
}

// SAFETY: window proc countdown; COUNTDOWN_STATE thread_local,
// hanya thread countdown yang mengaksesnya.
unsafe extern "system" fn countdown_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: pemanggilan Win32 dengan handle/argumen valid dari OS/pemanggil selama pemanggilan sinkron.
    unsafe {
        match message {
            WM_COMMAND if wparam.0 & 0xffff == 1 => {
                COUNTDOWN_STATE.with(|state| state.borrow_mut().1 = true);
                LRESULT(0)
            }
            WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
                COUNTDOWN_STATE.with(|state| state.borrow_mut().1 = true);
                LRESULT(0)
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut paint);
                let mut rect = RECT::default();
                let _ = GetClientRect(hwnd, &mut rect);
                let scale = dpi_scale();
                let (number, _) = COUNTDOWN_STATE.with(|state| *state.borrow());
                let big_font = segoe_font(96, 600, scale, false);
                let small_font = segoe_font(14, 400, scale, false);
                let _ = SetBkMode(hdc, TRANSPARENT);
                let old_font = SelectObject(hdc, big_font.into());
                let _ = SetTextColor(hdc, COLORREF(0x00F6_F4F3));
                let text = number.to_string();
                let wide: Vec<u16> = text.encode_utf16().collect();
                let mut extent = SIZE::default();
                let _ = GetTextExtentPoint32W(hdc, &wide, &mut extent);
                let _ = TextOutW(hdc, (rect.right - extent.cx) / 2, scaled(48, scale), &wide);
                SelectObject(hdc, small_font.into());
                let label: Vec<u16> = "Merekam dalam...".encode_utf16().collect();
                let mut label_extent = SIZE::default();
                let _ = GetTextExtentPoint32W(hdc, &label, &mut label_extent);
                let _ = SetTextColor(hdc, COLORREF(0x00E1_D5CB));
                let _ = TextOutW(
                    hdc,
                    (rect.right - label_extent.cx) / 2,
                    scaled(48, scale) + extent.cy + scaled(8, scale),
                    &label,
                );
                SelectObject(hdc, old_font);
                let _ = DeleteObject(big_font.into());
                let _ = DeleteObject(small_font.into());
                let _ = EndPaint(hwnd, &paint);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

// --- Pin (Sematkan) ----------------------------------------------------------

struct PinState {
    image: Option<ImageBuffer>,
    bgra: Vec<u8>,
    scale: f32,
    dragging: Option<(i32, i32)>,
    /// Umpan balik hijau "✓ Tersalin!" di atas gambar (master 3.3).
    copied: CopiedFeedback,
}

thread_local! {
    static PIN_STATE: RefCell<PinState> = const {
        RefCell::new(PinState {
            image: None,
            bgra: Vec::new(),
            scale: 1.0,
            dragging: None,
            copied: CopiedFeedback::new(),
        })
    };
}

/// Sematkan: always-on-top Win32 pin window. Scroll = zoom, drag = move,
/// right-click = Salin/Tutup, Esc = tutup. Without a path the native file
/// picker opens first; cancelling it is not an error.
fn run_pin(argument: Option<PathBuf>) -> Result<(), String> {
    let config = Config::load(&default_config_path()).unwrap_or_default();
    let Some(path) = argument.or_else(|| open_image_dialog(&config)) else {
        return Ok(());
    };
    let image = ImageBuffer::load(&path).map_err(|error| {
        format!(
            "{}: {}\n{error}",
            tr("Gambar tidak dapat dibaca", "Image could not be read"),
            path.display()
        )
    })?;
    let mut bgra = image.rgba.clone();
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    let monitors = list_monitors().unwrap_or_default();
    let work = monitors
        .iter()
        .find(|monitor| monitor.primary)
        .or_else(|| monitors.first())
        .map(|monitor| monitor.work_rect)
        .unwrap_or(Rect::new(0, 0, 1280, 720));
    let max_width = (work.width as f32 * 0.9) as i32;
    let max_height = (work.height as f32 * 0.9) as i32;
    let fit = (max_width as f32 / image.width as f32)
        .min(max_height as f32 / image.height as f32)
        .min(1.0);
    let width = ((image.width as f32 * fit) as i32).max(80);
    let height = ((image.height as f32 * fit) as i32).max(60);
    PIN_STATE.with(|state| {
        *state.borrow_mut() = PinState {
            image: Some(image),
            bgra,
            scale: fit,
            dragging: None,
            copied: CopiedFeedback::new(),
        }
    });
    // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|error| {
            format!(
                "{}: {error}",
                tr("Module handle tidak tersedia", "Module handle unavailable")
            )
        })?;
        let class_name = w!("LukeCapturePinWindow");
        let class = WNDCLASSW {
            lpfnWndProc: Some(pin_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_SIZEALL).unwrap_or_default(),
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as *mut c_void),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&class);
        let title = format!(
            "{} - {}",
            tr("Sematkan", "Pin"),
            path.file_name().unwrap_or_default().to_string_lossy()
        );
        let title_wide = wide_null(&title);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            PCWSTR(title_wide.as_ptr()),
            WS_POPUP | WS_VISIBLE | WS_BORDER,
            work.x + (work.width as i32 - width) / 2,
            work.y + (work.height as i32 - height) / 2,
            width,
            height,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|error| {
            format!(
                "{}: {error}",
                tr(
                    "Jendela sematkan gagal dibuat",
                    "Pin window could not be created"
                )
            )
        })?;
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let mut message = MSG::default();
        loop {
            let result = GetMessageW(&mut message, None, 0, 0);
            if result.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = DestroyWindow(hwnd);
    }
    PIN_STATE.with(|state| state.borrow_mut().image = None);
    // RC10: berkas pin temp dibersihkan sesudah jendela ditutup
    // (hanya pin-*.png di %TEMP%\LukeCapture, bukan berkas pengguna).
    let temp_dir = std::env::temp_dir().join("LukeCapture");
    if path.parent() == Some(temp_dir.as_path())
        && path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy().to_lowercase();
            name.starts_with("pin-") && name.ends_with(".png")
        })
    {
        let _ = std::fs::remove_file(&path);
    }
    Ok(())
}

// SAFETY: window proc pin; PIN_STATE thread_local di thread pin,
// buffer BGRA dimiliki state selama jendela hidup.
unsafe extern "system" fn pin_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: pemanggilan Win32 dengan handle/argumen valid dari OS/pemanggil selama pemanggilan sinkron.
    unsafe {
        match message {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut paint);
                let mut rect = RECT::default();
                let _ = GetClientRect(hwnd, &mut rect);
                PIN_STATE.with(|state| {
                    let state = state.borrow();
                    if let Some(image) = &state.image {
                        let mut info = BITMAPINFO::default();
                        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                        info.bmiHeader.biWidth = image.width as i32;
                        info.bmiHeader.biHeight = -(image.height as i32);
                        info.bmiHeader.biPlanes = 1;
                        info.bmiHeader.biBitCount = 32;
                        info.bmiHeader.biCompression = BI_RGB.0;
                        let _ = SetStretchBltMode(hdc, COLORONCOLOR);
                        let _ = StretchDIBits(
                            hdc,
                            0,
                            0,
                            rect.right,
                            rect.bottom,
                            0,
                            0,
                            image.width as i32,
                            image.height as i32,
                            Some(state.bgra.as_ptr() as *const c_void),
                            &info,
                            DIB_RGB_COLORS,
                            SRCCOPY,
                        );
                    }
                    // Banner hijau "✓ Tersalin!" 1,8 detik di atas
                    // gambar sematkan (master 3.3), selain toast.
                    if state.copied.is_active(unix_ms_now()) {
                        let scale = dpi_scale();
                        let banner_w = scaled(168, scale).min(rect.right.max(1));
                        let banner_h = scaled(40, scale);
                        let banner = RECT {
                            left: (rect.right - banner_w) / 2,
                            top: scaled(12, scale),
                            right: (rect.right + banner_w) / 2,
                            bottom: scaled(12, scale) + banner_h,
                        };
                        let brush = CreateSolidBrush(COLORREF(0x003D_8015));
                        let _ = FillRect(hdc, &banner, brush);
                        let _ = DeleteObject(brush.into());
                        let font = segoe_font(15, 600, scale, false);
                        let old_font = SelectObject(hdc, font.into());
                        let _ = SetBkMode(hdc, TRANSPARENT);
                        let _ = SetTextColor(hdc, COLORREF(0x00FF_FFFF));
                        let mut wide: Vec<u16> = super::COPIED_LABEL.encode_utf16().collect();
                        let mut text_rect = banner;
                        let _ = DrawTextW(
                            hdc,
                            &mut wide,
                            &mut text_rect,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                        SelectObject(hdc, old_font);
                        let _ = DeleteObject(font.into());
                    }
                });
                let _ = EndPaint(hwnd, &paint);
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xffff) as i16 as i32;
                let factor = if delta > 0 { 1.1 } else { 0.9 };
                let mut rect = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rect);
                let center_x = (rect.left + rect.right) / 2;
                let center_y = (rect.top + rect.bottom) / 2;
                let (width, height) = PIN_STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    state.scale = (state.scale * factor).clamp(0.05, 8.0);
                    match &state.image {
                        Some(image) => (
                            ((image.width as f32 * state.scale) as i32).max(40),
                            ((image.height as f32 * state.scale) as i32).max(30),
                        ),
                        None => (rect.right - rect.left, rect.bottom - rect.top),
                    }
                });
                let _ = MoveWindow(
                    hwnd,
                    center_x - width / 2,
                    center_y - height / 2,
                    width,
                    height,
                    true,
                );
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let mut cursor = POINT::default();
                let _ = GetCursorPos(&mut cursor);
                let mut rect = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rect);
                PIN_STATE.with(|state| {
                    state.borrow_mut().dragging = Some((cursor.x - rect.left, cursor.y - rect.top));
                });
                SetCapture(hwnd);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let dragging = PIN_STATE.with(|state| state.borrow().dragging);
                if let Some((offset_x, offset_y)) = dragging {
                    let mut cursor = POINT::default();
                    let _ = GetCursorPos(&mut cursor);
                    let mut rect = RECT::default();
                    let _ = GetWindowRect(hwnd, &mut rect);
                    let _ = MoveWindow(
                        hwnd,
                        cursor.x - offset_x,
                        cursor.y - offset_y,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        false,
                    );
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                PIN_STATE.with(|state| state.borrow_mut().dragging = None);
                let _ = ReleaseCapture();
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                if let Ok(menu) = CreatePopupMenu() {
                    let copy_label = wide_null(tr("Salin (Ctrl+C)", "Copy (Ctrl+C)"));
                    let close_label = wide_null(tr("Tutup", "Close"));
                    let _ = AppendMenuW(menu, MF_STRING, 1, PCWSTR(copy_label.as_ptr()));
                    let _ = AppendMenuW(menu, MF_STRING, 2, PCWSTR(close_label.as_ptr()));
                    let mut cursor = POINT::default();
                    let _ = GetCursorPos(&mut cursor);
                    let _ = SetForegroundWindow(hwnd);
                    let _ =
                        TrackPopupMenu(menu, TPM_RIGHTBUTTON, cursor.x, cursor.y, None, hwnd, None);
                    let _ = DestroyMenu(menu);
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                match wparam.0 & 0xffff {
                    1 => pin_copy(hwnd),
                    2 => {
                        let _ = DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == 78 => {
                let _ = KillTimer(Some(hwnd), 78);
                PIN_STATE.with(|state| state.borrow_mut().copied.clear());
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            // Ctrl+C menyalin gambar sematkan (selain klik kanan).
            WM_KEYDOWN if wparam.0 == 0x43 && GetKeyState(VK_CONTROL.0 as i32) < 0 => {
                pin_copy(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

/// Salin gambar sematkan + banner hijau "✓ Tersalin!" 1,8 detik
/// di jendela pin dan toast (master 3.3).
fn pin_copy(hwnd: HWND) {
    let copied = PIN_STATE.with(|state| state.borrow().image.as_ref().map(copy_image_to_clipboard));
    match copied {
        Some(Ok(())) => {
            PIN_STATE.with(|state| state.borrow_mut().copied.trigger(unix_ms_now()));
            // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
            unsafe {
                let _ = SetTimer(Some(hwnd), 78, super::COPIED_FEEDBACK_MS as u32, None);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            toast(
                "Luke Capture",
                tr("✓ Tersalin ke clipboard.", "✓ Copied to clipboard."),
            );
        }
        Some(Err(error)) => {
            PIN_STATE.with(|state| state.borrow_mut().copied.clear());
            crate::logging::log(&format!("Salin sematkan gagal: {error}"));
            toast(
                "Luke Capture",
                tr("Gagal menyalin gambar.", "Failed to copy the image."),
            );
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_window_proc_is_separate_from_tray() {
        // K3 regression: toast WM_DESTROY must never reach the tray proc
        // that PostQuitMessages the tray loop.
        assert_ne!(
            toast_window_proc as *const () as usize, tray_window_proc as *const () as usize,
            "toast dan tray wajib proc berbeda"
        );
    }

    #[test]
    fn overlay_handles_cover_corners_and_edges() {
        let rect = Rect::new(10, 20, 100, 60);
        let handles = overlay_handle_points(rect);
        assert_eq!(handles[0], (10, 20));
        assert_eq!(handles[4], (110, 80));
        assert_eq!(handles[1], (60, 20));
        assert_eq!(handles.len(), 8);
    }
}

#[cfg(test)]
mod rc12_mic_badge_tests {
    use super::*;

    #[test]
    fn badge_never_claims_on_before_live() {
        assert_eq!(
            MicBadgeState::from_source(false, AudioSourceState::Live),
            MicBadgeState::Off
        );
        assert_eq!(
            MicBadgeState::from_source(true, AudioSourceState::Opening),
            MicBadgeState::Opening,
            "not ON while the device is still opening"
        );
        assert_eq!(
            MicBadgeState::from_source(true, AudioSourceState::Live),
            MicBadgeState::Live
        );
        assert_eq!(
            MicBadgeState::from_source(true, AudioSourceState::Failed),
            MicBadgeState::Failed
        );
        assert_eq!(
            MicBadgeState::from_source(true, AudioSourceState::Fallback),
            MicBadgeState::Fallback
        );
        assert_eq!(
            MicBadgeState::from_source(false, AudioSourceState::Failed),
            MicBadgeState::Off,
            "user-disabled source stays OFF"
        );
        for state in [
            AudioSourceState::Opening,
            AudioSourceState::Live,
            AudioSourceState::Failed,
            AudioSourceState::Fallback,
        ] {
            assert_eq!(AudioSourceState::from_u32(state.to_u32()), state);
        }
        assert_eq!(AudioSourceState::from_u32(99), AudioSourceState::Opening);
    }

    #[test]
    fn level_controls_clamp_live_gains() {
        let controls = LevelControls::default();
        controls
            .system_gain_bits
            .store(4.0f32.to_bits(), Ordering::Relaxed);
        assert_eq!(controls.system_gain(), 1.5);
        controls
            .mic_gain_bits
            .store(9.0f32.to_bits(), Ordering::Relaxed);
        assert_eq!(controls.mic_gain(), 3.0);
        controls
            .mic_gain_bits
            .store((-1.0f32).to_bits(), Ordering::Relaxed);
        assert_eq!(controls.mic_gain(), 0.0);
    }

    fn relative_luminance(color: eframe::egui::Color32) -> f64 {
        let channel = |value: u8| {
            let value = value as f64 / 255.0;
            if value <= 0.03928 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
    }

    fn contrast(a: eframe::egui::Color32, b: eframe::egui::Color32) -> f64 {
        let (hi, lo) = {
            let (x, y) = (relative_luminance(a), relative_luminance(b));
            if x >= y { (x, y) } else { (y, x) }
        };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn palette_tokens_meet_wcag_targets() {
        use eframe::egui::Color32;
        for dark in [true, false] {
            let colors = palette(dark);
            // Component borders >= 3:1 against card and bg.
            assert!(
                contrast(colors.border, colors.card) >= 3.0,
                "dark={dark} border/card"
            );
            assert!(
                contrast(colors.border, colors.bg) >= 3.0,
                "dark={dark} border/bg"
            );
            // White primary-button text >= 4.5:1.
            assert!(
                contrast(Color32::WHITE, colors.primary) >= 4.5,
                "dark={dark} primary"
            );
            // Small status text >= 4.5:1 on card.
            assert!(contrast(colors.red, colors.card) >= 4.5, "dark={dark} red");
            assert!(
                contrast(colors.amber, colors.card) >= 4.5,
                "dark={dark} amber"
            );
            assert!(
                contrast(colors.green, colors.card) >= 4.5,
                "dark={dark} green"
            );
            assert!(
                contrast(colors.teal, colors.card) >= 4.5,
                "dark={dark} teal"
            );
            assert!(contrast(colors.text, colors.bg) >= 4.5, "dark={dark} text");
            assert!(
                contrast(colors.secondary, colors.bg) >= 4.5,
                "dark={dark} secondary"
            );
        }
    }
}

#[cfg(test)]
mod rc12_overlay_dpi_tests {
    use super::*;

    #[test]
    fn measured_segment_widths_drive_layout() {
        // A long label gets a wider segment than a short one;
        // no fixed width can clip it (S0251).
        assert!(overlay_segment_width(140, 1.0) > overlay_segment_width(40, 1.0));
        assert_eq!(overlay_segment_width(0, 1.0), scaled(72, 1.0));
        assert_eq!(overlay_segment_width(-5, 1.5), scaled(72, 1.5));
        for scale in [1.0f32, 1.25, 1.5, 2.0] {
            let widths = [
                overlay_segment_width(scaled(36, scale), scale),
                overlay_segment_width(scaled(58, scale), scale),
                overlay_segment_width(scaled(92, scale), scale),
                overlay_segment_width(scaled(76, scale), scale),
            ];
            let rects = overlay_segment_rects_from_widths(1920, scale, widths);
            assert_eq!(rects.len(), 4);
            let expected_total: i32 = widths.iter().sum();
            let actual_total = rects.last().unwrap().right - rects[0].left;
            assert_eq!(actual_total, expected_total, "scale {scale}");
            for pair in rects.windows(2) {
                assert_eq!(pair[0].right, pair[1].left, "scale {scale}");
            }
            for rect in &rects {
                assert_eq!(rect.bottom - rect.top, scaled(40, scale));
                assert_eq!(rect.top, scaled(16, scale));
            }
            let left_margin = rects[0].left;
            let right_margin = 1920 - rects.last().unwrap().right;
            assert!((left_margin - right_margin).abs() <= 1, "scale {scale}");
        }
    }

    #[test]
    fn narrow_screen_keeps_segments_ordered() {
        let widths = [120, 130, 160, 140];
        let rects = overlay_segment_rects_from_widths(600, 1.0, widths);
        for rect in &rects {
            assert!(rect.right > rect.left);
        }
        for pair in rects.windows(2) {
            assert_eq!(pair[0].right, pair[1].left);
        }
    }
}

#[cfg(test)]
mod rc12_delay_tests {
    use super::split_capture_delay;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn tanpa_flag_tidak_menunggu() {
        let raw = args(&["--fullscreen"]);
        let (seconds, rest) = split_capture_delay(&raw);
        assert_eq!(seconds, 0.0);
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0], "--fullscreen");
    }

    #[test]
    fn flag_dipotong_dari_daftar_argumen() {
        let raw = args(&["--delay", "3", "--overlay"]);
        let (seconds, rest) = split_capture_delay(&raw);
        assert_eq!(seconds, 3.0);
        assert_eq!(rest, ["--overlay".to_string()]);
    }

    #[test]
    fn nilai_rusak_menjadi_nol() {
        let raw = args(&["--delay", "tiga", "--overlay"]);
        let (seconds, rest) = split_capture_delay(&raw);
        assert_eq!(seconds, 0.0);
        assert_eq!(rest, ["--overlay".to_string()]);
    }

    #[test]
    fn nilai_besar_dibatasi_enam_puluh_detik() {
        let raw = args(&["--delay", "9999", "--fullscreen"]);
        assert_eq!(split_capture_delay(&raw).0, 60.0);
    }

    #[test]
    fn flag_tanpa_mode_sesudahnya_dibiarkan_utuh() {
        for raw in [args(&["--delay"]), args(&["--delay", "3"])] {
            let (seconds, rest) = split_capture_delay(&raw);
            assert_eq!(seconds, 0.0);
            assert_eq!(rest, raw.as_slice(), "argumen harus tidak berubah");
        }
    }
}
