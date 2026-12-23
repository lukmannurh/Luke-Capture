use crate::capture::windows::capture_with_fallback;
use crate::config::{Config, default_config_path};
use crate::geometry::Rect;
use crate::handoff::{Handoff, HandoffCleanup, HandoffKind, temp_handoff_path};
use crate::image_buffer::ImageBuffer;
use crate::paths::unique_output_path;
use crate::utils::timestamp_stem;
use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::process::Command;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_DIB;
use windows::Win32::System::Threading::{CreateMutexW, EVENT_ALL_ACCESS, OpenEventW, SetEvent};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, w};

const TRAY_MESSAGE: u32 = WM_APP + 1;
const TRAY_ID: u32 = 1;
const HOTKEY_REGION: i32 = 1001;
const HOTKEY_FULLSCREEN: i32 = 1002;
const HOTKEY_RECORD: i32 = 1003;
const HOTKEY_PRINT_SCREEN: i32 = 1004;
const HOTKEY_ZOOM: i32 = 1005;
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
            Some("--version" | "--self-check" | "--list-monitors" | "--list-windows")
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
        None => run_hub(),
        Some("--hub") => run_hub(),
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
        Some("--pin") => {
            unsafe { std::env::set_var("LUKE_CAPTURE_PIN", "1") };
            run_editor(args.get(1).map(PathBuf::from))
        }
        Some("--record") => super::record::run_record(),
        Some("--encode-test") => encode_test(args.get(1).map(PathBuf::from)),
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

struct HubApp {
    view: HubView,
    config: Config,
    status: String,
}

impl HubApp {
    fn launch(&mut self, ctx: &eframe::egui::Context, mode: &str) {
        // Close/hide hub first so it never appears in capture/recording.
        ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(false));
        ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
        spawn_mode(mode);
    }
}

