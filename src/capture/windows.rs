use crate::capture::{CaptureBackend, backend_chain};
use crate::geometry::Rect;
use crate::image_buffer::ImageBuffer;
use std::cell::RefCell;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP,
    D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromRect};
use windows::Win32::System::Registry::*;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{Interface, factory};

/// Error jalur Windows selalu memuat tahap + HRESULT (hardening rc6),
/// bukan hanya pesan generik dari `error.to_string()`.
fn win_error(stage: &str, error: windows::core::Error) -> String {
    format!(
        "{stage}: {error} (HRESULT {})",
        crate::encode::format_hresult(error.code().0)
    )
}

pub fn windows_build_number() -> u32 {
    unsafe {
        let mut buffer = [0u16; 32];
        let mut bytes = (buffer.len() * 2) as u32;
        let result = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            windows::core::w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            windows::core::w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr() as *mut _),
            Some(&mut bytes),
        );
        if result.is_ok() {
            let text = String::from_utf16_lossy(&buffer);
            text.trim_matches('\0').trim().parse().unwrap_or(0)
        } else {
            0
        }
    }
}

pub fn capture_with_fallback(
    rect: Rect,
    include_cursor: bool,
    gdi: impl Fn(Rect) -> Result<ImageBuffer, String>,
) -> Result<(ImageBuffer, CaptureBackend), String> {
    let mut errors = Vec::new();
    for backend in backend_chain(windows_build_number()) {
        let result = match backend {
            CaptureBackend::WindowsGraphicsCapture => capture_wgc(rect, include_cursor),
            CaptureBackend::DxgiDesktopDuplication => capture_dxgi(rect),
            CaptureBackend::GdiBitBlt => gdi(rect),
        };
        match result {
            Ok(image) => return Ok((image, backend)),
            Err(error) => errors.push(format!("{}: {error}", backend.name())),
        }
    }
    Err(errors.join("; "))
}

fn create_d3d_device() -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    unsafe {
        for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
            let mut device = None;
            let mut context = None;
            let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0];
            if D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .is_ok()
                && let (Some(device), Some(context)) = (device, context)
            {
                return Ok((device, context));
            }
        }
    }
    Err("Perangkat Direct3D 11 tidak tersedia".to_string())
}

/// Device D3D11 pada adapter pemilik output DXGI. Memakai device adapter
/// default untuk output di adapter lain membuat DuplicateOutput gagal di
/// mesin multi-GPU/iGPU lama; jalur ini menghindari kegagalan itu.
fn create_d3d_device_for_adapter(
    adapter: &IDXGIAdapter1,
) -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    unsafe {
        let adapter: IDXGIAdapter = adapter
            .cast()
            .map_err(|error| format!("Adapter DXGI gagal: {error}"))?;
        let mut device = None;
        let mut context = None;
        let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0];
        D3D11CreateDevice(
            Some(&adapter),
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|error| format!("Device D3D11 adapter gagal: {error}"))?;
        match (device, context) {
            (Some(device), Some(context)) => Ok((device, context)),
            _ => Err("Device D3D11 adapter kosong".to_string()),
        }
    }
}

/// Info frame BGRA rapat hasil `next_frame_bgra_into`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BgraFrameInfo {
    pub width: u32,
    pub height: u32,
    /// Byte per baris di buffer tujuan (rapat: `width * 4`).
    pub stride: usize,
}

