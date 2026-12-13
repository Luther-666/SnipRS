use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_OUTDUPL_FRAME_INFO, IDXGIDevice, IDXGIFactory1, IDXGIOutput1,
    IDXGIResource,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ,
    HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, ReleaseDC, SRCCOPY,
    SelectObject,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetCursorPos, GetSystemMetrics, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, IsIconic, IsWindowVisible, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WS_EX_TOOLWINDOW,
};
use windows::core::{IInspectable, Interface, factory};

use crate::error::{SnipError, SnipResult};
use crate::image_buf::ImageBuf;
use crate::raster::RectI;

#[derive(Clone, Copy, Debug)]
pub struct VirtualScreen {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug)]
pub struct WindowTarget {
    pub rect: RectI,
    pub title: String,
}

/// Enable Per-Monitor DPI v2 awareness (safe no-op if already set by app.manifest).
pub fn enable_per_monitor_dpi() {
    // SAFETY: Standard Win32 DPI initialization with a documented constant handle.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

pub fn virtual_screen_bounds() -> VirtualScreen {
    // SAFETY: GetSystemMetrics with SM_*VIRTUALSCREEN constants has no preconditions.
    unsafe {
        VirtualScreen {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

/// RAII wrapper for a Win32 screen DC acquired via `GetDC(None)`.
struct ScreenDc(HDC);

impl Drop for ScreenDc {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Paired with GetDC(None).
            unsafe {
                let _ = ReleaseDC(None, self.0);
            }
        }
    }
}

/// RAII wrapper for a memory DC created via `CreateCompatibleDC`.
struct MemDc(HDC);

impl Drop for MemDc {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Paired with CreateCompatibleDC.
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

/// RAII wrapper for a GDI `HBITMAP`.
struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Owned HBITMAP created by CreateDIBSection.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0.0));
            }
        }
    }
}

/// Tier 1 (Zero GPU init): Capture via pure Win32 GDI `BitBlt`.
/// Tries `SRCCOPY | CAPTUREBLT` first, then falls back to `SRCCOPY` alone.
fn capture_rect_gdi(x: i32, y: i32, width: i32, height: i32) -> SnipResult<ImageBuf> {
    if width <= 0 || height <= 0 {
        return Err(SnipError::EmptyCapture);
    }

    // SAFETY: All GDI handles are checked and released deterministically via Drop guards.
    unsafe {
        let screen_dc_raw = GetDC(None);
        if screen_dc_raw.is_invalid() {
            return Err(SnipError::Win32("GetDC(NULL)", 0));
        }
        let screen_dc = ScreenDc(screen_dc_raw);

        let mem_dc_raw = CreateCompatibleDC(screen_dc.0);
        if mem_dc_raw.is_invalid() {
            return Err(SnipError::Win32("CreateCompatibleDC", 0));
        }
        let mem_dc = MemDc(mem_dc_raw);

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // negative height => top-down DIB matching ImageBuf
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default()],
        };

        let mut bits: *mut c_void = ptr::null_mut();
        let hbm_raw = CreateDIBSection(mem_dc.0, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .map_err(|e| SnipError::Win32("CreateDIBSection", e.code().0 as u32))?;
        if hbm_raw.is_invalid() || bits.is_null() {
            return Err(SnipError::Win32("CreateDIBSection(null)", 0));
        }
        let hbm = OwnedBitmap(hbm_raw);

        let prev = SelectObject(mem_dc.0, HGDIOBJ(hbm.0.0));
        let blt_res = BitBlt(
            mem_dc.0,
            0,
            0,
            width,
            height,
            screen_dc.0,
            x,
            y,
            SRCCOPY | CAPTUREBLT,
        )
        .or_else(|_| BitBlt(mem_dc.0, 0, 0, width, height, screen_dc.0, x, y, SRCCOPY));
        SelectObject(mem_dc.0, prev);
        blt_res.map_err(|e| SnipError::Win32("BitBlt", e.code().0 as u32))?;

        let byte_len = (width as usize) * (height as usize) * 4;
        let src_slice = std::slice::from_raw_parts(bits.cast::<u8>(), byte_len);
        let mut bgra = src_slice.to_vec();
        // GDI BitBlt leaves alpha undefined/0 on standard windows; normalize opaque desktop pixels.
        for px in bgra.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        ImageBuf::from_bgra(width as u32, height as u32, bgra)
    }
}

