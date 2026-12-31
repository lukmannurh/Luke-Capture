use crate::capture::{CaptureBackend, backend_chain};
use crate::config::{tr, tr_format};
use crate::geometry::Rect;
use crate::image_buffer::ImageBuffer;
use std::cell::{Cell, RefCell};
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
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MonitorFromRect,
};
use windows::Win32::System::Registry::*;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, GetCursorInfo, GetIconInfo, HICON, ICONINFO,
};
use windows::core::{Interface, factory};

/// Error jalur Windows selalu memuat tahap + HRESULT (hardening rc6),
/// bukan hanya pesan generik dari `error.to_string()`.
fn win_error(stage: &str, error: windows::core::Error) -> String {
    // S140/L-2: `Error` Display sudah memuat `(0x...)`; pakai formatter
    // bersama agar HRESULT tercetak tepat sekali.
    crate::encode::format_stage_hresult_error(stage, &error.to_string(), error.code().0)
}

pub fn windows_build_number() -> u32 {
    // SAFETY: pemanggilan Win32/COM dengan handle milik proses ini; argumen pointer/string valid selama pemanggilan sinkron dan handle dibebaskan berpasangan pada jalur yang sama.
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

/// Gambar kursor sistem ke buffer piksel 4 byte (BGRA atau
/// RGBA) pada posisi layar `rect` (RC8 2.2). DXGI Desktop
/// Duplication tidak pernah menyertakan kursor dan GDI BitBlt
/// juga tidak; WGC memakai IsCursorCaptureEnabled bawaan.
/// Hotspot dikurangkan agar ujung panah tepat di posisi klik.
/// Kegagalan apa pun = kursor dilewati, frame tetap valid.
struct CursorBitmap {
    hotspot_x: i32,
    hotspot_y: i32,
    color: Option<(u32, u32, Vec<u8>)>,
    mask: Option<(u32, u32, Vec<u8>)>,
}

thread_local! {
    /// RC10 S091: cache bitmap kursor per hCursor (dulu
    /// GetIconInfo+GetDIBits+alokasi Vec tiap frame 60x/detik).
    static CURSOR_CACHE: std::cell::RefCell<Option<(isize, std::sync::Arc<CursorBitmap>)>> =
        const { std::cell::RefCell::new(None) };
}

pub fn draw_cursor_into_pixels(
    buffer: &mut [u8],
    width: u32,
    height: u32,
    rect: Rect,
    bgra_order: bool,
) {
    // SAFETY: CURSORINFO/ICONINFO diisi Windows; bitmap dari
    // GetIconInfo dimiliki pemanggil dan selalu di-DeleteObject;
    // GetDIBits menulis ke Vec yang ukurannya dihitung dari
    // dimensi bitmap; semua indeks piksel diperiksa batasnya.
    // SAFETY: see the invariant directly above.
    unsafe {
        let mut info = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut info).is_err()
            || info.flags.0 & CURSOR_SHOWING.0 == 0
            || info.hCursor.is_invalid()
        {
            return;
        }
        let cached = CURSOR_CACHE.with(|cache| {
            let cache = cache.borrow();
            match &*cache {
                Some((handle, bitmap)) if *handle == info.hCursor.0 as isize => {
                    Some(bitmap.clone())
                }
                _ => None,
            }
        });
        let bitmap = match cached {
            Some(bitmap) => bitmap,
            None => {
                let mut icon = ICONINFO::default();
                if GetIconInfo(HICON(info.hCursor.0), &mut icon).is_err() {
                    return;
                }
                let dc = CreateCompatibleDC(None);
                if dc.is_invalid() {
                    cleanup_icon_bitmaps(&icon);
                    return;
                }
                let bitmap = std::sync::Arc::new(CursorBitmap {
                    hotspot_x: icon.xHotspot as i32,
                    hotspot_y: icon.yHotspot as i32,
                    color: read_bitmap_32(dc, icon.hbmColor),
                    mask: read_bitmap_1bpp(dc, icon.hbmMask),
                });
                let _ = DeleteDC(dc);
                cleanup_icon_bitmaps(&icon);
                CURSOR_CACHE.with(|cache| {
                    *cache.borrow_mut() = Some((info.hCursor.0 as isize, bitmap.clone()));
                });
                bitmap
            }
        };
        let origin_x = info.ptScreenPos.x - bitmap.hotspot_x - rect.x;
        let origin_y = info.ptScreenPos.y - bitmap.hotspot_y - rect.y;
        let color = &bitmap.color;
        let mask = &bitmap.mask;
        let (cursor_w, cursor_h, color_pixels) = match color {
            Some((w, h, pixels)) => (*w, *h, Some(pixels.as_slice())),
            None => match mask {
                // Monokrom: mask setinggi 2x (AND di atas, XOR di bawah).
                Some((w, h, _)) => (*w, h / 2, None),
                None => return,
            },
        };
        if cursor_w == 0 || cursor_h == 0 {
            return;
        }
        let has_alpha = color_pixels
            .map(|pixels| pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0))
            .unwrap_or(false);
        for y in 0..cursor_h {
            for x in 0..cursor_w {
                let target_x = origin_x + x as i32;
                let target_y = origin_y + y as i32;
                if target_x < 0
                    || target_y < 0
                    || target_x >= width as i32
                    || target_y >= height as i32
                {
                    continue;
                }
                let (r, g, b, a) = if let Some(pixels) = color_pixels {
                    let index = ((y * cursor_w + x) * 4) as usize;
                    let Some(pixel) = pixels.get(index..index + 4) else {
                        continue;
                    };
                    let alpha = if has_alpha {
                        pixel[3]
                    } else if mask_bit(mask, x, y) {
                        0
                    } else {
                        255
                    };
                    (pixel[2], pixel[1], pixel[0], alpha)
                } else {
                    let and_bit = mask_bit(mask, x, y);
                    let xor_bit = mask_bit(mask, x, y + cursor_h);
                    match (and_bit, xor_bit) {
                        (true, false) => continue,
                        (false, _) => (0, 0, 0, 255),
                        (true, true) => (255, 255, 255, 255),
                    }
                };
                if a == 0 {
                    continue;
                }
                let index = ((target_y as u32 * width + target_x as u32) * 4) as usize;
                let Some(target) = buffer.get_mut(index..index + 4) else {
                    continue;
                };
                let (first, third) = if bgra_order { (b, r) } else { (r, b) };
                let alpha = u32::from(a);
                target[0] = blend_channel(first, target[0], alpha);
                target[1] = blend_channel(g, target[1], alpha);
                target[2] = blend_channel(third, target[2], alpha);
                target[3] = 255;
            }
        }
    }
}