/// Menyalin area crop tekstur BGRA ke pemanggil baris demi baris lewat
/// tekstur staging yang dipakai ulang antar-frame. Ini satu-satunya copy
/// CPU dari GPU; tidak ada buffer BGRA perantara lalu konversi RGBA lagi.
fn copy_texture_rows(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    crop: Rect,
    staging_cache: &RefCell<Option<ID3D11Texture2D>>,
    mut write_row: impl FnMut(usize, &[u8]),
) -> Result<(), String> {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        if crop.x < 0
            || crop.y < 0
            || crop.width == 0
            || crop.height == 0
            || crop.right() > desc.Width as i32
            || crop.bottom() > desc.Height as i32
        {
            return Err("Area capture berada di luar tekstur sumber".to_string());
        }
        let staging = {
            let mut cache = staging_cache.borrow_mut();
            let reusable = cache.as_ref().is_some_and(|existing| {
                let mut existing_desc = D3D11_TEXTURE2D_DESC::default();
                existing.GetDesc(&mut existing_desc);
                existing_desc.Width == desc.Width && existing_desc.Height == desc.Height
            });
            if !reusable {
                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Width: desc.Width,
                    Height: desc.Height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut created = None;
                device
                    .CreateTexture2D(&staging_desc, None, Some(&mut created))
                    .map_err(|error| format!("Tekstur staging gagal dibuat: {error}"))?;
                *cache = Some(created.ok_or_else(|| "Tekstur staging kosong".to_string())?);
            }
            cache
                .as_ref()
                .ok_or_else(|| "Tekstur staging kosong".to_string())?
                .clone()
        };
        context.CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|error| format!("Tekstur capture gagal dibaca: {error}"))?;
        if mapped.pData.is_null() || (mapped.RowPitch as usize) < desc.Width as usize * 4 {
            context.Unmap(&staging, 0);
            return Err("Tekstur capture terpetakan tidak valid".to_string());
        }
        for row_index in 0..crop.height as usize {
            let y = crop.y as usize + row_index;
            let row =
                (mapped.pData as *const u8).add(y * mapped.RowPitch as usize + crop.x as usize * 4);
            write_row(
                row_index,
                std::slice::from_raw_parts(row, crop.width as usize * 4),
            );
        }
        context.Unmap(&staging, 0);
        Ok(())
    }
}

/// Tekstur BGRA -> ImageBuffer RGBA yang dipakai ulang (alokasi dipertahankan
/// antar-frame rekam; hanya tukar channel B/R saat menyalin baris).
fn texture_to_rgba_into(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    crop: Rect,
    staging_cache: &RefCell<Option<ID3D11Texture2D>>,
    out: &mut Option<ImageBuffer>,
) -> Result<(), String> {
    let image = out.get_or_insert_with(|| ImageBuffer {
        width: crop.width,
        height: crop.height,
        rgba: Vec::new(),
    });
    image.width = crop.width;
    image.height = crop.height;
    image
        .rgba
        .resize(crop.width as usize * crop.height as usize * 4, 255);
    let width = crop.width as usize;
    // Pisahkan borrow buffer dari closure penyalin baris.
    let rgba = &mut image.rgba;
    copy_texture_rows(
        device,
        context,
        texture,
        crop,
        staging_cache,
        |row, bgra| {
            let dst = &mut rgba[row * width * 4..(row + 1) * width * 4];
            for (dst_pixel, src_pixel) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(bgra.as_chunks::<4>().0.iter())
            {
                dst_pixel[0] = src_pixel[2];
                dst_pixel[1] = src_pixel[1];
                dst_pixel[2] = src_pixel[0];
                dst_pixel[3] = 255;
            }
        },
    )
}

/// Tekstur BGRA -> buffer BGRA rapat milik pemanggil yang dipakai ulang.
/// Jalur rekam tercepat: buffer ini langsung masuk
/// `encode::bgra_to_nv12_into` / `Nv12FrameCache::convert_bgra` tanpa
/// perantara RGBA sama sekali.
fn texture_to_bgra_into(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    crop: Rect,
    staging_cache: &RefCell<Option<ID3D11Texture2D>>,
    out: &mut Vec<u8>,
) -> Result<BgraFrameInfo, String> {
    let stride = crop.width as usize * 4;
    out.resize(stride * crop.height as usize, 0);
    copy_texture_rows(
        device,
        context,
        texture,
        crop,
        staging_cache,
        |row, bgra| {
            out[row * stride..(row + 1) * stride].copy_from_slice(bgra);
        },
    )?;
    Ok(BgraFrameInfo {
        width: crop.width,
        height: crop.height,
        stride,
    })
}

fn texture_to_image(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    crop: Rect,
) -> Result<ImageBuffer, String> {
    let staging_cache = RefCell::new(None);
    let mut out = None;
    texture_to_rgba_into(device, context, texture, crop, &staging_cache, &mut out)?;
    out.ok_or_else(|| "Gambar capture kosong".to_string())
}