fn create_temp_d3d11_device(
    adapter: Option<&windows::Win32::Graphics::Dxgi::IDXGIAdapter>,
) -> SnipResult<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    let driver = if adapter.is_some() {
        windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN
    } else {
        D3D_DRIVER_TYPE_HARDWARE
    };
    // SAFETY: Standard D3D11CreateDevice with BGRA support for WGC/DXGI single-frame snapshot.
    let res = unsafe {
        D3D11CreateDevice(
            adapter,
            driver,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    };
    if res.is_err() && adapter.is_none() {
        // SAFETY: WARP software fallback when no hardware adapter is available.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| SnipError::Win32("D3D11CreateDevice(WARP)", e.code().0 as u32))?;
        }
    } else {
        res.map_err(|e| SnipError::Win32("D3D11CreateDevice", e.code().0 as u32))?;
    }
    let dev = device.ok_or(SnipError::Win32("D3D11CreateDevice(null)", 0))?;
    let ctx = context.ok_or(SnipError::Win32("D3D11CreateDevice(ctx)", 0))?;
    Ok((dev, ctx))
}

fn copy_d3d11_texture_to_image(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    tex: &ID3D11Texture2D,
) -> SnipResult<ImageBuf> {
    // SAFETY: Staging texture created with CPU_ACCESS_READ on the same D3D11 device; always unmapped.
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        if desc.Width == 0 || desc.Height == 0 {
            return Err(SnipError::EmptyCapture);
        }
        let mut staging_desc = desc;
        staging_desc.Usage = D3D11_USAGE_STAGING;
        staging_desc.BindFlags = 0;
        staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        staging_desc.MiscFlags = 0;
        staging_desc.MipLevels = 1;
        staging_desc.ArraySize = 1;

        let mut staging: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .map_err(|e| SnipError::Win32("CreateTexture2D(staging)", e.code().0 as u32))?;
        let staging = staging.ok_or(SnipError::Win32("CreateTexture2D(null)", 0))?;

        context.CopyResource(&staging, tex);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| SnipError::Win32("ID3D11DeviceContext::Map", e.code().0 as u32))?;

        let w = desc.Width as usize;
        let h = desc.Height as usize;
        let row_bytes = w * 4;
        let pitch = mapped.RowPitch as usize;
        let mut bgra = vec![0u8; row_bytes * h];
        let src_base = mapped.pData.cast::<u8>();
        for row in 0..h {
            let src_row = std::slice::from_raw_parts(src_base.add(row * pitch), row_bytes);
            let dst_off = row * row_bytes;
            bgra[dst_off..dst_off + row_bytes].copy_from_slice(src_row);
        }
        context.Unmap(&staging, 0);

        for px in bgra.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        ImageBuf::from_bgra(desc.Width, desc.Height, bgra)
    }
}

/// Tier 2 (Modern Win11 / Protected DWM): DXGI Desktop Duplication (`IDXGIOutput1::DuplicateOutput`).
/// Captures a single monitor output into `ImageBuf`, then immediately drops the D3D11/DXGI objects.
fn capture_monitor_dxgi(target_monitor: Option<HMONITOR>) -> SnipResult<(RectI, ImageBuf)> {
    // SAFETY: Standard DXGI factory/adapter/output enumeration and single-frame duplication.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()
            .map_err(|e| SnipError::Win32("CreateDXGIFactory1", e.code().0 as u32))?;

        let mut adapter_idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(adapter_idx) {
            adapter_idx += 1;
            let mut out_idx = 0u32;
            while let Ok(output) = adapter.EnumOutputs(out_idx) {
                out_idx += 1;
                let Ok(desc) = output.GetDesc() else {
                    continue;
                };
                if !desc.AttachedToDesktop.as_bool() {
                    continue;
                }
                if let Some(wanted) = target_monitor
                    && desc.Monitor != wanted
                {
                    continue;
                }
                let Ok(output1) = output.cast::<IDXGIOutput1>() else {
                    continue;
                };
                let Ok(adapter_base) =
                    adapter.cast::<windows::Win32::Graphics::Dxgi::IDXGIAdapter>()
                else {
                    continue;
                };
                let Ok((device, context)) = create_temp_d3d11_device(Some(&adapter_base)) else {
                    continue;
                };
                let Ok(dupl) = output1.DuplicateOutput(&device) else {
                    continue;
                };

                // Acquire up to 5 times briefly because the very first frame after DuplicateOutput
                // can occasionally report WAIT_TIMEOUT before DWM posts a frame.
                let mut frame_res: Option<IDXGIResource> = None;
                for _ in 0..5 {
                    let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                    let mut res: Option<IDXGIResource> = None;
                    if dupl.AcquireNextFrame(250, &mut info, &mut res).is_ok() {
                        frame_res = res;
                        break;
                    }
                }
                if let Some(res) = frame_res {
                    let tex_res = res.cast::<ID3D11Texture2D>();
                    let img_res = tex_res
                        .map_err(|e| SnipError::Win32("DXGIResource::cast", e.code().0 as u32))
                        .and_then(|t| copy_d3d11_texture_to_image(&device, &context, &t));
                    let _ = dupl.ReleaseFrame();
                    if let Ok(img) = img_res {
                        let r = desc.DesktopCoordinates;
                        return Ok((
                            RectI {
                                left: r.left,
                                top: r.top,
                                right: r.right,
                                bottom: r.bottom,
                            },
                            img,
                        ));
                    }
                }
            }
        }
    }
    Err(SnipError::Win32("DXGI::DuplicateOutput", 0))
}