fn blend_channel(source: u8, target: u8, alpha: u32) -> u8 {
    ((u32::from(source) * alpha + u32::from(target) * (255 - alpha)) / 255) as u8
}

fn mask_bit(mask: &Option<(u32, u32, Vec<u8>)>, x: u32, y: u32) -> bool {
    let Some((width, height, bits)) = mask else {
        return false;
    };
    if x >= *width || y >= *height {
        return false;
    }
    let stride = ((*width).div_ceil(32) * 4) as usize;
    let byte = bits.get(y as usize * stride + (x / 8) as usize).copied();
    byte.map(|value| value & (0x80 >> (x % 8)) != 0)
        .unwrap_or(false)
}

// SAFETY: GDI: handle dibuat dan dibebaskan berpasangan di jalur ini; pointer piksel/DIB valid selama pemanggilan sinkron dan ukuran buffer sesuai dimensi bitmap.
unsafe fn cleanup_icon_bitmaps(icon: &ICONINFO) {
    // SAFETY: dipanggil tepat sekali untuk bitmap hasil
    // GetIconInfo yang belum dibebaskan.
    unsafe {
        if !icon.hbmColor.is_invalid() {
            let _ = DeleteObject(icon.hbmColor.into());
        }
        if !icon.hbmMask.is_invalid() {
            let _ = DeleteObject(icon.hbmMask.into());
        }
    }
}

// SAFETY: GDI: handle dibuat dan dibebaskan berpasangan di jalur ini; pointer piksel/DIB valid selama pemanggilan sinkron dan ukuran buffer sesuai dimensi bitmap.
unsafe fn bitmap_dimensions(bitmap: HBITMAP) -> Option<(u32, u32)> {
    // SAFETY: GetObjectW menulis BITMAP ke buffer seukuran
    // struct; handle berasal dari GetIconInfo.
    unsafe {
        if bitmap.is_invalid() {
            return None;
        }
        let mut object = BITMAP::default();
        let written = GetObjectW(
            bitmap.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut object as *mut BITMAP as *mut _),
        );
        if written == 0 || object.bmWidth <= 0 || object.bmHeight == 0 {
            return None;
        }
        Some((object.bmWidth as u32, object.bmHeight.unsigned_abs()))
    }
}

// SAFETY: GDI: handle dibuat dan dibebaskan berpasangan di jalur ini; pointer piksel/DIB valid selama pemanggilan sinkron dan ukuran buffer sesuai dimensi bitmap.
unsafe fn read_bitmap_32(
    dc: windows::Win32::Graphics::Gdi::HDC,
    bitmap: HBITMAP,
) -> Option<(u32, u32, Vec<u8>)> {
    // SAFETY: GetDIBits top-down 32bpp ke Vec w*h*4; dimensi
    // dari GetObjectW dan dibatasi agar tidak meledak.
    unsafe {
        let (width, height) = bitmap_dimensions(bitmap)?;
        if width > 512 || height > 512 {
            return None;
        }
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let lines = GetDIBits(
            dc,
            bitmap,
            0,
            height,
            Some(pixels.as_mut_ptr() as *mut _),
            &mut info,
            DIB_RGB_COLORS,
        );
        if lines == 0 {
            None
        } else {
            Some((width, height, pixels))
        }
    }
}