impl eframe::App for HubApp {
    fn ui(&mut self, root_ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        let ctx_owned = root_ui.ctx().clone();
        let ctx = &ctx_owned;
        let dark = root_ui.visuals().dark_mode;
        let accent = if dark {
            eframe::egui::Color32::from_rgb(45, 212, 191)
        } else {
            eframe::egui::Color32::from_rgb(13, 148, 136)
        };
        eframe::egui::CentralPanel::default().show(root_ui, |ui| {
            ui.spacing_mut().item_spacing = eframe::egui::vec2(8.0, 8.0);
            ui.horizontal(|ui| {
                ui.heading("Luke Capture");
                ui.label("Screenshot, rekam layar, dan editor ringan.");
            });
            ui.separator();
            match self.view {
                HubView::Main => {
                    let big = eframe::egui::vec2(ui.available_width(), 48.0);
                    if ui.add_sized(big, eframe::egui::Button::new("Ambil Area  Ctrl+Shift+S").fill(accent)).clicked() { self.launch(ctx, "--overlay"); }
                    if ui.add_sized(big, eframe::egui::Button::new("Layar Penuh  Ctrl+Shift+F")).clicked() { self.launch(ctx, "--fullscreen"); }
                    if ui.add_sized(big, eframe::egui::Button::new("Rekam Layar  Ctrl+Shift+R")).clicked() { self.view = HubView::Record; }
                    ui.horizontal(|ui| {
                        if ui.button("Buka Editor").clicked() { self.launch(ctx, "--editor"); }
                        if ui.button("Sematkan").clicked() { self.launch(ctx, "--pin"); }
                        if ui.button("Folder Hasil").clicked() { open_captures_folder(); }
                        if ui.button("Pengaturan").clicked() { self.view = HubView::Settings; }
                    });
                    ui.label("Menutup jendela ini menyembunyikan hub. Aplikasi tetap berjalan di system tray.");
                    if ui.button("Keluar").clicked() { ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close); }
                }
                HubView::Record => {
                    ui.heading("Rekam Layar");
                    ui.label("Preset");
                    for (value, label) in [("hemat", "Hemat 720p30"), ("seimbang", "Seimbang 1080p30"), ("tajam", "Tajam native")] {
                        ui.radio_value(&mut self.config.recording.preset, value.to_string(), label);
                    }
                    ui.checkbox(&mut self.config.recording.microphone, "Mikrofon");
                    ui.checkbox(&mut self.config.recording.system_audio, "Suara sistem");
                    ui.label(format!("Indikator: Mikrofon {}, Suara {}", if self.config.recording.microphone {"AKTIF"} else {"MATI"}, if self.config.recording.system_audio {"AKTIF"} else {"MATI"}));
                    ui.label("Ctrl+Shift+Z saat rekam menandai momen zoom ke sidecar.");
                    ui.horizontal(|ui| {
                        ui.label("Countdown detik");
                        ui.add(eframe::egui::DragValue::new(&mut self.config.recording.countdown_seconds).range(0..=10));
                    });
                    if ui.add_sized(eframe::egui::vec2(ui.available_width(), 48.0), eframe::egui::Button::new("Mulai Rekam").fill(accent)).clicked() {
                        let _ = self.config.save(&default_config_path());
                        self.launch(ctx, "--record");
                    }
                    if ui.button("Kembali").clicked() { self.view = HubView::Main; }
                }
                HubView::Settings => {
                    ui.heading("Pengaturan");
                    ui.label("Folder hasil");
                    ui.text_edit_singleline(&mut self.config.output_directory);
                    if ui.button("Buka Folder Hasil").clicked() { open_captures_folder(); }
                    ui.checkbox(&mut self.config.open_editor_after_capture, "Buka editor setelah capture");
                    ui.checkbox(&mut self.config.copy_to_clipboard, "Salin ke clipboard");
                    ui.horizontal(|ui| {
                        ui.label("Klik kiri tray");
                        ui.radio_value(&mut self.config.tray_left_click, "hub".to_string(), "Control Hub");
                        ui.radio_value(&mut self.config.tray_left_click, "snip".to_string(), "Ambil Area");
                    });
                    ui.label(format!("FFmpeg opsional: {}", if std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("ffmpeg.exe").exists())).unwrap_or(false) { "Ada" } else { "Belum dipasang" }));
                    ui.label("Hotkey: Ctrl+Shift+S area, Ctrl+Shift+F layar penuh, Ctrl+Shift+R rekam.");
                    if ui.button("Simpan Pengaturan").clicked() {
                        self.status = match self.config.save(&default_config_path()) {
                            Ok(()) => "Pengaturan tersimpan.".to_string(),
                            Err(error) => format!("Gagal menyimpan: {error}"),
                        };
                    }
                    if ui.button("Buka config.toml (lanjutan)").clicked() { open_settings(); }
                    if ui.button("Kembali").clicked() { self.view = HubView::Main; }
                    if !self.status.is_empty() { ui.label(&self.status); }
                }
            }
        });
    }
}