/// Tier 3 (Exact `SnippingTool.Capture.dll` technique found via Ghidra):
/// Uses `IGraphicsCaptureItemInterop::CreateForMonitor` (with `HMONITOR(0)` for full virtual desktop
/// or a specific `HMONITOR` for one monitor), captures 1 frame via `Direct3D11CaptureFramePool`,
/// and immediately drops the session and D3D11 device.
fn capture_monitor_wgc(hmonitor: HMONITOR) -> SnipResult<ImageBuf> {
    // SAFETY: RoInitialize is safe to call repeatedly; RPC_E_CHANGED_MODE is ignored cleanly.
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }

    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .map_err(|e| SnipError::WinRt("IGraphicsCaptureItemInterop", e.to_string()))?;
    // SAFETY: CreateForMonitor with HMONITOR (or NULL for full virtual desktop) is documented WinRT interop.
    let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(hmonitor) }
        .map_err(|e| SnipError::WinRt("CreateForMonitor", e.to_string()))?;
    let size = item
        .Size()
        .map_err(|e| SnipError::WinRt("GraphicsCaptureItem::Size", e.to_string()))?;
    if size.Width <= 0 || size.Height <= 0 {
        return Err(SnipError::EmptyCapture);
    }

    let (d3d_device, d3d_context) = create_temp_d3d11_device(None)?;
    let dxgi_device: IDXGIDevice = d3d_device
        .cast()
        .map_err(|e| SnipError::Win32("ID3D11Device::cast(IDXGIDevice)", e.code().0 as u32))?;
    // SAFETY: Creates a WinRT IDirect3DDevice wrapper over our temporary DXGI device.
    let winrt_device_inspectable: IInspectable = unsafe {
        CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)
    }
    .map_err(|e| SnipError::Win32("CreateDirect3D11DeviceFromDXGIDevice", e.code().0 as u32))?;
    let winrt_device: IDirect3DDevice = winrt_device_inspectable
        .cast()
        .map_err(|e| SnipError::WinRt("IDirect3DDevice::cast", e.to_string()))?;

    let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        1,
        size,
    )
    .map_err(|e| SnipError::WinRt("CreateFreeThreaded", e.to_string()))?;

    let session = frame_pool
        .CreateCaptureSession(&item)
        .map_err(|e| SnipError::WinRt("CreateCaptureSession", e.to_string()))?;
    let _ = session.SetIsCursorCaptureEnabled(false);
    let _ = session.SetIsBorderRequired(false);

    let signal = Arc::new((Mutex::new(false), Condvar::new()));
    let signal_cb = Arc::clone(&signal);
    let handler =
        TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |_pool, _args| {
            let (lock, cvar) = &*signal_cb;
            if let Ok(mut ready) = lock.lock() {
                *ready = true;
                cvar.notify_one();
            }
            Ok(())
        });
    let token = frame_pool
        .FrameArrived(&handler)
        .map_err(|e| SnipError::WinRt("FrameArrived", e.to_string()))?;

    session
        .StartCapture()
        .map_err(|e| SnipError::WinRt("StartCapture", e.to_string()))?;

    let deadline = Instant::now() + Duration::from_secs(3);
    let (lock, cvar) = &*signal;
    if let Ok(mut ready) = lock.lock() {
        while !*ready {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match cvar.wait_timeout(ready, remaining) {
                Ok((guard, _)) => ready = guard,
                Err(_) => break,
            }
        }
    }

    let frame = frame_pool
        .TryGetNextFrame()
        .map_err(|e| SnipError::WinRt("TryGetNextFrame", e.to_string()))?;
    let surface = frame
        .Surface()
        .map_err(|e| SnipError::WinRt("Direct3D11CaptureFrame::Surface", e.to_string()))?;
    let access: IDirect3DDxgiInterfaceAccess = surface
        .cast()
        .map_err(|e| SnipError::WinRt("IDirect3DDxgiInterfaceAccess", e.to_string()))?;
    // SAFETY: Extracts the underlying ID3D11Texture2D from the captured WGC surface.
    let tex: ID3D11Texture2D = unsafe { access.GetInterface() }
        .map_err(|e| SnipError::Win32("GetInterface(ID3D11Texture2D)", e.code().0 as u32))?;

    let img = copy_d3d11_texture_to_image(&d3d_device, &d3d_context, &tex);

    let _ = frame_pool.RemoveFrameArrived(token);
    let _ = session.Close();
    let _ = frame_pool.Close();

    img
}