pub fn capture_dxgi(rect: Rect) -> Result<ImageBuffer, String> {
    unsafe {
        let factory: IDXGIFactory1 =
            CreateDXGIFactory1().map_err(|error| format!("DXGI factory gagal: {error}"))?;
        for adapter_index in 0..16 {
            let Ok(adapter) = factory.EnumAdapters1(adapter_index) else {
                break;
            };
            for output_index in 0..16 {
                let Ok(output) = adapter.EnumOutputs(output_index) else {
                    break;
                };
                let Ok(desc) = output.GetDesc() else { continue };
                let output_rect = Rect::new(
                    desc.DesktopCoordinates.left,
                    desc.DesktopCoordinates.top,
                    (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left).max(0) as u32,
                    (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top).max(0) as u32,
                );
                if rect.intersection(output_rect) != Some(rect) {
                    continue;
                }
                let output1: IDXGIOutput1 = output
                    .cast()
                    .map_err(|error| format!("DXGI output tidak mendukung duplikasi: {error}"))?;
                let (device, context) = create_d3d_device_for_adapter(&adapter)?;
                let duplication = output1
                    .DuplicateOutput(&device)
                    .map_err(|error| format!("Desktop Duplication gagal: {error}"))?;
                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource = None;
                duplication
                    .AcquireNextFrame(500, &mut frame_info, &mut resource)
                    .map_err(|error| format!("Frame DXGI tidak tersedia: {error}"))?;
                let result = (|| {
                    let resource = resource.ok_or_else(|| "Resource DXGI kosong".to_string())?;
                    let texture: ID3D11Texture2D = resource
                        .cast()
                        .map_err(|error| format!("Resource DXGI bukan tekstur: {error}"))?;
                    texture_to_image(
                        &device,
                        &context,
                        &texture,
                        Rect::new(
                            rect.x - output_rect.x,
                            rect.y - output_rect.y,
                            rect.width,
                            rect.height,
                        ),
                    )
                })();
                let _ = duplication.ReleaseFrame();
                return result;
            }
        }
    }
    Err("Area tidak berada utuh pada satu output DXGI".to_string())
}

pub fn capture_wgc(rect: Rect, include_cursor: bool) -> Result<ImageBuffer, String> {
    capture_wgc_target(rect, include_cursor, None)
}

pub fn capture_wgc_window(hwnd: HWND, include_cursor: bool) -> Result<ImageBuffer, String> {
    capture_wgc_target(Rect::default(), include_cursor, Some(hwnd))
}

fn capture_wgc_target(
    rect: Rect,
    include_cursor: bool,
    window: Option<HWND>,
) -> Result<ImageBuffer, String> {
    unsafe {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|error| format!("Interop WGC tidak tersedia: {error}"))?;
        let (item, monitor_rect) = if let Some(hwnd) = window {
            let item: GraphicsCaptureItem = interop
                .CreateForWindow(hwnd)
                .map_err(|error| format!("WGC jendela gagal: {error}"))?;
            (item, None)
        } else {
            let win_rect = RECT {
                left: rect.x,
                top: rect.y,
                right: rect.right(),
                bottom: rect.bottom(),
            };
            let monitor: HMONITOR = MonitorFromRect(&win_rect, MONITOR_DEFAULTTONEAREST);
            if monitor.is_invalid() {
                return Err("Monitor WGC tidak ditemukan".to_string());
            }
            let item: GraphicsCaptureItem = interop
                .CreateForMonitor(monitor)
                .map_err(|error| format!("WGC monitor gagal: {error}"))?;
            let mut info = windows::Win32::Graphics::Gdi::MONITORINFO {
                cbSize: std::mem::size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>() as u32,
                ..Default::default()
            };
            if !windows::Win32::Graphics::Gdi::GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Err("Info monitor WGC gagal dibaca".to_string());
            }
            let monitor_rect = Rect::new(
                info.rcMonitor.left,
                info.rcMonitor.top,
                (info.rcMonitor.right - info.rcMonitor.left).max(0) as u32,
                (info.rcMonitor.bottom - info.rcMonitor.top).max(0) as u32,
            );
            if rect.intersection(monitor_rect) != Some(rect) {
                return Err("Area WGC melewati batas monitor".to_string());
            }
            (item, Some(monitor_rect))
        };
        let size = item
            .Size()
            .map_err(|error| format!("Ukuran WGC gagal: {error}"))?;
        let (device, context) = create_d3d_device()?;
        let dxgi_device: IDXGIDevice = device
            .cast()
            .map_err(|error| format!("DXGI device gagal: {error}"))?;
        let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)
            .map_err(|error| format!("Direct3D WinRT device gagal: {error}"))?;
        let direct_device: IDirect3DDevice = inspectable
            .cast()
            .map_err(|error| format!("IDirect3DDevice gagal: {error}"))?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &direct_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )
        .map_err(|error| format!("Frame pool WGC gagal: {error}"))?;
        let session = pool
            .CreateCaptureSession(&item)
            .map_err(|error| format!("Sesi WGC gagal: {error}"))?;
        let _ = session.SetIsCursorCaptureEnabled(include_cursor);
        session
            .StartCapture()
            .map_err(|error| format!("WGC gagal mulai: {error}"))?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let frame = loop {
            if let Ok(frame) = pool.TryGetNextFrame() {
                break frame;
            }
            if std::time::Instant::now() >= deadline {
                let _ = session.Close();
                let _ = pool.Close();
                return Err("Frame WGC tidak tiba dalam 2 detik".to_string());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let result = (|| {
            let surface = frame
                .Surface()
                .map_err(|error| format!("Surface WGC gagal: {error}"))?;
            let access: IDirect3DDxgiInterfaceAccess = surface
                .cast()
                .map_err(|error| format!("Akses DXGI surface gagal: {error}"))?;
            let texture: ID3D11Texture2D = access
                .GetInterface()
                .map_err(|error| format!("Tekstur WGC gagal: {error}"))?;
            let crop = if let Some(monitor_rect) = monitor_rect {
                Rect::new(
                    rect.x - monitor_rect.x,
                    rect.y - monitor_rect.y,
                    rect.width,
                    rect.height,
                )
            } else {
                Rect::new(0, 0, size.Width.max(0) as u32, size.Height.max(0) as u32)
            };
            texture_to_image(&device, &context, &texture, crop)
        })();
        let _ = frame.Close();
        let _ = session.Close();
        let _ = pool.Close();
        result
    }
}