fn run_hub() -> Result<(), String> {
    spawn_mode("--tray");
    if signal_existing_hub() {
        return Ok(());
    }
    let config = Config::load(&default_config_path()).unwrap_or_default();
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([520.0, 520.0])
            .with_min_inner_size([440.0, 440.0])
            .with_max_inner_size([760.0, 760.0])
            .with_resizable(true),
        ..Default::default()
    };
    eframe::run_native(
        "Luke Capture",
        options,
        Box::new(move |_cc| {
            Ok(Box::new(HubApp {
                view: HubView::Main,
                config,
                status: String::new(),
            }))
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
        for (id, key, label) in [
            (HOTKEY_REGION, 'S', "Ctrl+Shift+S"),
            (HOTKEY_FULLSCREEN, 'F', "Ctrl+Shift+F"),
            (HOTKEY_RECORD, 'R', "Ctrl+Shift+R"),
            (HOTKEY_ZOOM, 'Z', "Ctrl+Shift+Z"),
            (HOTKEY_ZOOM, 'Z', "Ctrl+Shift+Z"),
        ] {
            if RegisterHotKey(Some(hwnd), id, MOD_CONTROL | MOD_SHIFT, key as u32).is_err() {
                failed.push(label);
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
                    HOTKEY_RECORD => spawn_mode("--record"),
                    HOTKEY_ZOOM => {
                        let _ = std::fs::write(
                            std::env::temp_dir().join("luke-capture-zoom-marker.txt"),
                            "zoom",
                        );
                        toast("Luke Capture", "Penanda zoom dicatat.");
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
                    MENU_RECORD => spawn_mode("--record"),
                    MENU_EDITOR => spawn_mode("--editor"),
                    MENU_HUB => spawn_mode("--hub"),
                    MENU_FOLDER => open_captures_folder(),
                    MENU_SETTINGS => spawn_mode("--hub"),
                    MENU_QUIT => {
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

fn spawn_mode(mode: &str) {
    spawn_mode_args(mode, "");
}

fn spawn_mode_args(mode: &str, argument: &str) {
    let result = std::env::current_exe()
        .map_err(|e| e.to_string())
        .and_then(|exe| {
            let mut command = Command::new(exe);
            command.arg(mode);
            if !argument.is_empty() {
                command.arg(argument);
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
    let path = unique_output_path(&directory, &stem, config.image_format.extension());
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
    if config.open_editor_after_capture
        && let Err(error) = open_editor_with_handoff(path.clone(), false)
    {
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
    Ok(())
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

#[derive(Default)]
struct OverlayState {
    virtual_rect: Rect,
    start: Option<(i32, i32)>,
    current: Option<(i32, i32)>,
    dragging: bool,
    selected: Option<Rect>,
    cancelled: bool,
    background: Option<ImageBuffer>,
    window_edges: Vec<Rect>,
}

thread_local! {
    static OVERLAY_STATE: RefCell<OverlayState> = RefCell::new(OverlayState::default());
}

fn run_overlay() -> Result<(), String> {
    let virtual_rect = virtual_screen_rect()?;
    std::thread::sleep(std::time::Duration::from_millis(250));
    let background = capture_gdi(virtual_rect).ok();
    let window_edges = list_windows()
        .map(|windows| windows.into_iter().map(|window| window.rect).collect())
        .unwrap_or_default();
    OVERLAY_STATE.with(|state| {
        *state.borrow_mut() = OverlayState {
            virtual_rect,
            background,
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
        return Ok(());
    }
    let selected = selected.ok_or_else(|| "Area screenshot belum dipilih.".to_string())?;
    if selected.width < 2 || selected.height < 2 {
        return Ok(());
    }
    // Give DWM one frame to remove the overlay before GDI reads pixels.
    std::thread::sleep(std::time::Duration::from_millis(80));
    capture_and_finish(selected)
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
                let point = overlay_point(lparam);
                OVERLAY_STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    state.start = Some(point);
                    state.current = Some(point);
                    state.dragging = true;
                });
                SetCapture(hwnd);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let point = overlay_point(lparam);
                OVERLAY_STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    if state.dragging {
                        state.current = Some(point);
                    }
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let point = overlay_point(lparam);
                OVERLAY_STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    if let Some(start) = state.start {
                        state.selected =
                            Some(Rect::from_corners(start.0, start.1, point.0, point.1));
                    }
                    state.dragging = false;
                });
                let _ = ReleaseCapture();
                PostQuitMessage(0);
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
    let x = (lparam.0 & 0xffff) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
    OVERLAY_STATE.with(|state| {
        let state = state.borrow();
        let mut point = (state.virtual_rect.x + x, state.virtual_rect.y + y);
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
        point
    })
}

fn paint_overlay(hwnd: HWND) {
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut paint);
        let (virtual_rect, selection, background, current) = OVERLAY_STATE.with(|state| {
            let state = state.borrow();
            let selection = match (state.start, state.current) {
                (Some(start), Some(current)) => {
                    Some(Rect::from_corners(start.0, start.1, current.0, current.1))
                }
                _ => None,
            };
            (
                state.virtual_rect,
                selection,
                state.background.clone(),
                state.current,
            )
        });
        let width = virtual_rect.width as i32;
        let height = virtual_rect.height as i32;
        let memory_dc = CreateCompatibleDC(Some(hdc));
        let bitmap = CreateCompatibleBitmap(hdc, width, height);
        let old_bitmap = SelectObject(memory_dc, bitmap.into());

        // Clean snapshot every frame: dimmed full screen, bright selection.
        if let Some(background) = &background {
            let mut dimmed = background.rgba.clone();
            for pixel in dimmed.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
                pixel[0] = (pixel[0] as u16 * 45 / 100) as u8;
                pixel[1] = (pixel[1] as u16 * 45 / 100) as u8;
                pixel[2] = (pixel[2] as u16 * 45 / 100) as u8;
                pixel[3] = 255;
            }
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
                Some(dimmed.as_ptr() as *const _),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            if let Some(selection) = selection {
                let mut clean = background.rgba.clone();
                for pixel in clean.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                    pixel[3] = 255;
                }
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
                    Some(clean.as_ptr() as *const _),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
        }

        if let Some(selection) = selection {
            let left = selection.x - virtual_rect.x;
            let top = selection.y - virtual_rect.y;
            let right = left + selection.width as i32;
            let bottom = top + selection.height as i32;
            let pen = CreatePen(PS_SOLID, 2, COLORREF(0x00ff_8000));
            let old_pen = SelectObject(memory_dc, pen.into());
            let old_brush = SelectObject(memory_dc, GetStockObject(NULL_BRUSH));
            let _ = Rectangle(memory_dc, left, top, right, bottom);
            let mode: Vec<u16> = "Area  |  Jendela  |  Layar Penuh  |  Batal (Esc)"
                .encode_utf16()
                .collect();
            let _ = SetBkMode(memory_dc, OPAQUE);
            let _ = TextOutW(memory_dc, (width / 2 - 220).max(0), 16, &mode);
            let label = format!("{} x {}", selection.width, selection.height);
            let wide: Vec<u16> = label.encode_utf16().collect();
            let _ = SetBkMode(memory_dc, OPAQUE);
            let _ = TextOutW(memory_dc, left, (top - 22).max(0), &wide);
            SelectObject(memory_dc, old_brush);
            SelectObject(memory_dc, old_pen);
            let _ = DeleteObject(pen.into());
        }

        if let (Some(background), Some(current)) = (&background, current) {
            let local_x = current.0 - virtual_rect.x;
            let local_y = current.1 - virtual_rect.y;
            let source_size = 31;
            let source_x = (local_x - source_size / 2)
                .clamp(0, (background.width as i32 - source_size).max(0));
            let source_y = (local_y - source_size / 2)
                .clamp(0, (background.height as i32 - source_size).max(0));
            let mut info = BITMAPINFO::default();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = background.width as i32;
            info.bmiHeader.biHeight = -(background.height as i32);
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB.0;
            let mut bgra = background.rgba.clone();
            for pixel in bgra.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            let dest_x = (local_x + 24).min((width - 170).max(0));
            let dest_y = (local_y + 24).min((height - 170).max(0));
            let _ = StretchDIBits(
                memory_dc,
                dest_x,
                dest_y,
                155,
                155,
                source_x,
                source_y,
                source_size,
                source_size,
                Some(bgra.as_ptr() as *const _),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            let old_brush = SelectObject(memory_dc, GetStockObject(NULL_BRUSH));
            let _ = Rectangle(memory_dc, dest_x, dest_y, dest_x + 155, dest_y + 155);
            SelectObject(memory_dc, old_brush);
        }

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
    let Some(media_path) = media_path else {
        return Err("Editor membutuhkan file gambar. Ambil screenshot dulu atau buka file dari Recent Captures.".to_string());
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

fn encode_test(path: Option<PathBuf>) -> Result<(), String> {
    let path = path.ok_or_else(|| "encode-test membutuhkan path MP4".to_string())?;
    let writer =
        crate::encode::windows::Mp4Writer::new(&path, 640, 360, 30, 1_500_000, Some(96_000))?;
    for frame in 0..90i64 {
        let mut nv12 = vec![16u8; 640 * 360 * 3 / 2];
        for y in 0..360usize {
            for x in 0..640usize {
                nv12[y * 640 + x] = ((x + frame as usize * 4 + y) % 235 + 16) as u8;
            }
        }
        writer.write_video_nv12(&nv12, frame * 10_000_000 / 30)?;
        let pcm = vec![0u8; 48_000 / 30 * 4];
        writer.write_audio_pcm16(&pcm, frame * 10_000_000 / 30)?;
    }
    writer.finalize()?;
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if size < 10_000 {
        return Err(format!("Encode test MP4 terlalu kecil: {size} byte"));
    }
    println!("Encode test OK {} byte", size);
    Ok(())
}