/// A monitor-sized frame must never redefine the requested desktop. WGC supplies
/// only pixels, while DXGI also identifies the output in signed desktop coordinates.
fn checked_desktop(
    vs: VirtualScreen,
    img: ImageBuf,
    output: Option<RectI>,
) -> SnipResult<(VirtualScreen, ImageBuf)> {
    let size_matches = vs.width > 0
        && vs.height > 0
        && img.width == vs.width as u32
        && img.height == vs.height as u32;
    let bounds_match = output.is_none_or(|r| {
        r.left == vs.x
            && r.top == vs.y
            && vs.x.checked_add(vs.width) == Some(r.right)
            && vs.y.checked_add(vs.height) == Some(r.bottom)
    });
    if !size_matches || !bounds_match {
        let source = match output {
            Some(r) => format!(
                "DXGI output ({}, {})..({}, {})",
                r.left, r.top, r.right, r.bottom
            ),
            None => "Windows Graphics Capture".to_owned(),
        };
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "Incomplete desktop capture: expected {}x{} at ({}, {}), but {source} returned {}x{}. Try capturing the active monitor instead.",
                vs.width, vs.height, vs.x, vs.y, img.width, img.height
            ),
        )
        .into());
    }
    Ok((vs, img))
}

/// Capture the entire virtual desktop across all monitors.
/// Tries ultra-light GDI `BitBlt` first (0 GPU init); automatically falls back to
/// Windows.Graphics.Capture and then DXGI Desktop Duplication.
pub fn capture_virtual_screen() -> SnipResult<(VirtualScreen, ImageBuf)> {
    let vs = virtual_screen_bounds();
    if let Ok(img) = capture_rect_gdi(vs.x, vs.y, vs.width, vs.height) {
        return Ok((vs, img));
    }
    let wgc_error = match capture_monitor_wgc(HMONITOR::default())
        .and_then(|img| checked_desktop(vs, img, None))
    {
        Ok(desktop) => return Ok(desktop),
        Err(err) => err,
    };
    // DuplicateOutput returns one output, not a composited desktop. Never
    // silently drop the other monitors or change the overlay's origin.
    match capture_monitor_dxgi(None) {
        Ok((bounds, img)) => checked_desktop(vs, img, Some(bounds)),
        Err(_) => Err(wgc_error),
    }
}

/// Capture the single monitor currently containing the mouse cursor.
pub fn capture_active_monitor() -> SnipResult<ImageBuf> {
    // SAFETY: Standard Win32 cursor & monitor bounds lookup.
    let (hmon, mon_rect) = unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let hmon: HMONITOR = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let rect = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            Some(mi.rcMonitor)
        } else {
            None
        };
        (hmon, rect)
    };

    if let Some(r) = mon_rect
        && let Ok(img) = capture_rect_gdi(r.left, r.top, r.right - r.left, r.bottom - r.top)
    {
        return Ok(img);
    }
    if let Ok((_, img)) = capture_monitor_dxgi(Some(hmon)) {
        return Ok(img);
    }
    if let Ok(img) = capture_monitor_wgc(hmon) {
        return Ok(img);
    }
    capture_virtual_screen().map(|(_, img)| img)
}

struct EnumCtx {
    exclude_hwnd: isize,
    vs: VirtualScreen,
    windows: Vec<WindowTarget>,
}