pub enum VideoCaptureSession {
    Wgc {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        pool: Direct3D11CaptureFramePool,
        session: windows::Graphics::Capture::GraphicsCaptureSession,
        rect: Rect,
        monitor_rect: Rect,
        staging: RefCell<Option<ID3D11Texture2D>>,
    },
    Dxgi {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        duplication: IDXGIOutputDuplication,
        rect: Rect,
        output_rect: Rect,
        staging: RefCell<Option<ID3D11Texture2D>>,
    },
    Gdi {
        rect: Rect,
        include_cursor: bool,
        capture: fn(Rect, bool) -> Result<ImageBuffer, String>,
    },
}

impl VideoCaptureSession {
    pub fn open(
        rect: Rect,
        include_cursor: bool,
        gdi: fn(Rect, bool) -> Result<ImageBuffer, String>,
    ) -> Result<(Self, CaptureBackend), String> {
        let mut errors = Vec::new();
        for backend in backend_chain(windows_build_number()) {
            let result = match backend {
                CaptureBackend::WindowsGraphicsCapture => Self::open_wgc(rect, include_cursor),
                CaptureBackend::DxgiDesktopDuplication => Self::open_dxgi(rect),
                CaptureBackend::GdiBitBlt => Ok(Self::Gdi {
                    rect,
                    include_cursor,
                    capture: gdi,
                }),
            };
            match result {
                Ok(session) => return Ok((session, backend)),
                Err(error) => errors.push(format!("{}: {error}", backend.name())),
            }
        }
        Err(errors.join("; "))
    }

