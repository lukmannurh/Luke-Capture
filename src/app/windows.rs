use super::{
    HOTKEY_FULLSCREEN, HOTKEY_PRINT_SCREEN, HOTKEY_RECORD, HOTKEY_REGION, HOTKEY_ZOOM, HOTKEYS,
    UiPrefs, ZoomMarker,
};
use crate::capture::windows::capture_with_fallback;
use crate::config::{Config, ThemeMode, UpdateChannel, app_data_directory, default_config_path};
use crate::geometry::Rect;
use crate::handoff::{Handoff, HandoffCleanup, HandoffKind, temp_handoff_path};
use crate::image_buffer::ImageBuffer;
use crate::paths::unique_output_path;
use crate::utils::timestamp_stem;
use std::cell::RefCell;
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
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
            )
        ) {
            show_error_box(
                "Luke Capture gagal",
                &format!(
                    "{error}\n\nDetail dicatat di %APPDATA%\\LukeCapture\\logs\\luke-capture.log"
                ),
            );
        }
    }
    result
}

fn show_error_box(title: &str, message: &str) {
    let title_wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
    let message_wide: Vec<u16> = message.encode_utf16().chain([0]).collect();
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(message_wide.as_ptr()),
            PCWSTR(title_wide.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn run_inner(args: &[String]) -> Result<(), String> {
    // Encode-test dispatch (RC5 contract, relied on by CI):
    //   --encode-test <path.mp4>            both scenarios, derived paths
    //   --encode-test-video-only <path>     video-only scenario
    //   --encode-test-video-audio <path>    video+audio scenario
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
        Some("--toast") => {
            // Detached toast so a closing Hub process can still notify.
            toast(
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
                .ok_or_else(|| "Monitor tidak ditemukan".to_string())?;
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
                .ok_or_else(|| "Jendela tidak ditemukan".to_string())?;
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
                Ok(())
            }
        },
        Some("--video-editor") => run_video_editor(args.get(1).map(PathBuf::from)),
        Some("--list-monitors") => {
            for monitor in list_monitors()? {
                println!("{monitor:?}");
            }
            Ok(())
        }
        Some("--list-windows") => {
            for window in list_windows()? {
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
        Some(other) => Err(format!("Mode tidak dikenal: {other}")),
    }
}

fn set_dpi_awareness() {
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
        let handle = unsafe {
            CreateMutexW(None, false, w!("Local\\LukeCapture.Tray.SingleInstance"))
                .map_err(|error| format!("Single-instance guard gagal dibuat: {error}"))?
        };
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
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
    unsafe {
        let ok = EnumDisplayMonitors(
            None,
            None,
            Some(monitor_enum_proc),
            LPARAM(&mut monitors as *mut Vec<MonitorInfo> as isize),
        );
        if !ok.as_bool() {
            return Err("Enumerasi monitor gagal.".to_string());
        }
    }
    Ok(monitors)
}

unsafe extern "system" fn monitor_enum_proc(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let monitors = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) };
    if ok.as_bool() {
        let mut dpi_x = 96;
        let mut dpi_y = 96;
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
    unsafe {
        EnumWindows(
            Some(window_enum_proc),
            LPARAM(&mut windows as *mut Vec<WindowInfo> as isize),
        )
        .map_err(|error| format!("Enumerasi jendela gagal: {error}"))?;
    }
    Ok(windows)
}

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
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if width <= 0 || height <= 0 {
            return Err("Ukuran virtual screen tidak valid.".to_string());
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
    red: eframe::egui::Color32,
    green: eframe::egui::Color32,
}

fn palette(dark: bool) -> Palette {
    use eframe::egui::Color32;
    if dark {
        Palette {
            bg: Color32::from_rgb(0x11, 0x13, 0x17),
            card: Color32::from_rgb(0x1B, 0x1F, 0x26),
            border: Color32::from_rgb(0x30, 0x36, 0x3D),
            text: Color32::from_rgb(0xF3, 0xF4, 0xF6),
            secondary: Color32::from_rgb(0xCB, 0xD5, 0xE1),
            teal: Color32::from_rgb(0x14, 0xB8, 0xA6),
            red: Color32::from_rgb(0xDC, 0x26, 0x26),
            green: Color32::from_rgb(0x22, 0xC5, 0x5E),
        }
    } else {
        Palette {
            bg: Color32::from_rgb(0xF5, 0xF6, 0xF8),
            card: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            border: Color32::from_rgb(0xD0, 0xD7, 0xDE),
            text: Color32::from_rgb(0x11, 0x18, 0x27),
            secondary: Color32::from_rgb(0x37, 0x41, 0x51),
            teal: Color32::from_rgb(0x0F, 0x76, 0x6E),
            red: Color32::from_rgb(0xDC, 0x26, 0x26),
            green: Color32::from_rgb(0x16, 0x65, 0x2D),
        }
    }
}

/// Applies the RC5 type scale (title 19, body/button 14, primary 15
/// semibold, caption 12 minimum — nothing below 12) and palette.
/// Segoe UI is the Windows system sans egui picks up via `system_fonts`.
fn apply_design(ctx: &eframe::egui::Context, dark: bool) {
    use eframe::egui::{Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Visuals};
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
    visuals.selection.bg_fill = colors.teal;
    visuals.widgets.noninteractive.bg_fill = colors.card;
    visuals.widgets.noninteractive.weak_bg_fill = colors.card;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, colors.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, colors.text);
    visuals.widgets.inactive.bg_fill = colors.card;
    visuals.widgets.inactive.weak_bg_fill = colors.card;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, colors.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, colors.text);
    visuals.widgets.hovered.bg_fill = colors.bg;
    visuals.widgets.hovered.weak_bg_fill = colors.bg;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, colors.teal);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, colors.text);
    visuals.widgets.active.bg_fill = colors.teal;
    visuals.widgets.active.weak_bg_fill = colors.teal;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, colors.teal);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = CornerRadius::same(7);
    }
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
    });
}

static HUB_QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);
static HUB_SHOW_REQUESTED: AtomicBool = AtomicBool::new(false);

struct HubApp {
    view: HubView,
    config: Config,
    prefs: UiPrefs,
    status: String,
    recent: Vec<PathBuf>,
    intentional_close: bool,
    system_dark: Option<bool>,
    applied_dark: Option<bool>,
    record_area_mode: String,
    record_window_index: usize,
    record_windows: Vec<WindowInfo>,
    ask_save_record: bool,
    countdown_ui: u32,
    level_stop: Option<Arc<AtomicBool>>,
    mic_level: Arc<AtomicU32>,
    system_level: Arc<AtomicU32>,
    /// Shared with the updater thread; polled every repaint (500 ms).
    update_status: Arc<std::sync::Mutex<String>>,
    update_busy: Arc<AtomicBool>,
    /// Set after a verified update was applied: Hub must exit so the
    /// helper can replace the exe / run setup.
    update_exit: Arc<AtomicBool>,
}