/// Enumerate top-level visible, non-cloaked windows in front-to-back Z-order
/// using `DWMWA_EXTENDED_FRAME_BOUNDS` (exact visual bounds without invisible drop-shadow padding).
/// Returned rects are relative to the virtual screen origin `(vs.x, vs.y)`.
pub fn enumerate_visible_windows(vs: VirtualScreen, exclude_hwnd: HWND) -> Vec<WindowTarget> {
    let mut ctx = EnumCtx {
        exclude_hwnd: exclude_hwnd.0 as isize,
        vs,
        windows: Vec::with_capacity(64),
    };
    // SAFETY: `ctx` lives for the entire synchronous duration of `EnumWindows`.
    unsafe {
        let _ = EnumWindows(
            Some(enum_window_proc),
            LPARAM((&mut ctx as *mut EnumCtx) as isize),
        );
    }
    ctx.windows
}

unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to the live stack-allocated `EnumCtx` inside `enumerate_visible_windows`.
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumCtx) };
    if hwnd.0 as isize == ctx.exclude_hwnd {
        return BOOL(1);
    }
    // SAFETY: Read-only Win32 window inspection APIs.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        let mut cloaked: u32 = 0;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return BOOL(1);
        }

        let mut rc = RECT::default();
        let dwm_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rc as *mut RECT).cast::<c_void>(),
            size_of::<RECT>() as u32,
        )
        .is_ok();
        if !dwm_ok && GetWindowRect(hwnd, &mut rc).is_err() {
            return BOOL(1);
        }

        let rel = RectI {
            left: (rc.left - ctx.vs.x).clamp(0, ctx.vs.width),
            top: (rc.top - ctx.vs.y).clamp(0, ctx.vs.height),
            right: (rc.right - ctx.vs.x).clamp(0, ctx.vs.width),
            bottom: (rc.bottom - ctx.vs.y).clamp(0, ctx.vs.height),
        };
        if rel.width() < 24 || rel.height() < 24 {
            return BOOL(1);
        }

        let title_len = GetWindowTextLengthW(hwnd);
        let title = if title_len > 0 {
            let mut buf = vec![0u16; (title_len as usize) + 1];
            let read = GetWindowTextW(hwnd, &mut buf);
            String::from_utf16_lossy(&buf[..read as usize])
        } else {
            String::new()
        };
        // Skip empty-titled invisible shell host chrome that spans the whole screen
        if title.is_empty() && rel.width() >= ctx.vs.width && rel.height() >= ctx.vs.height {
            return BOOL(1);
        }

        ctx.windows.push(WindowTarget { rect: rel, title });
    }
    BOOL(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESKTOP: VirtualScreen = VirtualScreen {
        x: -3,
        y: -1,
        width: 7,
        height: 4,
    };
    const BOUNDS: RectI = RectI {
        left: -3,
        top: -1,
        right: 4,
        bottom: 3,
    };

    fn frame(w: u32, h: u32) -> ImageBuf {
        ImageBuf::new_filled(w, h, 1, 2, 3, 255).unwrap()
    }

    #[test]
    fn full_frames_preserve_pixels_and_negative_desktop_origin() {
        for output in [None, Some(BOUNDS)] {
            let original = frame(7, 4);
            let (vs, img) = checked_desktop(DESKTOP, original.clone(), output).unwrap();
            assert_eq!((vs.x, vs.y, vs.width, vs.height), (-3, -1, 7, 4));
            assert_eq!(img, original);
        }
    }

    #[test]
    fn single_output_must_not_replace_the_virtual_desktop() {
        let primary = RectI::normalized(0, 0, 4, 3);
        let err = checked_desktop(DESKTOP, frame(4, 3), Some(primary)).unwrap_err();
        assert!(err.to_string().contains("Incomplete desktop capture"));
        assert!(checked_desktop(DESKTOP, frame(4, 3), None).is_err());
    }

    #[test]
    fn check_both_output_position_and_texture_dimensions() {
        let shifted = RectI::normalized(-2, -1, 5, 3);
        let short = RectI {
            bottom: 2,
            ..BOUNDS
        };
        for output in [shifted, short] {
            assert!(checked_desktop(DESKTOP, frame(7, 4), Some(output)).is_err());
        }
        assert!(checked_desktop(DESKTOP, frame(4, 7), Some(BOUNDS)).is_err());
        let overflow = VirtualScreen {
            x: i32::MAX,
            ..DESKTOP
        };
        let invalid = RectI {
            left: i32::MAX,
            ..BOUNDS
        };
        assert!(checked_desktop(overflow, frame(7, 4), Some(invalid)).is_err());
    }
}