    fn open_wgc(rect: Rect, include_cursor: bool) -> Result<Self, String> {
        unsafe {
            let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                .map_err(|error| win_error("Interop WGC tidak tersedia", error))?;
            let win_rect = RECT {
                left: rect.x,
                top: rect.y,
                right: rect.right(),
                bottom: rect.bottom(),
            };
            let monitor = MonitorFromRect(&win_rect, MONITOR_DEFAULTTONEAREST);
            if monitor.is_invalid() {
                return Err("Monitor WGC tidak ditemukan".to_string());
            }
            let item: GraphicsCaptureItem = interop
                .CreateForMonitor(monitor)
                .map_err(|error| win_error("WGC monitor gagal dibuat", error))?;
            let mut info = windows::Win32::Graphics::Gdi::MONITORINFO {
                cbSize: std::mem::size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>() as u32,
                ..Default::default()
            };
            if !windows::Win32::Graphics::Gdi::GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Err("Info monitor gagal".to_string());
            }
            let monitor_rect = Rect::new(
                info.rcMonitor.left,
                info.rcMonitor.top,
                (info.rcMonitor.right - info.rcMonitor.left).max(0) as u32,
                (info.rcMonitor.bottom - info.rcMonitor.top).max(0) as u32,
            );
            if rect.intersection(monitor_rect) != Some(rect) {
                return Err("Area melewati monitor".to_string());
            }
            let size = item
                .Size()
                .map_err(|error| win_error("Ukuran WGC gagal dibaca", error))?;
            let (device, context) = create_d3d_device()?;
            let dxgi_device: IDXGIDevice = device
                .cast()
                .map_err(|error| win_error("DXGI device gagal", error))?;
            let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)
                .map_err(|error| win_error("Direct3D WinRT device gagal", error))?;
            let direct_device: IDirect3DDevice = inspectable
                .cast()
                .map_err(|error| win_error("IDirect3DDevice gagal", error))?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &direct_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                3,
                size,
            )
            .map_err(|error| win_error("Frame pool WGC gagal dibuat", error))?;
            let session = pool
                .CreateCaptureSession(&item)
                .map_err(|error| win_error("Sesi WGC gagal dibuat", error))?;
            if let Err(error) = session.SetIsCursorCaptureEnabled(include_cursor) {
                crate::logging::log(&format!(
                    "WGC cursor capture gagal diatur: {}",
                    win_error("SetIsCursorCaptureEnabled", error)
                ));
            }
            session
                .StartCapture()
                .map_err(|error| win_error("WGC gagal mulai", error))?;
            Ok(Self::Wgc {
                device,
                context,
                pool,
                session,
                rect,
                monitor_rect,
                staging: RefCell::new(None),
            })
        }
    }

    fn open_dxgi(rect: Rect) -> Result<Self, String> {
        unsafe {
            let factory: IDXGIFactory1 =
                CreateDXGIFactory1().map_err(|error| win_error("DXGI factory gagal", error))?;
            for adapter_index in 0..16 {
                let Ok(adapter) = factory.EnumAdapters1(adapter_index) else {
                    break;
                };
                for output_index in 0..16 {
                    let Ok(output) = adapter.EnumOutputs(output_index) else {
                        break;
                    };
                    let Ok(desc) = output.GetDesc() else { continue };
                    let output_rect = Rect::new(
                        desc.DesktopCoordinates.left,
                        desc.DesktopCoordinates.top,
                        (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left).max(0)
                            as u32,
                        (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top).max(0)
                            as u32,
                    );
                    if rect.intersection(output_rect) != Some(rect) {
                        continue;
                    }
                    let output1: IDXGIOutput1 = output.cast().map_err(|error| {
                        win_error("DXGI output tidak mendukung duplikasi", error)
                    })?;
                    let (device, context) = create_d3d_device_for_adapter(&adapter)?;
                    let duplication = output1
                        .DuplicateOutput(&device)
                        .map_err(|error| win_error("Desktop Duplication gagal", error))?;
                    return Ok(Self::Dxgi {
                        device,
                        context,
                        duplication,
                        rect,
                        output_rect,
                        staging: RefCell::new(None),
                    });
                }
            }
        }
        Err("Area tidak utuh pada satu output DXGI".to_string())
    }

    /// Frame berikutnya sebagai ImageBuffer baru. `Ok(None)` berarti
    /// desktop idle (tidak ada frame baru): pemanggil mengirim ulang NV12
    /// terakhir yang sudah dikonversi, bukan mengonversi ulang.
    pub fn next_frame(&self) -> Result<Option<ImageBuffer>, String> {
        let mut out = None;
        if self.next_frame_into(&mut out)? {
            Ok(out)
        } else {
            Ok(None)
        }
    }

    /// Frame berikutnya ke ImageBuffer milik pemanggil yang dipakai ulang
    /// (tanpa alokasi frame baru). Mengembalikan `false` saat idle; isi
    /// `out` tidak berubah sehingga frame terakhir tetap dapat dipakai.
    pub fn next_frame_into(&self, out: &mut Option<ImageBuffer>) -> Result<bool, String> {
        self.next_frame_sink(FrameSink::Rgba(out))
            .map(|info| info.is_some())
    }

    /// Frame berikutnya sebagai BGRA rapat ke buffer pemanggil yang dipakai
    /// ulang: jalur rekam tercepat menuju `Nv12FrameCache::convert_bgra`,
    /// tanpa perantara RGBA. `Ok(None)` berarti idle.
    pub fn next_frame_bgra_into(&self, out: &mut Vec<u8>) -> Result<Option<BgraFrameInfo>, String> {
        self.next_frame_sink(FrameSink::Bgra(out))
    }

    fn next_frame_sink(&self, sink: FrameSink<'_>) -> Result<Option<BgraFrameInfo>, String> {
        unsafe {
            match self {
                Self::Wgc {
                    device,
                    context,
                    pool,
                    rect,
                    monitor_rect,
                    staging,
                    ..
                } => {
                    let Ok(frame) = pool.TryGetNextFrame() else {
                        return Ok(None);
                    };
                    let result = (|| {
                        let surface = frame
                            .Surface()
                            .map_err(|error| win_error("Surface WGC gagal", error))?;
                        let access: IDirect3DDxgiInterfaceAccess = surface
                            .cast()
                            .map_err(|error| win_error("Akses DXGI surface gagal", error))?;
                        let texture: ID3D11Texture2D = access
                            .GetInterface()
                            .map_err(|error| win_error("Tekstur WGC gagal", error))?;
                        sink.write(
                            device,
                            context,
                            &texture,
                            Rect::new(
                                rect.x - monitor_rect.x,
                                rect.y - monitor_rect.y,
                                rect.width,
                                rect.height,
                            ),
                            staging,
                        )
                    })();
                    let _ = frame.Close();
                    result.map(Some)
                }
                Self::Dxgi {
                    device,
                    context,
                    duplication,
                    rect,
                    output_rect,
                    staging,
                } => {
                    let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                    let mut resource = None;
                    match duplication.AcquireNextFrame(0, &mut info, &mut resource) {
                        Ok(()) => {}
                        Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                            // Desktop idle: bukan error, pakai frame terakhir.
                            return Ok(None);
                        }
                        Err(error) => {
                            // ACCESS_LOST/device berubah harus terlihat oleh
                            // pemanggil agar sesi dibuka ulang, bukan idle
                            // selamanya dengan frame beku.
                            return Err(format!(
                                "Desktop Duplication gagal (HRESULT {}): {error}",
                                crate::encode::format_hresult(error.code().0)
                            ));
                        }
                    }
                    if info.AccumulatedFrames == 0 {
                        // Hanya pointer yang bergerak / tidak ada present
                        // baru: perlakukan sebagai idle.
                        let _ = duplication.ReleaseFrame();
                        return Ok(None);
                    }
                    let result = (|| {
                        let resource = resource.ok_or_else(|| "Resource kosong".to_string())?;
                        let texture: ID3D11Texture2D = resource
                            .cast()
                            .map_err(|error| win_error("Resource DXGI bukan tekstur", error))?;
                        sink.write(
                            device,
                            context,
                            &texture,
                            Rect::new(
                                rect.x - output_rect.x,
                                rect.y - output_rect.y,
                                rect.width,
                                rect.height,
                            ),
                            staging,
                        )
                    })();
                    let _ = duplication.ReleaseFrame();
                    result.map(Some)
                }
                Self::Gdi {
                    rect,
                    include_cursor,
                    capture,
                } => {
                    // GDI tidak memberi sinyal idle; selalu frame baru.
                    let image = capture(*rect, *include_cursor)?;
                    let info = BgraFrameInfo {
                        width: image.width,
                        height: image.height,
                        stride: image.width as usize * 4,
                    };
                    match sink {
                        FrameSink::Rgba(out) => *out = Some(image),
                        FrameSink::Bgra(out) => {
                            out.resize(image.rgba.len(), 0);
                            for (dst, src) in out
                                .as_chunks_mut::<4>()
                                .0
                                .iter_mut()
                                .zip(image.rgba.as_chunks::<4>().0.iter())
                            {
                                dst[0] = src[2];
                                dst[1] = src[1];
                                dst[2] = src[0];
                                dst[3] = 255;
                            }
                        }
                    }
                    Ok(Some(info))
                }
            }
        }
    }
}

enum FrameSink<'a> {
    Rgba(&'a mut Option<ImageBuffer>),
    Bgra(&'a mut Vec<u8>),
}

impl FrameSink<'_> {
    fn write(
        self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        texture: &ID3D11Texture2D,
        crop: Rect,
        staging: &RefCell<Option<ID3D11Texture2D>>,
    ) -> Result<BgraFrameInfo, String> {
        match self {
            FrameSink::Rgba(out) => {
                texture_to_rgba_into(device, context, texture, crop, staging, out)?;
                Ok(BgraFrameInfo {
                    width: crop.width,
                    height: crop.height,
                    stride: crop.width as usize * 4,
                })
            }
            FrameSink::Bgra(out) => {
                texture_to_bgra_into(device, context, texture, crop, staging, out)
            }
        }
    }
}

impl Drop for VideoCaptureSession {
    fn drop(&mut self) {
        if let Self::Wgc { pool, session, .. } = self {
            let _ = session.Close();
            let _ = pool.Close();
        }
    }
}