/// Runs an update check on a background thread (never blocks the UI).
/// `apply=false` is the automatic check on Hub open: report only.
/// `apply=true` is the manual "Cek Pembaruan" button: check, then
/// download+verify+apply via the updater, then ask the Hub to exit.
fn spawn_update_check(
    channel: UpdateChannel,
    apply: bool,
    status: Arc<std::sync::Mutex<String>>,
    busy: Arc<AtomicBool>,
    exit: Arc<AtomicBool>,
) {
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
        set_status("Memeriksa pembaruan...".to_string());
        match crate::updater::check_for_update(channel) {
            Ok(None) => set_status(format!(
                "Sudah versi terbaru ({}, kanal {}).",
                crate::updater::Version::current(),
                channel.as_str()
            )),
            Ok(Some(release)) if !apply => {
                set_status(format!(
                    "Pembaruan tersedia: {}. Tekan Cek Pembaruan untuk memasang.",
                    release.tag
                ));
                crate::logging::log(&format!("update available {}", release.tag));
            }
            Ok(Some(release)) => {
                set_status(format!(
                    "Mengunduh dan memverifikasi pembaruan {}...",
                    release.tag
                ));
                match crate::updater::download_and_apply(&release) {
                    Ok(kind) => {
                        crate::logging::log(&format!(
                            "update {} applied via {kind:?}; exiting",
                            release.tag
                        ));
                        set_status(format!(
                            "Pembaruan {} siap dipasang. Aplikasi akan ditutup dan dibuka lagi.",
                            release.tag
                        ));
                        exit.store(true, Ordering::Relaxed);
                    }
                    Err(error) => {
                        crate::logging::log(&format!("update apply failed: {error}"));
                        set_status(format!("Pembaruan gagal: {error}"));
                    }
                }
            }
            Err(error) => {
                crate::logging::log(&format!("update check failed: {error}"));
                // Automatic check stays quiet in the UI; manual shows why.
                if apply {
                    set_status(format!("Cek pembaruan gagal: {error}"));
                } else if let Ok(mut slot) = status.lock() {
                    slot.clear();
                }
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

    fn start_level_meter(&mut self) {
        if self.level_stop.is_some() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.level_stop = Some(stop.clone());
        let mic_level = self.mic_level.clone();
        let system_level = self.system_level.clone();
        std::thread::spawn(move || {
            let microphone = crate::audio::windows::WasapiCapture::microphone().ok();
            let system = crate::audio::windows::WasapiCapture::system_loopback().ok();
            let mut mic_peak = 0.0f32;
            let mut system_peak = 0.0f32;
            while !stop.load(Ordering::Relaxed) {
                if let Some(capture) = &microphone
                    && let Ok(samples) = capture.read_normalized()
                {
                    mic_peak = peak_of(&samples).max(mic_peak * 0.82);
                } else {
                    mic_peak *= 0.82;
                }
                if let Some(capture) = &system
                    && let Ok(samples) = capture.read_normalized()
                {
                    system_peak = peak_of(&samples).max(system_peak * 0.82);
                } else {
                    system_peak *= 0.82;
                }
                mic_level.store(mic_peak.to_bits(), Ordering::Relaxed);
                system_level.store(system_peak.to_bits(), Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
        });
    }

    fn stop_level_meter(&mut self) {
        if let Some(stop) = self.level_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
    }

    /// Manual "Cek Pembaruan": persist settings first (channel/toggle),
    /// then check + download/apply on a thread; exit is polled in ui().
    fn check_updates_now(&mut self) {
        self.save_all();
        spawn_update_check(
            self.config.update_channel,
            true,
            self.update_status.clone(),
            self.update_busy.clone(),
            self.update_exit.clone(),
        );
    }

    fn update_status_text(&self) -> String {
        self.update_status
            .lock()
            .map(|slot| slot.clone())
            .unwrap_or_default()
    }

    fn save_all(&mut self) {
        self.config.recording.countdown_seconds = self.countdown_ui;
        // A capture/record process may have recorded a newer Save-As
        // folder while this Hub was open; never revert it from memory.
        let fresh = load_ui_prefs();
        if !fresh.last_save_dir.trim().is_empty() {
            self.prefs.last_save_dir = fresh.last_save_dir;
        }
        // Mirrored prefs land in config.toml (primary) and ui-prefs.txt.
        self.prefs.apply_to_config(&mut self.config);
        let config_result = self.config.save(&default_config_path());
        let prefs_result = save_ui_prefs(&self.prefs);
        self.status = match (config_result, prefs_result) {
            (Ok(()), Ok(())) => "Pengaturan tersimpan.".to_string(),
            (Err(error), _) => format!("Gagal menyimpan: {error}"),
            (_, Err(error)) => format!("Gagal menyimpan preferensi: {error}"),
        };
    }
}

fn peak_of(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
        .clamp(0.0, 1.0)
}

fn badge(ui: &mut eframe::egui::Ui, dark: bool, active: bool) {
    let colors = palette(dark);
    let (label, color) = if active {
        ("AKTIF", colors.green)
    } else {
        ("MATI", colors.red)
    };
    eframe::egui::Frame::group(ui.style())
        .fill(colors.card)
        .stroke(eframe::egui::Stroke::new(1.0, color))
        .show(ui, |ui| {
            ui.label(
                eframe::egui::RichText::new(label)
                    .size(12.0)
                    .strong()
                    .color(color),
            );
        });
}

fn primary_button(
    ui: &mut eframe::egui::Ui,
    dark: bool,
    label: &str,
    tooltip: &str,
) -> eframe::egui::Response {
    let colors = palette(dark);
    ui.add_sized(
        eframe::egui::vec2(ui.available_width(), 40.0),
        eframe::egui::Button::new(
            eframe::egui::RichText::new(label)
                .size(15.0)
                .strong()
                .color(eframe::egui::Color32::WHITE),
        )
        .fill(colors.teal),
    )
    .on_hover_text(tooltip)
}

fn secondary_button(
    ui: &mut eframe::egui::Ui,
    label: &str,
    tooltip: &str,
) -> eframe::egui::Response {
    ui.add_sized(
        eframe::egui::vec2(ui.available_width(), 40.0),
        eframe::egui::Button::new(eframe::egui::RichText::new(label).size(14.0)),
    )
    .on_hover_text(tooltip)
}

impl eframe::App for HubApp {
    fn ui(&mut self, root_ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        let ctx_owned = root_ui.ctx().clone();
        let ctx = &ctx_owned;
        // Poll lifecycle flags (tray Quit / Show Hub) without busy repaint.
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
        if self.system_dark.is_none() {
            self.system_dark = Some(root_ui.visuals().dark_mode);
        }
        let dark = ThemeMode::parse(&self.prefs.theme)
            .unwrap_or_default()
            .resolves_dark(self.system_dark.unwrap_or(false));
        if self.applied_dark != Some(dark) {
            apply_design(ctx, dark);
            self.applied_dark = Some(dark);
        }
        if HUB_QUIT_REQUESTED.load(Ordering::Relaxed) {
            self.intentional_close = true;
            self.stop_level_meter();
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
        }
        if self.update_exit.load(Ordering::Relaxed) {
            // Verified update helper is waiting: close Hub + tray so the
            // exe can be replaced, then the helper reopens the app.
            self.quit_all(ctx);
        }
        if HUB_SHOW_REQUESTED.swap(false, Ordering::Relaxed) {
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Focus);
        }
        let close_requested = ctx.input(|input| input.viewport().close_requested());
        if close_requested && !self.intentional_close {
            // X on the Hub: the tray process keeps running. Tell the user
            // once, from a detached process so the toast survives us.
            self.stop_level_meter();
            if !self.prefs.hub_tray_toast_shown {
                self.prefs.hub_tray_toast_shown = true;
                if let Err(error) = save_ui_prefs(&self.prefs) {
                    crate::logging::log(&format!("Preferensi toast tray gagal disimpan: {error}"));
                }
                spawn_mode_args_list(
                    "--toast",
                    &["Luke Capture", "Luke Capture tetap aktif di system tray"],
                );
            }
        }
        let colors = palette(dark);
        eframe::egui::CentralPanel::default().show(root_ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    eframe::egui::RichText::new("Luke Capture")
                        .size(19.0)
                        .strong()
                        .color(colors.text),
                );
                ui.label(
                    eframe::egui::RichText::new("Screenshot, rekam layar, dan editor ringan.")
                        .size(14.0)
                        .color(colors.secondary),
                );
            });
            ui.separator();
            match self.view {
                HubView::Main => {
                    if primary_button(ui, dark, "Ambil Area", "Pilih area layar (Ctrl+Shift+S)")
                        .clicked()
                    {
                        self.launch(ctx, "--overlay", &[]);
                    }
                    if secondary_button(ui, "Layar Penuh", "Ambil seluruh layar (Ctrl+Shift+F)")
                        .clicked()
                    {
                        self.launch(ctx, "--fullscreen", &[]);
                    }
                    if secondary_button(ui, "Rekam Layar", "Atur dan mulai rekaman (Ctrl+Shift+R)")
                        .clicked()
                    {
                        self.record_windows = list_windows().unwrap_or_default();
                        self.view = HubView::Record;
                        self.start_level_meter();
                    }
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 24.0) / 4.0;
                        if ui
                            .add_sized(
                                eframe::egui::vec2(width, 36.0),
                                eframe::egui::Button::new("Buka Editor"),
                            )
                            .on_hover_text("Buka gambar di editor")
                            .clicked()
                            && let Some(path) = open_image_dialog(&self.config)
                        {
                            let path = path.display().to_string();
                            self.launch(ctx, "--editor", &[&path]);
                        }
                        if ui
                            .add_sized(
                                eframe::egui::vec2(width, 36.0),
                                eframe::egui::Button::new("Sematkan"),
                            )
                            .on_hover_text("Sematkan gambar selalu di atas jendela lain")
                            .clicked()
                            && let Some(path) = open_image_dialog(&self.config)
                        {
                            let path = path.display().to_string();
                            self.launch(ctx, "--pin", &[&path]);
                        }
                        if ui
                            .add_sized(
                                eframe::egui::vec2(width, 36.0),
                                eframe::egui::Button::new("Folder Hasil"),
                            )
                            .on_hover_text("Buka folder hasil capture")
                            .clicked()
                        {
                            open_captures_folder();
                        }
                        if ui
                            .add_sized(
                                eframe::egui::vec2(width, 36.0),
                                eframe::egui::Button::new("Pengaturan"),
                            )
                            .on_hover_text("Folder, tema, dan perilaku simpan")
                            .clicked()
                        {
                            self.view = HubView::Settings;
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            eframe::egui::RichText::new("Riwayat Terbaru")
                                .size(15.0)
                                .strong()
                                .color(colors.text),
                        );
                        if ui
                            .small_button("Muat ulang")
                            .on_hover_text("Perbarui daftar file terbaru")
                            .clicked()
                        {
                            self.recent = recent_captures();
                        }
                    });
                    if self.recent.is_empty() {
                        eframe::egui::Frame::group(ui.style())
                            .fill(colors.card)
                            .stroke(eframe::egui::Stroke::new(1.0, colors.border))
                            .show(ui, |ui| {
                                ui.label(
                                    eframe::egui::RichText::new(
                                        "Belum ada hasil. Ambil screenshot atau rekam layar untuk mulai.",
                                    )
                                    .size(14.0)
                                    .color(colors.secondary),
                                );
                            });
                    } else {
                        let recent = self.recent.clone();
                        for path in recent.iter().take(5) {
                            let name = path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string();
                            let is_video = path
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"));
                            eframe::egui::Frame::group(ui.style())
                                .fill(colors.card)
                                .stroke(eframe::egui::Stroke::new(1.0, colors.border))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            eframe::egui::RichText::new(&name)
                                                .size(14.0)
                                                .color(colors.text),
                                        );
                                        if ui
                                            .add_sized(
                                                eframe::egui::vec2(72.0, 36.0),
                                                eframe::egui::Button::new("Buka"),
                                            )
                                            .on_hover_text(if is_video {
                                                "Buka di editor video"
                                            } else {
                                                "Buka di editor gambar"
                                            })
                                            .clicked()
                                        {
                                            let mode = if is_video {
                                                "--video-editor"
                                            } else {
                                                "--editor"
                                            };
                                            spawn_mode_args(mode, &path.display().to_string());
                                        }
                                        if !is_video
                                            && ui
                                                .add_sized(
                                                    eframe::egui::vec2(72.0, 36.0),
                                                    eframe::egui::Button::new("Salin"),
                                                )
                                                .on_hover_text("Salin gambar ke clipboard")
                                                .clicked()
                                        {
                                            self.status = match ImageBuffer::load(path)
                                                .map_err(|error| error.to_string())
                                                .and_then(|image| {
                                                    copy_image_to_clipboard(&image)
                                                }) {
                                                Ok(()) => {
                                                    format!("{name} disalin ke clipboard.")
                                                }
                                                Err(error) => {
                                                    format!("Gagal menyalin: {error}")
                                                }
                                            };
                                        }
                                        if !is_video
                                            && ui
                                                .add_sized(
                                                    eframe::egui::vec2(96.0, 36.0),
                                                    eframe::egui::Button::new("Sematkan"),
                                                )
                                                .on_hover_text(
                                                    "Sematkan selalu di atas (scroll zoom, seret untuk pindah)",
                                                )
                                                .clicked()
                                        {
                                            spawn_mode_args(
                                                "--pin",
                                                &path.display().to_string(),
                                            );
                                        }
                                    });
                                });
                        }
                    }
                    if !self.status.is_empty() {
                        ui.label(
                            eframe::egui::RichText::new(&self.status)
                                .size(12.0)
                                .color(colors.secondary),
                        );
                    }
                    ui.label(
                        eframe::egui::RichText::new(
                            "Menutup jendela ini menyembunyikan Hub. Aplikasi tetap berjalan di system tray.",
                        )
                        .size(12.0)
                        .color(colors.secondary),
                    );
                    if secondary_button(
                        ui,
                        if self.update_busy.load(Ordering::Relaxed) {
                            "Memeriksa Pembaruan..."
                        } else {
                            "Cek Pembaruan"
                        },
                        "Periksa versi baru; bila ada, unduh, verifikasi, dan pasang",
                    )
                    .clicked()
                    {
                        self.check_updates_now();
                    }
                    let update_status = self.update_status_text();
                    if !update_status.is_empty() {
                        ui.label(
                            eframe::egui::RichText::new(update_status)
                                .size(12.0)
                                .color(colors.secondary),
                        );
                    }
                    if ui
                        .add_sized(
                            eframe::egui::vec2(ui.available_width(), 36.0),
                            eframe::egui::Button::new(
                                eframe::egui::RichText::new("Keluar").color(colors.red),
                            ),
                        )
                        .on_hover_text("Tutup Luke Capture sepenuhnya, termasuk system tray")
                        .clicked()
                    {
                        self.quit_all(ctx);
                    }
                }
                HubView::Record => {
                    ui.label(
                        eframe::egui::RichText::new("Rekam Layar")
                            .size(19.0)
                            .strong()
                            .color(colors.text),
                    );
                    ui.label(
                        eframe::egui::RichText::new("Area rekaman")
                            .size(15.0)
                            .strong()
                            .color(colors.text),
                    );
                    ui.horizontal(|ui| {
                        ui.radio_value(
                            &mut self.record_area_mode,
                            "fullscreen".to_string(),
                            "Layar Penuh",
                        )
                        .on_hover_text("Rekam seluruh layar");
                        ui.radio_value(&mut self.record_area_mode, "area".to_string(), "Area")
                            .on_hover_text("Pilih area dengan overlay sebelum merekam");
                        ui.radio_value(
                            &mut self.record_area_mode,
                            "window".to_string(),
                            "Jendela",
                        )
                        .on_hover_text("Rekam satu jendela yang dipilih");
                    });
                    if self.record_area_mode == "window" {
                        if self.record_windows.is_empty() {
                            ui.label(
                                eframe::egui::RichText::new(
                                    "Tidak ada jendela yang dapat dipilih.",
                                )
                                .size(14.0)
                                .color(colors.secondary),
                            );
                        } else {
                            let titles: Vec<String> = self
                                .record_windows
                                .iter()
                                .map(|window| {
                                    let title: String =
                                        window.title.chars().take(48).collect();
                                    format!(
                                        "{title} ({} x {})",
                                        window.rect.width, window.rect.height
                                    )
                                })
                                .collect();
                            let selected = titles
                                .get(self.record_window_index)
                                .cloned()
                                .unwrap_or_default();
                            eframe::egui::ComboBox::from_label("Jendela")
                                .selected_text(selected)
                                .show_ui(ui, |ui| {
                                    for (index, title) in titles.iter().enumerate() {
                                        ui.selectable_value(
                                            &mut self.record_window_index,
                                            index,
                                            title,
                                        );
                                    }
                                });
                        }
                    }
                    ui.label(
                        eframe::egui::RichText::new("Preset kualitas")
                            .size(15.0)
                            .strong()
                            .color(colors.text),
                    );
                    for (value, label, tooltip) in [
                        (
                            "hemat",
                            "Hemat 720p (disarankan)",
                            "Paling ringan untuk CPU/iGPU lama, file kecil",
                        ),
                        (
                            "seimbang",
                            "Seimbang 1080p",
                            "Keseimbangan kualitas dan beban",
                        ),
                        (
                            "tajam",
                            "Tajam native",
                            "Resolusi penuh layar, beban paling berat",
                        ),
                    ] {
                        ui.radio_value(
                            &mut self.config.recording.preset,
                            value.to_string(),
                            label,
                        )
                        .on_hover_text(tooltip);
                    }
                    let allowed_fps: &[u32] = if self.config.recording.preset == "tajam" {
                        &[30, 60]
                    } else {
                        &[24, 30]
                    };
                    if !allowed_fps.contains(&self.config.recording.fps) {
                        self.config.recording.fps = 30;
                    }
                    ui.horizontal(|ui| {
                        ui.label("FPS");
                        for fps in allowed_fps {
                            ui.radio_value(
                                &mut self.config.recording.fps,
                                *fps,
                                format!("{fps} FPS"),
                            );
                        }
                    });
                    if self.config.recording.preset == "tajam" {
                        ui.label(
                            eframe::egui::RichText::new(
                                "Peringatan: Tajam merekam resolusi native. Pada CPU/iGPU lama rekaman bisa patah-patah atau drop frame; Hemat 720p jauh lebih ringan.",
                            )
                            .size(14.0)
                            .color(colors.red),
                        );
                    }
                    ui.label(
                        eframe::egui::RichText::new("Perangkat audio")
                            .size(15.0)
                            .strong()
                            .color(colors.text),
                    );
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.config.recording.microphone, "Mikrofon");
                        badge(ui, dark, self.config.recording.microphone);
                        let level =
                            f32::from_bits(self.mic_level.load(Ordering::Relaxed));
                        ui.add(
                            eframe::egui::ProgressBar::new(level)
                                .desired_width(144.0)
                                .text(format!("{:.0}%", level * 100.0)),
                        )
                        .on_hover_text("Level mikrofon saat ini");
                    });
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.config.recording.system_audio, "Suara sistem");
                        badge(ui, dark, self.config.recording.system_audio);
                        let level =
                            f32::from_bits(self.system_level.load(Ordering::Relaxed));
                        ui.add(
                            eframe::egui::ProgressBar::new(level)
                                .desired_width(144.0)
                                .text(format!("{:.0}%", level * 100.0)),
                        )
                        .on_hover_text("Level suara sistem saat ini");
                    });
                    ui.label(
                        eframe::egui::RichText::new(
                            "Perangkat: mikrofon dan suara default Windows. Pilihan perangkat lain belum didukung lapisan audio.",
                        )
                        .size(12.0)
                        .color(colors.secondary),
                    );
                    ui.horizontal(|ui| {
                        ui.label("Hitung mundur");
                        ui.add(
                            eframe::egui::DragValue::new(&mut self.countdown_ui)
                                .range(0..=10)
                                .suffix(" detik"),
                        )
                        .on_hover_text("Angka besar 5-4-3-2-1, Esc untuk batal");
                    });
                    ui.label(
                        eframe::egui::RichText::new("Penyimpanan")
                            .size(15.0)
                            .strong()
                            .color(colors.text),
                    );
                    ui.radio_value(
                        &mut self.ask_save_record,
                        false,
                        "Simpan otomatis ke folder default",
                    );
                    ui.radio_value(
                        &mut self.ask_save_record,
                        true,
                        "Tanya lokasi penyimpanan setelah rekam",
                    );
                    ui.label(
                        eframe::egui::RichText::new(
                            "Ctrl+Shift+Z saat rekam menandai momen zoom ke file .lcmeta.json.",
                        )
                        .size(12.0)
                        .color(colors.secondary),
                    );
                    if primary_button(ui, dark, "Mulai Rekam", "Mulai setelah hitung mundur")
                        .clicked()
                    {
                        self.prefs.ask_save_location = self.ask_save_record;
                        self.save_all();
                        let ask = self.ask_save_record;
                        let area_mode = self.record_area_mode.clone();
                        match area_mode.as_str() {
                            "area" => {
                                if ask {
                                    self.launch(ctx, "--record-area", &["--ask-save"]);
                                } else {
                                    self.launch(ctx, "--record-area", &[]);
                                }
                            }
                            "window" => {
                                if let Some(window) =
                                    self.record_windows.get(self.record_window_index)
                                {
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
                                        self.launch(
                                            ctx,
                                            "--record",
                                            &[&args[0], &args[1], &args[2], &args[3]],
                                        );
                                    }
                                } else {
                                    self.status =
                                        "Pilih jendela dulu sebelum merekam.".to_string();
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
                    if secondary_button(ui, "Kembali", "Kembali ke Hub").clicked() {
                        self.stop_level_meter();
                        self.view = HubView::Main;
                    }
                    if !self.status.is_empty() {
                        ui.label(
                            eframe::egui::RichText::new(&self.status)
                                .size(12.0)
                                .color(colors.secondary),
                        );
                    }
                }
                HubView::Settings => {
                    ui.label(
                        eframe::egui::RichText::new("Pengaturan")
                            .size(19.0)
                            .strong()
                            .color(colors.text),
                    );
                    ui.label(
                        eframe::egui::RichText::new("Folder hasil")
                            .size(15.0)
                            .strong()
                            .color(colors.text),
                    );
                    // Always the actual resolved path, never the empty RC4 field.
                    ui.add_sized(
                        eframe::egui::vec2(ui.available_width(), 36.0),
                        eframe::egui::TextEdit::singleline(&mut self.config.output_directory),
                    )
                    .on_hover_text("Folder tujuan screenshot dan rekaman");
                    ui.horizontal(|ui| {
                        if ui
                            .add_sized(
                                eframe::egui::vec2(160.0, 36.0),
                                eframe::egui::Button::new("Pilih Folder..."),
                            )
                            .on_hover_text("Pilih folder hasil dengan dialog Windows")
                            .clicked()
                            && let Some(folder) = pick_folder_dialog(
                                &self.config.resolved_output_directory(),
                            )
                        {
                            self.config.output_directory = folder.display().to_string();
                        }
                        if ui
                            .add_sized(
                                eframe::egui::vec2(160.0, 36.0),
                                eframe::egui::Button::new("Buka Folder Hasil"),
                            )
                            .clicked()
                        {
                            open_captures_folder();
                        }
                    });
                    ui.checkbox(
                        &mut self.prefs.ask_save_location,
                        "Selalu tanya lokasi penyimpanan setiap kali menyimpan",
                    )
                    .on_hover_text("Dialog Simpan Sebagai muncul setiap screenshot/rekaman selesai");
                    ui.checkbox(
                        &mut self.prefs.auto_update_check,
                        "Cek pembaruan otomatis",
                    )
                    .on_hover_text("Matikan untuk tidak memeriksa versi baru secara otomatis");
                    ui.horizontal(|ui| {
                        ui.label("Kanal pembaruan");
                        ui.radio_value(
                            &mut self.config.update_channel,
                            UpdateChannel::Stable,
                            "Stable",
                        );
                        ui.radio_value(
                            &mut self.config.update_channel,
                            UpdateChannel::PreRelease,
                            "Pre-release",
                        );
                    });
                    if secondary_button(
                        ui,
                        if self.update_busy.load(Ordering::Relaxed) {
                            "Memeriksa Pembaruan..."
                        } else {
                            "Cek Pembaruan"
                        },
                        "Periksa versi baru; bila ada, unduh, verifikasi, dan pasang",
                    )
                    .clicked()
                    {
                        self.check_updates_now();
                    }
                    let update_status = self.update_status_text();
                    if !update_status.is_empty() {
                        ui.label(
                            eframe::egui::RichText::new(update_status)
                                .size(12.0)
                                .color(colors.secondary),
                        );
                    }
                    ui.label(
                        eframe::egui::RichText::new(format!(
                            "Versi terpasang: {}",
                            env!("CARGO_PKG_VERSION")
                        ))
                        .size(12.0)
                        .color(colors.secondary),
                    );
                    ui.horizontal(|ui| {
                        ui.label("Tema");
                        for (value, label) in
                            [("system", "Sistem"), ("light", "Terang"), ("dark", "Gelap")]
                        {
                            if ui
                                .radio_value(&mut self.prefs.theme, value.to_string(), label)
                                .clicked()
                            {
                                self.applied_dark = None;
                            }
                        }
                    });
                    ui.checkbox(
                        &mut self.config.open_editor_after_capture,
                        "Buka editor setelah capture",
                    );
                    ui.checkbox(&mut self.config.copy_to_clipboard, "Salin ke clipboard");
                    ui.horizontal(|ui| {
                        ui.label("Klik kiri tray");
                        ui.radio_value(
                            &mut self.config.tray_left_click,
                            "hub".to_string(),
                            "Control Hub",
                        );
                        ui.radio_value(
                            &mut self.config.tray_left_click,
                            "snip".to_string(),
                            "Ambil Area",
                        );
                    });
                    ui.label(
                        eframe::egui::RichText::new(format!(
                            "FFmpeg opsional: {}",
                            if std::env::current_exe()
                                .ok()
                                .and_then(|p| p.parent().map(|d| d.join("ffmpeg.exe").exists()))
                                .unwrap_or(false)
                            {
                                "Ada"
                            } else {
                                "Belum dipasang"
                            }
                        ))
                        .size(12.0)
                        .color(colors.secondary),
                    );
                    ui.label(
                        eframe::egui::RichText::new(
                            "Hotkey: Ctrl+Shift+S area, Ctrl+Shift+F layar penuh, Ctrl+Shift+R rekam, Ctrl+Shift+Z penanda zoom.",
                        )
                        .size(12.0)
                        .color(colors.secondary),
                    );
                    if primary_button(ui, dark, "Simpan Pengaturan", "Simpan semua pengaturan")
                        .clicked()
                    {
                        self.ask_save_record = self.prefs.ask_save_location;
                        self.save_all();
                    }
                    if secondary_button(ui, "Buka config.toml (lanjutan)", "Edit konfigurasi mentah")
                        .clicked()
                    {
                        open_settings();
                    }
                    if secondary_button(ui, "Kembali", "Kembali ke Hub").clicked() {
                        self.view = HubView::Main;
                    }
                    if !self.status.is_empty() {
                        ui.label(
                            eframe::egui::RichText::new(&self.status)
                                .size(12.0)
                                .color(colors.secondary),
                        );
                    }
                }
            }
        });
    }
}

