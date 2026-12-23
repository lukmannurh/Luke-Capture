use crate::capture::{CaptureBackend, backend_chain};
use crate::geometry::Rect;
use crate::image_buffer::ImageBuffer;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0,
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

fn texture_to_image(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    crop: Rect,
) -> Result<ImageBuffer, String> {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        if crop.x < 0
            || crop.y < 0
            || crop.right() > desc.Width as i32
            || crop.bottom() > desc.Height as i32
        {
            return Err("Area capture berada di luar tekstur sumber".to_string());
        }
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
        let mut staging = None;
        device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .map_err(|error| format!("Tekstur staging gagal dibuat: {error}"))?;
        let staging = staging.ok_or_else(|| "Tekstur staging kosong".to_string())?;
        context.CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|error| format!("Tekstur capture gagal dibaca: {error}"))?;
        let mut bgra = Vec::with_capacity(crop.width as usize * crop.height as usize * 4);
        for y in crop.y..crop.bottom() {
            let row = (mapped.pData as *const u8)
                .add(y as usize * mapped.RowPitch as usize + crop.x as usize * 4);
            bgra.extend_from_slice(std::slice::from_raw_parts(row, crop.width as usize * 4));
        }
        context.Unmap(&staging, 0);
        ImageBuffer::from_bgra_top_down(crop.width, crop.height, &bgra)
            .map_err(|error| error.to_string())
    }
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
                let (device, context) = create_d3d_device()?;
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
    },
    Dxgi {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        duplication: IDXGIOutputDuplication,
        rect: Rect,
        output_rect: Rect,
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
                .map_err(|error| error.to_string())?;
            let win_rect = RECT {
                left: rect.x,
                top: rect.y,
                right: rect.right(),
                bottom: rect.bottom(),
            };
            let monitor = MonitorFromRect(&win_rect, MONITOR_DEFAULTTONEAREST);
            let item: GraphicsCaptureItem = interop
                .CreateForMonitor(monitor)
                .map_err(|error| error.to_string())?;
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
            let size = item.Size().map_err(|error| error.to_string())?;
            let (device, context) = create_d3d_device()?;
            let dxgi_device: IDXGIDevice = device.cast().map_err(|error| error.to_string())?;
            let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)
                .map_err(|error| error.to_string())?;
            let direct_device: IDirect3DDevice =
                inspectable.cast().map_err(|error| error.to_string())?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &direct_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                3,
                size,
            )
            .map_err(|error| error.to_string())?;
            let session = pool
                .CreateCaptureSession(&item)
                .map_err(|error| error.to_string())?;
            let _ = session.SetIsCursorCaptureEnabled(include_cursor);
            session.StartCapture().map_err(|error| error.to_string())?;
            Ok(Self::Wgc {
                device,
                context,
                pool,
                session,
                rect,
                monitor_rect,
            })
        }
    }

    fn open_dxgi(rect: Rect) -> Result<Self, String> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|error| error.to_string())?;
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
                    let output1: IDXGIOutput1 = output.cast().map_err(|error| error.to_string())?;
                    let (device, context) = create_d3d_device()?;
                    let duplication = output1
                        .DuplicateOutput(&device)
                        .map_err(|error| error.to_string())?;
                    return Ok(Self::Dxgi {
                        device,
                        context,
                        duplication,
                        rect,
                        output_rect,
                    });
                }
            }
        }
        Err("Area tidak utuh pada satu output DXGI".to_string())
    }

    pub fn next_frame(&self) -> Result<Option<ImageBuffer>, String> {
        unsafe {
            match self {
                Self::Wgc {
                    device,
                    context,
                    pool,
                    rect,
                    monitor_rect,
                    ..
                } => {
                    let Ok(frame) = pool.TryGetNextFrame() else {
                        return Ok(None);
                    };
                    let result = (|| {
                        let surface = frame.Surface().map_err(|error| error.to_string())?;
                        let access: IDirect3DDxgiInterfaceAccess =
                            surface.cast().map_err(|error| error.to_string())?;
                        let texture: ID3D11Texture2D =
                            access.GetInterface().map_err(|error| error.to_string())?;
                        texture_to_image(
                            device,
                            context,
                            &texture,
                            Rect::new(
                                rect.x - monitor_rect.x,
                                rect.y - monitor_rect.y,
                                rect.width,
                                rect.height,
                            ),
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
                } => {
                    let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                    let mut resource = None;
                    if duplication
                        .AcquireNextFrame(0, &mut info, &mut resource)
                        .is_err()
                    {
                        return Ok(None);
                    }
                    let result = (|| {
                        let resource = resource.ok_or_else(|| "Resource kosong".to_string())?;
                        let texture: ID3D11Texture2D =
                            resource.cast().map_err(|error| error.to_string())?;
                        texture_to_image(
                            device,
                            context,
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
                    result.map(Some)
                }
                Self::Gdi {
                    rect,
                    include_cursor,
                    capture,
                } => capture(*rect, *include_cursor).map(Some),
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