// SAFETY: GDI: handle dibuat dan dibebaskan berpasangan di jalur ini; pointer piksel/DIB valid selama pemanggilan sinkron dan ukuran buffer sesuai dimensi bitmap.
unsafe fn read_bitmap_1bpp(
    dc: windows::Win32::Graphics::Gdi::HDC,
    bitmap: HBITMAP,
) -> Option<(u32, u32, Vec<u8>)> {
    // SAFETY: GetDIBits top-down 1bpp ke Vec ber-stride DWORD;
    // dimensi dari GetObjectW dan dibatasi.
    unsafe {
        let (width, height) = bitmap_dimensions(bitmap)?;
        if width > 512 || height > 1024 {
            return None;
        }
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 1,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let stride = (width.div_ceil(32) * 4) as usize;
        let mut bits = vec![0u8; stride * height as usize];
        let lines = GetDIBits(
            dc,
            bitmap,
            0,
            height,
            Some(bits.as_mut_ptr() as *mut _),
            &mut info,
            DIB_RGB_COLORS,
        );
        if lines == 0 {
            None
        } else {
            Some((width, height, bits))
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
    // SAFETY: DXGI/D3D11: interface COM dimiliki lokal; tekstur ter-Map hanya dibaca sebelum Unmap pada jalur yang sama.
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
    Err(tr(
        "Perangkat Direct3D 11 tidak tersedia",
        "Direct3D 11 device is not available",
    )
    .to_string())
}

/// Device D3D11 pada adapter pemilik output DXGI. Memakai device adapter
/// default untuk output di adapter lain membuat DuplicateOutput gagal di
/// mesin multi-GPU/iGPU lama; jalur ini menghindari kegagalan itu.
fn create_d3d_device_for_adapter(
    adapter: &IDXGIAdapter1,
) -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    // SAFETY: DXGI/D3D11: interface COM dimiliki lokal; tekstur ter-Map hanya dibaca sebelum Unmap pada jalur yang sama.
    unsafe {
        let adapter: IDXGIAdapter = adapter.cast().map_err(|error| {
            tr_format(
                "Adapter DXGI gagal: {}",
                "DXGI adapter failed: {}",
                &[&error.to_string()],
            )
        })?;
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
        .map_err(|error| {
            tr_format(
                "Device D3D11 adapter gagal: {}",
                "D3D11 adapter device failed: {}",
                &[&error.to_string()],
            )
        })?;
        match (device, context) {
            (Some(device), Some(context)) => Ok((device, context)),
            _ => Err(tr(
                "Device D3D11 adapter kosong",
                "D3D11 adapter device is empty",
            )
            .to_string()),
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
    // SAFETY: DXGI/D3D11: interface COM dimiliki lokal; tekstur ter-Map hanya dibaca sebelum Unmap pada jalur yang sama.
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
            return Err(tr(
                "Area capture berada di luar tekstur sumber",
                "Capture area is outside the source texture",
            )
            .to_string());
        }
        // RC9: staging hanya sebesar area crop (bukan tekstur
        // penuh), copy GPU per frame jauh lebih kecil untuk
        // rekam area di iGPU lama.
        let staging = {
            let mut cache = staging_cache.borrow_mut();
            let reusable = cache.as_ref().is_some_and(|existing| {
                let mut existing_desc = D3D11_TEXTURE2D_DESC::default();
                existing.GetDesc(&mut existing_desc);
                existing_desc.Width == crop.width && existing_desc.Height == crop.height
            });
            if !reusable {
                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Width: crop.width,
                    Height: crop.height,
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
                    .map_err(|error| {
                        tr_format(
                            "Tekstur staging gagal dibuat: {}",
                            "Failed to create staging texture: {}",
                            &[&error.to_string()],
                        )
                    })?;
                *cache = Some(created.ok_or_else(|| {
                    tr("Tekstur staging kosong", "Staging texture is empty").to_string()
                })?);
            }
            cache
                .as_ref()
                .ok_or_else(|| {
                    tr("Tekstur staging kosong", "Staging texture is empty").to_string()
                })?
                .clone()
        };
        let source_box = D3D11_BOX {
            left: crop.x as u32,
            top: crop.y as u32,
            front: 0,
            right: crop.right() as u32,
            bottom: crop.bottom() as u32,
            back: 1,
        };
        context.CopySubresourceRegion(&staging, 0, 0, 0, 0, texture, 0, Some(&source_box));
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|error| {
                tr_format(
                    "Tekstur capture gagal dibaca: {}",
                    "Failed to read capture texture: {}",
                    &[&error.to_string()],
                )
            })?;
        if mapped.pData.is_null() || (mapped.RowPitch as usize) < crop.width as usize * 4 {
            context.Unmap(&staging, 0);
            return Err(tr(
                "Tekstur capture terpetakan tidak valid",
                "Mapped capture texture is invalid",
            )
            .to_string());
        }
        for row_index in 0..crop.height as usize {
            let row = (mapped.pData as *const u8).add(row_index * mapped.RowPitch as usize);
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
    out.ok_or_else(|| tr("Gambar capture kosong", "Capture image is empty").to_string())
}

pub fn capture_dxgi(rect: Rect) -> Result<ImageBuffer, String> {
    // SAFETY: DXGI/D3D11: interface COM dimiliki lokal; tekstur ter-Map hanya dibaca sebelum Unmap pada jalur yang sama.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|error| {
            tr_format(
                "DXGI factory gagal: {}",
                "DXGI factory failed: {}",
                &[&error.to_string()],
            )
        })?;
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
                let output1: IDXGIOutput1 = output.cast().map_err(|error| {
                    tr_format(
                        "DXGI output tidak mendukung duplikasi: {}",
                        "DXGI output does not support duplication: {}",
                        &[&error.to_string()],
                    )
                })?;
                let (device, context) = create_d3d_device_for_adapter(&adapter)?;
                let duplication = output1.DuplicateOutput(&device).map_err(|error| {
                    tr_format(
                        "Desktop Duplication gagal: {}",
                        "Desktop Duplication failed: {}",
                        &[&error.to_string()],
                    )
                })?;
                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource = None;
                duplication
                    .AcquireNextFrame(500, &mut frame_info, &mut resource)
                    .map_err(|error| {
                        tr_format(
                            "Frame DXGI tidak tersedia: {}",
                            "DXGI frame is not available: {}",
                            &[&error.to_string()],
                        )
                    })?;
                let result = (|| {
                    let resource = resource.ok_or_else(|| {
                        tr("Resource DXGI kosong", "DXGI resource is empty").to_string()
                    })?;
                    let texture: ID3D11Texture2D = resource.cast().map_err(|error| {
                        tr_format(
                            "Resource DXGI bukan tekstur: {}",
                            "DXGI resource is not a texture: {}",
                            &[&error.to_string()],
                        )
                    })?;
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
    Err(tr(
        "Area tidak berada utuh pada satu output DXGI",
        "Area does not lie entirely within a single DXGI output",
    )
    .to_string())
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
    // SAFETY: pemanggilan Win32/COM dengan handle milik proses ini; argumen pointer/string valid selama pemanggilan sinkron dan handle dibebaskan berpasangan pada jalur yang sama.
    unsafe {
        let interop =
            factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(|error| {
                tr_format(
                    "Interop WGC tidak tersedia: {}",
                    "WGC interop is not available: {}",
                    &[&error.to_string()],
                )
            })?;
        let (item, monitor_rect) = if let Some(hwnd) = window {
            let item: GraphicsCaptureItem = interop.CreateForWindow(hwnd).map_err(|error| {
                tr_format(
                    "WGC jendela gagal: {}",
                    "WGC window failed: {}",
                    &[&error.to_string()],
                )
            })?;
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
                return Err(tr("Monitor WGC tidak ditemukan", "WGC monitor not found").to_string());
            }
            let item: GraphicsCaptureItem = interop.CreateForMonitor(monitor).map_err(|error| {
                tr_format(
                    "WGC monitor gagal: {}",
                    "WGC monitor failed: {}",
                    &[&error.to_string()],
                )
            })?;
            let mut info = windows::Win32::Graphics::Gdi::MONITORINFO {
                cbSize: std::mem::size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>() as u32,
                ..Default::default()
            };
            if !windows::Win32::Graphics::Gdi::GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Err(tr(
                    "Info monitor WGC gagal dibaca",
                    "Failed to read WGC monitor info",
                )
                .to_string());
            }
            let monitor_rect = Rect::new(
                info.rcMonitor.left,
                info.rcMonitor.top,
                (info.rcMonitor.right - info.rcMonitor.left).max(0) as u32,
                (info.rcMonitor.bottom - info.rcMonitor.top).max(0) as u32,
            );
            if rect.intersection(monitor_rect) != Some(rect) {
                return Err(tr(
                    "Area WGC melewati batas monitor",
                    "WGC area extends beyond the monitor bounds",
                )
                .to_string());
            }
            (item, Some(monitor_rect))
        };
        let size = item.Size().map_err(|error| {
            tr_format(
                "Ukuran WGC gagal: {}",
                "WGC size failed: {}",
                &[&error.to_string()],
            )
        })?;
        let (device, context) = create_d3d_device()?;
        let dxgi_device: IDXGIDevice = device.cast().map_err(|error| {
            tr_format(
                "DXGI device gagal: {}",
                "DXGI device failed: {}",
                &[&error.to_string()],
            )
        })?;
        let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device).map_err(|error| {
            tr_format(
                "Direct3D WinRT device gagal: {}",
                "Direct3D WinRT device failed: {}",
                &[&error.to_string()],
            )
        })?;
        let direct_device: IDirect3DDevice = inspectable.cast().map_err(|error| {
            tr_format(
                "IDirect3DDevice gagal: {}",
                "IDirect3DDevice failed: {}",
                &[&error.to_string()],
            )
        })?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &direct_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )
        .map_err(|error| {
            tr_format(
                "Frame pool WGC gagal: {}",
                "WGC frame pool failed: {}",
                &[&error.to_string()],
            )
        })?;
        let session = pool.CreateCaptureSession(&item).map_err(|error| {
            tr_format(
                "Sesi WGC gagal: {}",
                "WGC session failed: {}",
                &[&error.to_string()],
            )
        })?;
        let _ = session.SetIsCursorCaptureEnabled(include_cursor);
        session.StartCapture().map_err(|error| {
            tr_format(
                "WGC gagal mulai: {}",
                "WGC failed to start: {}",
                &[&error.to_string()],
            )
        })?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let frame = loop {
            if let Ok(frame) = pool.TryGetNextFrame() {
                break frame;
            }
            if std::time::Instant::now() >= deadline {
                let _ = session.Close();
                let _ = pool.Close();
                return Err(tr(
                    "Frame WGC tidak tiba dalam 2 detik",
                    "WGC frame did not arrive within 2 seconds",
                )
                .to_string());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let result = (|| {
            let surface = frame.Surface().map_err(|error| {
                tr_format(
                    "Surface WGC gagal: {}",
                    "WGC surface failed: {}",
                    &[&error.to_string()],
                )
            })?;
            let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(|error| {
                tr_format(
                    "Akses DXGI surface gagal: {}",
                    "DXGI surface access failed: {}",
                    &[&error.to_string()],
                )
            })?;
            let texture: ID3D11Texture2D = access.GetInterface().map_err(|error| {
                tr_format(
                    "Tekstur WGC gagal: {}",
                    "WGC texture failed: {}",
                    &[&error.to_string()],
                )
            })?;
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


enum SessionInner {
    Wgc {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        pool: Direct3D11CaptureFramePool,
        session: windows::Graphics::Capture::GraphicsCaptureSession,
        rect: Rect,
        monitor_rect: Rect,
        staging: RefCell<Option<ID3D11Texture2D>>,
        /// SetIsCursorCaptureEnabled gagal: gambar kursor manual
        /// (fallback GDI) sesudah frame ditulis.
        manual_cursor: bool,
        /// Consecutive TryGetNextFrame errors for THIS session only.
        /// A process-global counter let one session reset or trip
        /// another session's reopen threshold (S0366/S0367).
        consecutive_errors: Cell<u32>,
    },
    Dxgi {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        duplication: IDXGIOutputDuplication,
        rect: Rect,
        output_rect: Rect,
        staging: RefCell<Option<ID3D11Texture2D>>,
        include_cursor: bool,
    },
    Gdi {
        rect: Rect,
        include_cursor: bool,
        capture: fn(Rect, bool) -> Result<ImageBuffer, String>,
    },
}

/// Sesi capture video dengan reopen otomatis RC9: menyimpan
/// parameter pembukaan agar ACCESS_LOST dapat membuka ulang
/// sesi yang sama tanpa campur tangan pemanggil.
pub struct VideoCaptureSession {
    inner: Option<SessionInner>,
    rect: Rect,
    include_cursor: bool,
    gdi: fn(Rect, bool) -> Result<ImageBuffer, String>,
    backend: CaptureBackend,
    reopen_count: u32,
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
                CaptureBackend::DxgiDesktopDuplication => Self::open_dxgi(rect, include_cursor),
                CaptureBackend::GdiBitBlt => Ok(SessionInner::Gdi {
                    rect,
                    include_cursor,
                    capture: gdi,
                }),
            };
            match result {
                Ok(inner) => {
                    return Ok((
                        Self {
                            inner: Some(inner),
                            rect,
                            include_cursor,
                            gdi,
                            backend,
                            reopen_count: 0,
                        },
                        backend,
                    ));
                }
                Err(error) => errors.push(format!("{}: {error}", backend.name())),
            }
        }
        Err(errors.join("; "))
    }

    pub fn backend(&self) -> CaptureBackend {
        self.backend
    }

    pub fn reopen_count(&self) -> u32 {
        self.reopen_count
    }

    /// RC9 M1/S052: buka ulang sesi sesudah ACCESS_LOST (lock
    /// layar, UAC, ganti resolusi/monitor). Dicoba beberapa kali
    /// dengan jeda naik karena desktop baru biasanya butuh
    /// sesaat; backend boleh turun (WGC->DXGI->GDI) mengikuti
    /// rantai yang sama dengan pembukaan awal.
    fn reopen(&mut self) -> Result<(), String> {
        let mut last_error = String::new();
        for attempt in 0..4 {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(150 * attempt));
            }
            match Self::open(self.rect, self.include_cursor, self.gdi) {
                Ok((session, backend)) => {
                    crate::logging::log(&format!(
                        "capture: sesi dibuka ulang sesudah ACCESS_LOST (percobaan {}, backend {})",
                        attempt + 1,
                        backend.name()
                    ));
                    let mut session = session;
                    self.inner = session.inner.take();
                    self.backend = backend;
                    self.reopen_count += 1;
                    return Ok(());
                }
                Err(error) => last_error = error,
            }
        }
        Err(tr_format(
            "Sesi capture hilang (ACCESS_LOST) dan gagal dibuka ulang: {}",
            "Capture session was lost (ACCESS_LOST) and could not be reopened: {}",
            &[&last_error],
        ))
    }

    fn open_wgc(rect: Rect, include_cursor: bool) -> Result<SessionInner, String> {
        // SAFETY: Win32 UI/shell: handle milik proses ini atau diterima dari OS selama pemanggilan; string UTF-16 null-terminated dan hidup selama pemanggilan sinkron.
        unsafe {
            let interop =
                factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(|error| {
                    win_error(
                        tr("Interop WGC tidak tersedia", "WGC interop is not available"),
                        error,
                    )
                })?;
            let win_rect = RECT {
                left: rect.x,
                top: rect.y,
                right: rect.right(),
                bottom: rect.bottom(),
            };
            let monitor = MonitorFromRect(&win_rect, MONITOR_DEFAULTTONEAREST);
            if monitor.is_invalid() {
                return Err(tr("Monitor WGC tidak ditemukan", "WGC monitor not found").to_string());
            }
            let item: GraphicsCaptureItem = interop.CreateForMonitor(monitor).map_err(|error| {
                win_error(
                    tr("WGC monitor gagal dibuat", "Failed to create WGC monitor"),
                    error,
                )
            })?;
            let mut info = windows::Win32::Graphics::Gdi::MONITORINFO {
                cbSize: std::mem::size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>() as u32,
                ..Default::default()
            };
            if !windows::Win32::Graphics::Gdi::GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Err(tr("Info monitor gagal", "Failed to get monitor info").to_string());
            }
            let monitor_rect = Rect::new(
                info.rcMonitor.left,
                info.rcMonitor.top,
                (info.rcMonitor.right - info.rcMonitor.left).max(0) as u32,
                (info.rcMonitor.bottom - info.rcMonitor.top).max(0) as u32,
            );
            if rect.intersection(monitor_rect) != Some(rect) {
                return Err(
                    tr("Area melewati monitor", "Area extends beyond the monitor").to_string(),
                );
            }
            let size = item.Size().map_err(|error| {
                win_error(
                    tr("Ukuran WGC gagal dibaca", "Failed to read WGC size"),
                    error,
                )
            })?;
            let (device, context) = create_d3d_device()?;
            let dxgi_device: IDXGIDevice = device
                .cast()
                .map_err(|error| win_error(tr("DXGI device gagal", "DXGI device failed"), error))?;
            let inspectable =
                CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device).map_err(|error| {
                    win_error(
                        tr(
                            "Direct3D WinRT device gagal",
                            "Direct3D WinRT device failed",
                        ),
                        error,
                    )
                })?;
            let direct_device: IDirect3DDevice = inspectable.cast().map_err(|error| {
                win_error(tr("IDirect3DDevice gagal", "IDirect3DDevice failed"), error)
            })?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &direct_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                3,
                size,
            )
            .map_err(|error| {
                win_error(
                    tr(
                        "Frame pool WGC gagal dibuat",
                        "Failed to create WGC frame pool",
                    ),
                    error,
                )
            })?;
            let session = pool.CreateCaptureSession(&item).map_err(|error| {
                win_error(
                    tr("Sesi WGC gagal dibuat", "Failed to create WGC session"),
                    error,
                )
            })?;
            let mut manual_cursor = false;
            if let Err(error) = session.SetIsCursorCaptureEnabled(include_cursor) {
                crate::logging::log(&format!(
                    "WGC cursor capture gagal diatur: {}; fallback gambar kursor manual",
                    win_error("SetIsCursorCaptureEnabled", error)
                ));
                manual_cursor = include_cursor;
            }
            session
                .StartCapture()
                .map_err(|error| win_error(tr("WGC gagal mulai", "WGC failed to start"), error))?;
            Ok(SessionInner::Wgc {
                device,
                context,
                pool,
                session,
                rect,
                monitor_rect,
                staging: RefCell::new(None),
                manual_cursor,
                consecutive_errors: Cell::new(0),
            })
        }
    }

    fn open_dxgi(rect: Rect, include_cursor: bool) -> Result<SessionInner, String> {
        // SAFETY: DXGI/D3D11: interface COM dimiliki lokal; tekstur ter-Map hanya dibaca sebelum Unmap pada jalur yang sama.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|error| {
                win_error(tr("DXGI factory gagal", "DXGI factory failed"), error)
            })?;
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
                        win_error(
                            tr(
                                "DXGI output tidak mendukung duplikasi",
                                "DXGI output does not support duplication",
                            ),
                            error,
                        )
                    })?;
                    let (device, context) = create_d3d_device_for_adapter(&adapter)?;
                    let duplication = output1.DuplicateOutput(&device).map_err(|error| {
                        win_error(
                            tr("Desktop Duplication gagal", "Desktop Duplication failed"),
                            error,
                        )
                    })?;
                    return Ok(SessionInner::Dxgi {
                        device,
                        context,
                        duplication,
                        rect,
                        output_rect,
                        staging: RefCell::new(None),
                        include_cursor,
                    });
                }
            }
        }
        Err(tr(
            "Area tidak utuh pada satu output DXGI",
            "Area does not lie entirely within a single DXGI output",
        )
        .to_string())
    }

    /// Frame berikutnya sebagai ImageBuffer baru. `Ok(None)` berarti
    /// desktop idle (tidak ada frame baru): pemanggil mengirim ulang NV12
    /// terakhir yang sudah dikonversi, bukan mengonversi ulang.
    pub fn next_frame(&mut self) -> Result<Option<ImageBuffer>, String> {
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
    pub fn next_frame_into(&mut self, out: &mut Option<ImageBuffer>) -> Result<bool, String> {
        self.next_frame_sink(FrameSink::Rgba(out))
            .map(|info| info.is_some())
    }

    /// Frame berikutnya sebagai BGRA rapat ke buffer pemanggil yang dipakai
    /// ulang: jalur rekam tercepat menuju `Nv12FrameCache::convert_bgra`,
    /// tanpa perantara RGBA. `Ok(None)` berarti idle.
    pub fn next_frame_bgra_into(
        &mut self,
        out: &mut Vec<u8>,
    ) -> Result<Option<BgraFrameInfo>, String> {
        self.next_frame_sink(FrameSink::Bgra(out))
    }

    fn next_frame_sink(
        &mut self,
        mut sink: FrameSink<'_>,
    ) -> Result<Option<BgraFrameInfo>, String> {
        let result = self.next_frame_sink_inner(&mut sink);
        match result {
            Err(error) if is_access_lost(&error) => {
                // M1/S052: jangan freeze frame selamanya. Buka
                // ulang sesi; sukses = idle satu slot (frame
                // terakhir dipakai), gagal = error jelas ke
                // pemanggil agar rekaman berhenti aman.
                crate::logging::log(&format!(
                    "capture: ACCESS_LOST terdeteksi ({error}), membuka ulang sesi"
                ));
                self.reopen()?;
                Ok(None)
            }
            other => other,
        }
    }

    fn next_frame_sink_inner(
        &self,
        sink: &mut FrameSink<'_>,
    ) -> Result<Option<BgraFrameInfo>, String> {
        // SAFETY: DXGI/D3D11: interface COM dimiliki lokal; tekstur ter-Map hanya dibaca sebelum Unmap pada jalur yang sama.
        unsafe {
            match &self.inner {
                Some(SessionInner::Wgc {
                    device,
                    context,
                    pool,
                    rect,
                    monitor_rect,
                    staging,
                    manual_cursor,
                    consecutive_errors,
                    ..
                }) => {
                    // RC10 H-5: error TryGetNextFrame = sesi mati
                    // (ACCESS_LOST dsb), BUKAN idle. Dulu ditelan
                    // sebagai Ok(None) sehingga frame membeku
                    // selamanya tanpa reopen.
                    let frame = match pool.TryGetNextFrame() {
                        Ok(frame) => {
                            consecutive_errors.set(0);
                            frame
                        }
                        // Null frame (desktop idle) dipetakan
                        // windows crate menjadi E_POINTER.
                        Err(error) if error.code().0 == 0x80004003u32 as i32 => {
                            return Ok(None);
                        }
                        Err(error) => {
                            // Error lain beruntun = sesi mati:
                            // propagasikan agar reopen() jalan,
                            // bukan idle membeku selamanya.
                            let count = consecutive_errors.get().saturating_add(1);
                            consecutive_errors.set(count);
                            if crate::capture::wgc_consecutive_error_limit_reached(count) {
                                consecutive_errors.set(0);
                                return Err(tr_format(
                                    "WGC TryGetNextFrame gagal (HRESULT {}): {}",
                                    "WGC TryGetNextFrame failed (HRESULT {}): {}",
                                    &[
                                        &crate::encode::format_hresult(error.code().0),
                                        &crate::encode::strip_hresult_tokens(&error.to_string()),
                                    ],
                                ));
                            }
                            return Ok(None);
                        }
                    };
                    let result = (|| {
                        let surface = frame.Surface().map_err(|error| {
                            win_error(tr("Surface WGC gagal", "WGC surface failed"), error)
                        })?;
                        let access: IDirect3DDxgiInterfaceAccess =
                            surface.cast().map_err(|error| {
                                win_error(
                                    tr("Akses DXGI surface gagal", "DXGI surface access failed"),
                                    error,
                                )
                            })?;
                        let texture: ID3D11Texture2D = access.GetInterface().map_err(|error| {
                            win_error(tr("Tekstur WGC gagal", "WGC texture failed"), error)
                        })?;
                        let info = sink.write(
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
                        )?;
                        if *manual_cursor {
                            sink.draw_cursor(*rect);
                        }
                        Ok(info)
                    })();
                    let _ = frame.Close();
                    result.map(Some)
                }
                Some(SessionInner::Dxgi {
                    device,
                    context,
                    duplication,
                    rect,
                    output_rect,
                    staging,
                    include_cursor,
                }) => {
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
                            return Err(tr_format(
                                "Desktop Duplication gagal (HRESULT {}): {}",
                                "Desktop Duplication failed (HRESULT {}): {}",
                                &[
                                    &crate::encode::format_hresult(error.code().0),
                                    &crate::encode::strip_hresult_tokens(&error.to_string()),
                                ],
                            ));
                        }
                    }
                    if info.AccumulatedFrames == 0 && !*include_cursor {
                        // Hanya pointer yang bergerak / tidak ada present
                        // baru: perlakukan sebagai idle.
                        let _ = duplication.ReleaseFrame();
                        return Ok(None);
                    }
                    // RC8 2.2: update pointer-saja tetap menghasilkan
                    // frame bila kursor ditampilkan, lalu kursor
                    // digambar manual (duplikasi tidak menyertakannya).
                    let result = (|| {
                        let resource = resource.ok_or_else(|| {
                            tr("Resource kosong", "Resource is empty").to_string()
                        })?;
                        let texture: ID3D11Texture2D = resource.cast().map_err(|error| {
                            win_error(
                                tr(
                                    "Resource DXGI bukan tekstur",
                                    "DXGI resource is not a texture",
                                ),
                                error,
                            )
                        })?;
                        let frame_info = sink.write(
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
                        )?;
                        if *include_cursor {
                            sink.draw_cursor(*rect);
                        }
                        Ok(frame_info)
                    })();
                    let _ = duplication.ReleaseFrame();
                    result.map(Some)
                }
                Some(SessionInner::Gdi {
                    rect,
                    include_cursor,
                    capture,
                }) => {
                    // GDI tidak memberi sinyal idle; selalu frame baru.
                    let image = capture(*rect, *include_cursor)?;
                    let info = BgraFrameInfo {
                        width: image.width,
                        height: image.height,
                        stride: image.width as usize * 4,
                    };
                    match sink {
                        FrameSink::Rgba(out) => **out = Some(image),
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
                None => Err(tr(
                    "Sesi capture sudah ditutup",
                    "Capture session is already closed",
                )
                .to_string()),
            }
        }
    }
}