fn run_hub(initial_view: HubView) -> Result<(), String> {
    spawn_mode("--tray");
    if signal_existing_hub() {
        return Ok(());
    }
    // Lifecycle events: tray "Keluar" asks the Hub to close; a second
    // launch asks the existing Hub to come to the foreground.
    std::thread::spawn(|| unsafe {
        if let Ok(event) = CreateEventW(None, true, false, w!("Local\\LukeCapture.QuitHub")) {
            let _ = WaitForSingleObject(event, INFINITE);
            HUB_QUIT_REQUESTED.store(true, Ordering::Relaxed);
            let _ = CloseHandle(event);
        }
    });
    std::thread::spawn(|| unsafe {
        if let Ok(event) = CreateEventW(None, false, false, w!("Local\\LukeCapture.ShowHub")) {
            loop {
                let _ = WaitForSingleObject(event, INFINITE);
                HUB_SHOW_REQUESTED.store(true, Ordering::Relaxed);
            }
        }
    });
    let mut config = Config::load(&default_config_path()).unwrap_or_default();
    if config.output_directory.trim().is_empty() {
        // RC4 bug: the Settings field showed the empty config value instead
        // of the folder actually used.
        config.output_directory = config.resolved_output_directory().display().to_string();
    }
    if crate::capture::RecordingPreset::parse(&config.recording.preset).is_none() {
        config.recording.preset = "hemat".to_string();
    }
    let prefs = load_ui_prefs();
    // Merged prefs (config primary, legacy fallback) become the config
    // values the Hub shows and the auto-update toggle obeys.
    prefs.apply_to_config(&mut config);
    let countdown_ui = if config.recording.countdown_seconds == 0 {
        5
    } else {
        config.recording.countdown_seconds.min(10)
    };
    let ask_save_record = prefs.ask_save_location;
    let update_status = Arc::new(std::sync::Mutex::new(String::new()));
    let update_busy = Arc::new(AtomicBool::new(false));
    let update_exit = Arc::new(AtomicBool::new(false));
    if config.check_updates_auto {
        // Automatic check on Hub open: background thread, report only,
        // never blocks or delays the window.
        spawn_update_check(
            config.update_channel,
            false,
            update_status.clone(),
            update_busy.clone(),
            update_exit.clone(),
        );
    }
    let recent = recent_captures();
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([560.0, 680.0])
            .with_min_inner_size([480.0, 600.0])
            .with_max_inner_size([760.0, 900.0])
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
                recent,
                intentional_close: false,
                system_dark: None,
                applied_dark: None,
                record_area_mode: "fullscreen".to_string(),
                record_window_index: 0,
                record_windows: list_windows().unwrap_or_default(),
                ask_save_record,
                countdown_ui,
                level_stop: None,
                mic_level: Arc::new(AtomicU32::new(0)),
                system_level: Arc::new(AtomicU32::new(0)),
                update_status,
                update_busy,
                update_exit,
            };
            if initial_view == HubView::Record {
                app.start_level_meter();
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| format!("Control Hub OpenGL gagal dibuka: {error}"))
}