/// ACCESS_LOST / device removed / device reset: sesi duplikasi
/// tidak valid lagi dan wajib dibuka ulang. Dicocokkan dari
/// HRESULT pada pesan error jalur capture.
fn is_access_lost(error: &str) -> bool {
    // DXGI_ERROR_ACCESS_LOST 0x887A0026, DEVICE_REMOVED
    // 0x887A0005, DEVICE_RESET 0x887A0007, DEVICE_HUNG 0x887A0006.
    ["0x887A0026", "0x887A0005", "0x887A0007", "0x887A0006"]
        .iter()
        .any(|code| error.contains(code))
}

enum FrameSink<'a> {
    Rgba(&'a mut Option<ImageBuffer>),
    Bgra(&'a mut Vec<u8>),
}

impl FrameSink<'_> {
    fn draw_cursor(&mut self, rect: Rect) {
        match self {
            FrameSink::Rgba(out) => {
                if let Some(image) = out.as_mut() {
                    let (width, height) = (image.width, image.height);
                    draw_cursor_into_pixels(&mut image.rgba, width, height, rect, false);
                }
            }
            FrameSink::Bgra(out) => {
                draw_cursor_into_pixels(out, rect.width, rect.height, rect, true);
            }
        }
    }

    fn write(
        &mut self,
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
        if let Some(SessionInner::Wgc { pool, session, .. }) = &self.inner {
            let _ = session.Close();
            let _ = pool.Close();
        }
    }
}