fn run_tray() -> Result<(), String> {
    let _single = match SingleInstance::acquire() {
        Ok(single) => single,
        Err(_) => {
            if !signal_existing_hub() {
                spawn_mode("--hub");
            }
            toast(
                "Luke Capture sudah berjalan",
                "Control Hub dibuka dari system tray.",
            );
            return Ok(());
        }
    };
    let config = Config::load(&default_config_path()).map_err(|error| error.to_string())?;
    TRAY_STATE.with(|state| *state.borrow_mut() = Some(TrayState { config }));

    unsafe {
        let instance = GetModuleHandleW(None)
            .map_err(|error| format!("Module handle tidak tersedia: {error}"))?;
        let class_name = w!("LukeCaptureTrayWindow");
        let class = WNDCLASSW {
            lpfnWndProc: Some(tray_window_proc),
            hInstance: instance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(format!(
                "Window class tray gagal didaftarkan: {}",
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
        .map_err(|error| format!("Jendela tray gagal dibuat: {error}"))?;

        add_tray_icon(hwnd)?;
        register_hotkeys(hwnd);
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
                return Err(format!("Message loop tray gagal: {}", GetLastError().0));
            }
            if result.0 == 0 {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        remove_tray_icon(hwnd);
    }
    Ok(())
}

fn register_hotkeys(hwnd: HWND) {
    let mut failed = Vec::new();
    unsafe {
        for hotkey in HOTKEYS {
            if RegisterHotKey(
                Some(hwnd),
                hotkey.id,
                MOD_CONTROL | MOD_SHIFT,
                hotkey.key as u32,
            )
            .is_err()
            {
                failed.push(hotkey.label);
            }
        }
        let print_screen = TRAY_STATE.with(|state| {
            state
                .borrow()
                .as_ref()
                .map(|state| state.config.hotkeys.print_screen)
                .unwrap_or(false)
        });
        if print_screen
            && RegisterHotKey(
                Some(hwnd),
                HOTKEY_PRINT_SCREEN,
                HOT_KEY_MODIFIERS::default(),
                VK_SNAPSHOT.0 as u32,
            )
            .is_err()
        {
            failed.push("PrintScreen");
        }
    }
    if !failed.is_empty() {
        let message = format!(
            "Hotkey gagal didaftarkan (konflik aplikasi lain): {}",
            failed.join(", ")
        );
        crate::logging::log(&message);
        toast("Luke Capture - Hotkey konflik", &message);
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
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        data.hIcon = LoadIconW(Some(instance.into()), PCWSTR(1 as _))
            .unwrap_or_else(|_| LoadIconW(None, IDI_APPLICATION).unwrap_or_default());
    }
    let tip: Vec<u16> = "Luke Capture - klik kiri Control Hub, klik kanan menu"
        .encode_utf16()
        .collect();
    data.szTip[..tip.len()].copy_from_slice(&tip);
    data
}

fn add_tray_icon(hwnd: HWND) -> Result<(), String> {
    let data = tray_icon_data(hwnd);
    let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
    if ok.as_bool() {
        Ok(())
    } else {
        Err("Ikon system tray gagal ditambahkan.".to_string())
    }
}

fn remove_tray_icon(hwnd: HWND) {
    let data = tray_icon_data(hwnd);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

unsafe extern "system" fn tray_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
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
            WM_HOTKEY => {
                match wparam.0 as i32 {
                    HOTKEY_REGION | HOTKEY_PRINT_SCREEN => spawn_mode("--overlay"),
                    HOTKEY_FULLSCREEN => spawn_mode("--fullscreen"),
                    HOTKEY_RECORD => toggle_recording(),
                    HOTKEY_ZOOM => {
                        // Append (never overwrite): many markers per recording,
                        // merged into .lcmeta.json by the record process.
                        match append_zoom_marker() {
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
                        }
                    }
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
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_REGION,
            w!("Screenshot area\tCtrl+Shift+S"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_FULLSCREEN,
            w!("Screenshot layar penuh\tCtrl+Shift+F"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_RECORD,
            w!("Rekam layar\tCtrl+Shift+R"),
        );
        let _ = AppendMenuW(menu, MF_STRING, MENU_HUB, w!("Control Hub"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_EDITOR, w!("Buka editor"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_FOLDER, w!("Folder Hasil"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_SETTINGS, w!("Pengaturan"));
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
            let _ = AppendMenuW(menu, MF_POPUP, submenu.0 as usize, w!("Screenshot monitor"));
        }
        if let Ok(windows) = list_windows() {
            let submenu = CreatePopupMenu().unwrap_or_default();
            for (index, window) in windows.iter().take(12).enumerate() {
                let title: String = window.title.chars().take(48).collect();
                let wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
                let _ = AppendMenuW(submenu, MF_STRING, 3100 + index, PCWSTR(wide.as_ptr()));
            }
            let _ = AppendMenuW(menu, MF_POPUP, submenu.0 as usize, w!("Screenshot jendela"));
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
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Keluar"));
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
            command.spawn().map_err(|e| e.to_string())
        });
    if let Err(error) = result {
        let message = format!("Mode {mode} gagal dibuka: {error}");
        crate::logging::log(&message);
        show_error_box("Luke Capture gagal membuka fitur", &message);
    }
}

fn open_path(path: &std::path::Path) {
    let result = Command::new("explorer.exe").arg(path).spawn();
    if let Err(error) = result {
        let message = format!("Folder/file gagal dibuka: {error}");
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
            &format!("Folder output gagal dibuat: {error}"),
        );
        return;
    }
    open_path(&directory);
}

fn open_settings() {
    let path = default_config_path();
    if !path.exists() {
        let config = Config::default();
        if let Err(error) = config.save(&path) {
            show_error_box("Luke Capture", &format!("Config gagal dibuat: {error}"));
            return;
        }
    }
    open_path(&path);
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

pub fn toast(title: &str, message: &str) {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("LukeCaptureToastWindow");
        let class = WNDCLASSW {
            lpfnWndProc: Some(tray_window_proc),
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
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        std::thread::sleep(std::time::Duration::from_millis(900));
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        let _ = DestroyWindow(hwnd);
    }
}

pub fn capture_gdi(rect: Rect) -> Result<ImageBuffer, String> {
    capture_gdi_cursor(rect, false)
}

pub fn capture_gdi_cursor(rect: Rect, include_cursor: bool) -> Result<ImageBuffer, String> {
    if rect.is_empty() {
        return Err("Area screenshot kosong.".to_string());
    }
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("Device context layar tidak tersedia.".to_string());
        }
        let memory_dc = CreateCompatibleDC(Some(screen_dc));
        if memory_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return Err("Device context memori gagal dibuat.".to_string());
        }
        let bitmap = CreateCompatibleBitmap(screen_dc, rect.width as i32, rect.height as i32);
        if bitmap.is_invalid() {
            let _ = DeleteDC(memory_dc);
            ReleaseDC(None, screen_dc);
            return Err("Bitmap screenshot gagal dibuat.".to_string());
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

        if include_cursor && copied.is_ok() {
            let mut cursor = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut cursor).is_ok() && cursor.flags.0 & 1 != 0 {
                let _ = DrawIconEx(
                    memory_dc,
                    cursor.ptScreenPos.x - rect.x,
                    cursor.ptScreenPos.y - rect.y,
                    cursor.hCursor.into(),
                    0,
                    0,
                    0,
                    None,
                    DI_NORMAL,
                );
            }
        }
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

        if copied.is_err() || lines == 0 {
            return Err("Screenshot GDI gagal. Coba tutup aplikasi fullscreen eksklusif atau gunakan mode monitor lain.".to_string());
        }
        ImageBuffer::from_bgra_top_down(rect.width, rect.height, &bgra)
            .map_err(|error| error.to_string())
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
    let mut clipboard_note = "";
    if config.copy_to_clipboard
        && let Err(error) = copy_image_to_clipboard(&image)
    {
        crate::logging::log(&format!("Clipboard gagal: {error}"));
        clipboard_note = " Clipboard gagal, file tetap disimpan.";
    }
    let directory = config.resolved_output_directory();
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("Folder output tidak dapat dibuat: {error}"))?;
    let stem = timestamp_stem(&config.filename_pattern);
    let default_path = unique_output_path(&directory, &stem, config.image_format.extension());
    let prefs = load_ui_prefs();
    let path = if prefs.ask_save_location {
        let default_name = default_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let initial = last_save_dir_or(&directory);
        match save_as_dialog(
            "Simpan Screenshot Sebagai",
            &initial,
            &default_name,
            "Gambar",
            &format!("*.{}", config.image_format.extension()),
            config.image_format.extension(),
        ) {
            Some(chosen) => chosen,
            None => {
                // Cancel is not an error: nothing is written, Hub returns.
                toast("Luke Capture", "Penyimpanan dibatalkan.");
                spawn_mode("--hub");
                return Ok(());
            }
        }
    } else {
        default_path
    };
    image
        .save(&path, config.image_format)
        .map_err(|error| error.to_string())?;

    toast(
        "Screenshot tersimpan",
        &format!(
            "Disalin ke clipboard / disimpan ke {}.{}",
            path.display(),
            clipboard_note
        ),
    );
    if config.open_editor_after_capture {
        match open_editor_with_handoff(path.clone(), false) {
            Ok(()) => bring_window_to_foreground(w!("Luke Capture Editor")),
            Err(error) => {
                crate::logging::log(&format!("Editor gagal dibuka: {error}"));
                show_error_box(
                    "Luke Capture - Editor gagal dibuka",
                    &format!(
                        "{error}\n\nScreenshot aman di {}. Folder akan dibuka.",
                        path.display()
                    ),
                );
                open_path(path.parent().unwrap_or(&path));
            }
        }
    } else {
        quick_action_bar(&path, &image);
    }
    Ok(())
}

/// Polls briefly for a just-spawned window and brings it to the foreground.
fn bring_window_to_foreground(title: PCWSTR) {
    for _ in 0..30 {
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

/// Screenshot finished without auto-editor: Quick Action Bar with a way
/// back to the Hub.
fn quick_action_bar(path: &Path, image: &ImageBuffer) {
    loop {
        let body = format!("Screenshot tersimpan:\n{}", path.display());
        match action_dialog(
            "Screenshot Tersimpan",
            &body,
            &[
                "Buka Editor",
                "Salin ke Clipboard",
                "Sematkan",
                "Buka Folder",
                "Kembali ke Hub",
            ],
        ) {
            Some(0) => {
                if let Err(error) = open_editor_with_handoff(path.to_path_buf(), false) {
                    crate::logging::log(&format!("Editor gagal dibuka: {error}"));
                    show_error_box("Luke Capture", &format!("Editor gagal dibuka: {error}"));
                } else {
                    bring_window_to_foreground(w!("Luke Capture Editor"));
                }
                return;
            }
            Some(1) => match copy_image_to_clipboard(image) {
                Ok(()) => toast("Luke Capture", "Screenshot disalin ke clipboard."),
                Err(error) => {
                    crate::logging::log(&format!("Clipboard gagal: {error}"));
                    toast("Luke Capture", "Gagal menyalin ke clipboard.");
                }
            },
            Some(2) => spawn_mode_args("--pin", &path.display().to_string()),
            Some(3) => open_path(path.parent().unwrap_or(path)),
            Some(4) => {
                spawn_mode("--hub");
                return;
            }
            _ => return,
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
        Ok(_) => Ok(()),
        Err(error) => {
            let cleanup = HandoffCleanup::new(state_path, &handoff);
            drop(cleanup);
            Err(format!("Editor gagal dibuka: {error}"))
        }
    }
}

pub fn copy_image_to_clipboard(image: &ImageBuffer) -> Result<(), String> {
    let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
    let pixel_bytes = image.width as usize * image.height as usize * 4;
    let total = header_size + pixel_bytes;
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, total)
            .map_err(|error| format!("Memori clipboard gagal dialokasikan: {error}"))?;
        let pointer = GlobalLock(memory) as *mut u8;
        if pointer.is_null() {
            let _ = GlobalFree(Some(memory));
            return Err("Memori clipboard gagal dikunci.".to_string());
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
            return Err(
                "Clipboard sedang dipakai aplikasi lain. Screenshot tetap dapat disimpan ke file."
                    .to_string(),
            );
        }
        let _ = EmptyClipboard();
        let result = SetClipboardData(CF_DIB.0 as u32, Some(HANDLE(memory.0)));
        let _ = CloseClipboard();
        if result.is_err() {
            let _ = GlobalFree(Some(memory));
            return Err("Screenshot gagal disalin ke clipboard.".to_string());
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
}

thread_local! {
    static OVERLAY_STATE: RefCell<OverlayState> = RefCell::new(OverlayState::default());
}

/// Mode bar segments: (label, mode). `None` mode = Batal.
const OVERLAY_SEGMENTS: [(&str, Option<OverlayMode>); 4] = [
    ("Area", Some(OverlayMode::Area)),
    ("Jendela", Some(OverlayMode::Window)),
    ("Layar Penuh", Some(OverlayMode::Fullscreen)),
    ("Batal (Esc)", None),
];

fn overlay_segment_rects(width: i32) -> Vec<RECT> {
    let widths = [88, 112, 144, 128];
    let total: i32 = widths.iter().sum();
    let mut x = (width - total) / 2;
    widths
        .iter()
        .map(|segment_width| {
            let rect = RECT {
                left: x,
                top: 16,
                right: x + segment_width,
                bottom: 16 + 40,
            };
            x += segment_width;
            rect
        })
        .collect()
}

fn run_overlay() -> Result<(), String> {
    match run_overlay_select()? {
        Some(rect) => capture_and_finish(rect),
        None => {
            // Esc/Batal: Hub foreground lagi.
            spawn_mode("--hub");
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
                pixel[0] = (pixel[0] as u16 * 45 / 100) as u8;
                pixel[1] = (pixel[1] as u16 * 45 / 100) as u8;
                pixel[2] = (pixel[2] as u16 * 45 / 100) as u8;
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

    unsafe {
        let instance = GetModuleHandleW(None)
            .map_err(|error| format!("Module handle tidak tersedia: {error}"))?;
        let class_name = w!("LukeCaptureOverlayWindow");
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(overlay_window_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(format!(
                "Window class overlay gagal didaftarkan: {}",
                GetLastError().0
            ));
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("Pilih area screenshot"),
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
        .map_err(|error| format!("Overlay screenshot gagal dibuat: {error}"))?;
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

unsafe extern "system" fn overlay_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_LBUTTONDOWN => {
                let local = overlay_local_point(lparam);
                let point = overlay_point(lparam);
                let mut finished = false;
                OVERLAY_STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    // Mode bar first: Area | Jendela | Layar Penuh | Batal.
                    let segments = overlay_segment_rects(state.virtual_rect.width as i32);
                    for (index, segment) in segments.iter().enumerate() {
                        if local.0 >= segment.left
                            && local.0 < segment.right
                            && local.1 >= segment.top
                            && local.1 < segment.bottom
                        {
                            match OVERLAY_SEGMENTS[index].1 {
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
                let point = overlay_point(lparam);
                OVERLAY_STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    state.current = Some(point);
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
                let mut finished = false;
                OVERLAY_STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    if state.dragging {
                        if let Some(start) = state.start {
                            state.selected =
                                Some(Rect::from_corners(start.0, start.1, point.0, point.1));
                        }
                        state.dragging = false;
                        finished = true;
                    }
                });
                let _ = ReleaseCapture();
                if finished {
                    PostQuitMessage(0);
                }
                LRESULT(0)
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

fn paint_overlay(hwnd: HWND) {
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut paint);
        let snapshot = OVERLAY_STATE.with(|state| {
            let state = state.borrow();
            let selection = match state.mode {
                OverlayMode::Window => state.hover_window,
                _ => match (state.start, state.current) {
                    (Some(start), Some(current)) if state.dragging => {
                        Some(Rect::from_corners(start.0, start.1, current.0, current.1))
                    }
                    _ => None,
                },
            };
            (
                state.virtual_rect,
                selection,
                state.background.clone(),
                state.dimmed_bgra.clone(),
                state.clean_bgra.clone(),
                state.current,
                state.mode,
            )
        });
        let (virtual_rect, selection, background, dimmed, clean, current, mode) = snapshot;
        let width = virtual_rect.width as i32;
        let height = virtual_rect.height as i32;
        let memory_dc = CreateCompatibleDC(Some(hdc));
        let bitmap = CreateCompatibleBitmap(hdc, width, height);
        let old_bitmap = SelectObject(memory_dc, bitmap.into());
        let scale = dpi_scale();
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

        // Mode bar: Area | Jendela | Layar Penuh | Batal (Esc).
        // White on near-black (contrast > 14:1); active segment teal.
        let segments = overlay_segment_rects(width);
        for (index, segment) in segments.iter().enumerate() {
            let active = OVERLAY_SEGMENTS[index].1 == Some(mode);
            let brush = CreateSolidBrush(if active {
                COLORREF(0x006E_760F) // teal #0F766E in BGR
            } else {
                COLORREF(0x0017_1311)
            });
            let _ = FillRect(memory_dc, segment, brush);
            let _ = DeleteObject(brush.into());
            let label: Vec<u16> = OVERLAY_SEGMENTS[index].0.encode_utf16().collect();
            let mut extent = SIZE::default();
            let _ = GetTextExtentPoint32W(memory_dc, &label, &mut extent);
            let _ = SetTextColor(memory_dc, COLORREF(0x00FF_FFFF));
            let _ = TextOutW(
                memory_dc,
                segment.left + (segment.right - segment.left - extent.cx) / 2,
                segment.top + (segment.bottom - segment.top - extent.cy) / 2,
                &label,
            );
        }

        if let Some(selection) = selection {
            let left = selection.x - virtual_rect.x;
            let top = selection.y - virtual_rect.y;
            let right = left + selection.width as i32;
            let bottom = top + selection.height as i32;
            let pen = CreatePen(PS_SOLID, 2, COLORREF(0x00A6_B814)); // teal #14B8A6
            let old_pen = SelectObject(memory_dc, pen.into());
            let old_brush = SelectObject(memory_dc, GetStockObject(NULL_BRUSH));
            let _ = Rectangle(memory_dc, left, top, right, bottom);
            SelectObject(memory_dc, old_brush);
            SelectObject(memory_dc, old_pen);
            let _ = DeleteObject(pen.into());
            // W x H label: white on black = 21:1 contrast.
            let label = format!("{} x {}", selection.width, selection.height);
            let wide: Vec<u16> = label.encode_utf16().collect();
            let mut extent = SIZE::default();
            let _ = GetTextExtentPoint32W(memory_dc, &wide, &mut extent);
            let label_rect = RECT {
                left,
                top: (top - extent.cy - 12).max(64),
                right: left + extent.cx + 16,
                bottom: (top - 4).max(64 + extent.cy + 8),
            };
            let brush = CreateSolidBrush(COLORREF(0x0000_0000));
            let _ = FillRect(memory_dc, &label_rect, brush);
            let _ = DeleteObject(brush.into());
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
                let dest_y = if local_y + 32 + loupe_size + 56 < height {
                    local_y + 32
                } else {
                    (local_y - 32 - loupe_size - 56).max(64)
                };
                let mut info = BITMAPINFO::default();
                info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                info.bmiHeader.biWidth = background.width as i32;
                info.bmiHeader.biHeight = -(background.height as i32);
                info.bmiHeader.biPlanes = 1;
                info.bmiHeader.biBitCount = 32;
                info.bmiHeader.biCompression = BI_RGB.0;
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
                let grid_pen = CreatePen(PS_SOLID, 1, COLORREF(0x0080_8080));
                let old_pen = SelectObject(memory_dc, grid_pen.into());
                for step in 0..=source_size {
                    let offset = step * 8;
                    let _ = MoveToEx(memory_dc, dest_x + offset, dest_y, None);
                    let _ = LineTo(memory_dc, dest_x + offset, dest_y + loupe_size);
                    let _ = MoveToEx(memory_dc, dest_x, dest_y + offset, None);
                    let _ = LineTo(memory_dc, dest_x + loupe_size, dest_y + offset);
                }
                // Crosshair on the centre pixel.
                let cross_pen = CreatePen(PS_SOLID, 1, COLORREF(0x0026_26DC));
                SelectObject(memory_dc, cross_pen.into());
                let centre = loupe_size / 2;
                let _ = MoveToEx(memory_dc, dest_x + centre, dest_y, None);
                let _ = LineTo(memory_dc, dest_x + centre, dest_y + loupe_size);
                let _ = MoveToEx(memory_dc, dest_x, dest_y + centre, None);
                let _ = LineTo(memory_dc, dest_x + loupe_size, dest_y + centre);
                let old_brush = SelectObject(memory_dc, GetStockObject(NULL_BRUSH));
                let _ = Rectangle(
                    memory_dc,
                    dest_x,
                    dest_y,
                    dest_x + loupe_size,
                    dest_y + loupe_size,
                );
                SelectObject(memory_dc, old_brush);
                SelectObject(memory_dc, old_pen);
                let _ = DeleteObject(grid_pen.into());
                let _ = DeleteObject(cross_pen.into());
                // Info strip under the loupe: XY, selection WxH, centre HEX.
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
                let size_text = match selection {
                    Some(selection) => format!("{} x {}", selection.width, selection.height),
                    None => "- x -".to_string(),
                };
                let info_text = format!(
                    "X {}  Y {}   {}   #{:02X}{:02X}{:02X}",
                    current.0, current.1, size_text, red, green, blue
                );
                SelectObject(memory_dc, small_font.into());
                let wide: Vec<u16> = info_text.encode_utf16().collect();
                let mut extent = SIZE::default();
                let _ = GetTextExtentPoint32W(memory_dc, &wide, &mut extent);
                let strip = RECT {
                    left: dest_x,
                    top: dest_y + loupe_size,
                    right: dest_x + loupe_size.max(extent.cx + 16),
                    bottom: dest_y + loupe_size + extent.cy + 12,
                };
                let brush = CreateSolidBrush(COLORREF(0x0000_0000));
                let _ = FillRect(memory_dc, &strip, brush);
                let _ = DeleteObject(brush.into());
                let _ = SetTextColor(memory_dc, COLORREF(0x00FF_FFFF));
                let _ = TextOutW(memory_dc, strip.left + 8, strip.top + 6, &wide);
            }
        }

        SelectObject(memory_dc, old_font);
        let _ = DeleteObject(font.into());
        let _ = DeleteObject(small_font.into());
        let _ = BitBlt(hdc, 0, 0, width, height, Some(memory_dc), 0, 0, SRCCOPY);
        SelectObject(memory_dc, old_bitmap);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory_dc);
        let _ = EndPaint(hwnd, &paint);
    }
}

fn run_video_editor(argument: Option<PathBuf>) -> Result<(), String> {
    let Some(path) = argument else {
        return Err("Editor video membutuhkan file MP4. Buka dari Recent Captures.".to_string());
    };
    let app = crate::editor_video::windows_ui::VideoEditorApp::new(path)?;
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([820.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Luke Capture Video Editor",
        options,
        Box::new(move |_cc| Ok(Box::new(app))),
    )
    .map_err(|error| format!("Editor video OpenGL gagal dibuka: {error}"))
}

fn run_editor(argument: Option<PathBuf>) -> Result<(), String> {
    let mut cleanup = None;
    let mut media_path = None;
    if let Some(path) = argument {
        if path.extension().is_some_and(|ext| ext == "toml") {
            let handoff = Handoff::read(&path).map_err(|error| error.to_string())?;
            media_path = Some(handoff.media_path.clone());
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
    let base = ImageBuffer::load(&media_path).map_err(|error| error.to_string())?;
    let fallback_base = base.clone();
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([760.0, 520.0]),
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
                ),
            ))
        }),
    );
    if let Err(error) = result {
        unsafe {
            let choice = MessageBoxW(
                None,
                w!(
                    "Editor OpenGL tidak dapat dibuka di driver grafis ini. Screenshot mentah tetap aman.\n\nPilih Yes untuk menyalin screenshot ke clipboard, No untuk menutup."
                ),
                w!("Luke Capture - Pemulihan Editor"),
                MB_YESNO | MB_ICONWARNING,
            );
            if choice == IDYES {
                copy_image_to_clipboard(&fallback_base)?;
            }
        }
        return Err(format!("Editor OpenGL gagal dibuka: {error}"));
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
            "Encode test {} OK: {} ({} byte, {:.2} detik, {}x{}, audio={}, encoder={}, frame={}, drop={}, silence={}, hardware=[{}])",
            entry.scenario.name(),
            validation.path.display(),
            validation.file_bytes,
            validation.duration_seconds(),
            validation.video_width,
            validation.video_height,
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
    let config = match toml_config_from_text(&config_text) {
        Some(config) => config,
        None => return legacy,
    };
    let mut prefs = UiPrefs::from_config(&config, legacy.hub_tray_toast_shown);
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
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_ALL_ACCESS, false, name) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
    }
}

pub fn recording_active() -> bool {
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
    let dpi = unsafe { GetDpiForSystem() };
    (dpi as f32 / 96.0).clamp(1.0, 2.5)
}

pub fn scaled(value: i32, scale: f32) -> i32 {
    (value as f32 * scale).round() as i32
}

/// Segoe UI font at a point size; caller deletes it after the window dies.
///
/// # Safety
/// The returned `HFONT` is a raw GDI handle: the caller must delete it
/// exactly once with `DeleteObject` and must not use it afterwards.
pub unsafe fn segoe_font(point_size: i32, weight: i32, scale: f32, monospace: bool) -> HFONT {
    let height = -((point_size as f32 * scale * 96.0 / 72.0).round() as i32);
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

fn file_dialog(
    save: bool,
    title: &str,
    initial_dir: &Path,
    default_name: &str,
    filter_label: &str,
    filter_pattern: &str,
    default_extension: &str,
) -> Option<PathBuf> {
    debug_assert_eq!(std::mem::size_of::<OpenFileNameW>(), 152);
    let mut filter: Vec<u16> = Vec::new();
    filter.extend(filter_label.encode_utf16());
    filter.push(0);
    filter.extend(filter_pattern.encode_utf16());
    filter.push(0);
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
        hwnd_owner: HWND::default(),
        h_instance: HINSTANCE::default(),
        lpstr_filter: PCWSTR(filter.as_ptr()),
        lpstr_custom_filter: PWSTR::null(),
        n_max_cust_filter: 0,
        n_filter_index: 1,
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
    let accepted = unsafe {
        if save {
            GetSaveFileNameW(&mut ofn)
        } else {
            GetOpenFileNameW(&mut ofn)
        }
    };
    if accepted == 0 {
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
        "Buka Gambar",
        &initial,
        "",
        "Gambar (*.png;*.jpg;*.jpeg;*.webp)",
        "*.png;*.jpg;*.jpeg;*.webp",
        "png",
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
    lpfn: Option<unsafe extern "system" fn(HWND, u32, LPARAM, LPARAM) -> i32>,
    l_param: LPARAM,
    i_image: i32,
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHBrowseForFolderW(browse: *const BrowseInfoW) -> *mut c_void;
    fn SHGetPathFromIDListW(pidl: *const c_void, path: PWSTR) -> i32;
}

const BIF_RETURNONLYFSDIRS: u32 = 0x0001;
const BIF_EDITBOX: u32 = 0x0010;
const BIF_NEWDIALOGSTYLE: u32 = 0x0040;

pub fn pick_folder_dialog(initial_dir: &Path) -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let mut display_name = vec![0u16; 260];
        let title = wide_null("Pilih folder hasil Luke Capture");
        let browse = BrowseInfoW {
            hwnd_owner: HWND::default(),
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

thread_local! {
    static ACTION_RESULT: RefCell<Option<usize>> = const { RefCell::new(None) };
    static ACTION_DARK: RefCell<bool> = const { RefCell::new(false) };
}

fn dialog_is_dark() -> bool {
    // Merged prefs: config.toml theme is primary. "system" stays light
    // here; native dialogs have no egui visuals to ask.
    ThemeMode::parse(&load_ui_prefs().theme)
        .unwrap_or_default()
        .resolves_dark(false)
}

/// Small native dialog with stacked full-width buttons (40 px logical,
/// Segoe UI 14, DPI-scaled). Returns the chosen button index, or `None`
/// for Esc/X. Used for the screenshot Quick Action Bar and the record
/// result dialog so both share one lifecycle surface.
pub fn action_dialog(title: &str, body: &str, buttons: &[&str]) -> Option<usize> {
    ACTION_RESULT.with(|result| *result.borrow_mut() = None);
    ACTION_DARK.with(|dark| *dark.borrow_mut() = dialog_is_dark());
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
        for (index, label) in buttons.iter().enumerate() {
            let label_wide = wide_null(label);
            if let Ok(button) = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("BUTTON"),
                PCWSTR(label_wide.as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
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
    ACTION_RESULT.with(|result| *result.borrow())
}

unsafe extern "system" fn action_dialog_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_COMMAND => {
                let command = wparam.0 & 0xffff;
                if (100..200).contains(&command) {
                    ACTION_RESULT.with(|result| *result.borrow_mut() = Some(command - 100));
                    let _ = DestroyWindow(hwnd);
                } else if command == 2 {
                    // IDCANCEL from Esc via IsDialogMessage.
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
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
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("Luke Capture - Hitung Mundur"),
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
            w!("Batal (Esc)"),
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

unsafe extern "system" fn countdown_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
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
}

thread_local! {
    static PIN_STATE: RefCell<PinState> = const {
        RefCell::new(PinState { image: None, bgra: Vec::new(), scale: 1.0, dragging: None })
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
    let image = ImageBuffer::load(&path).map_err(|error| error.to_string())?;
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
        }
    });
    unsafe {
        let instance = GetModuleHandleW(None)
            .map_err(|error| format!("Module handle tidak tersedia: {error}"))?;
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
            "Sematkan - {}",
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
        .map_err(|error| format!("Jendela sematkan gagal dibuat: {error}"))?;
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
    Ok(())
}

unsafe extern "system" fn pin_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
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
                    let _ = AppendMenuW(menu, MF_STRING, 1, w!("Salin"));
                    let _ = AppendMenuW(menu, MF_STRING, 2, w!("Tutup"));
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
                    1 => {
                        let copied = PIN_STATE.with(|state| {
                            state.borrow().image.as_ref().map(copy_image_to_clipboard)
                        });
                        match copied {
                            Some(Ok(())) => toast("Luke Capture", "Gambar sematkan disalin."),
                            Some(Err(error)) => {
                                crate::logging::log(&format!("Salin sematkan gagal: {error}"));
                                toast("Luke Capture", "Gagal menyalin gambar.");
                            }
                            None => {}
                        }
                    }
                    2 => {
                        let _ = DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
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
