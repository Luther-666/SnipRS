use std::cell::RefCell;
use std::mem::size_of;
use std::sync::Once;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, PAINTSTRUCT, UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::MK_SHIFT;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    VK_CONTROL, VK_ESCAPE, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetCursorPos,
    GetWindowLongPtrW, GetWindowRect, IDC_ARROW, IDC_SIZEALL, IsWindow, IsWindowVisible, LWA_ALPHA,
    LoadCursorW, RegisterClassExW, SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetCursor,
    SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW,
    WM_CAPTURECHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use crate::clipboard;
use crate::error::{SnipError, SnipResult};
use crate::image_buf::ImageBuf;
use crate::raster::{
    Color, RectI, blit_scaled_canvas, draw_checkerboard_canvas, stroke_rect_1px_canvas,
};
use crate::win_gdi::FrameSurface;

const PIN_CLASS: PCWSTR = w!("SnipRS_PinWindow");
static REGISTER_PIN_CLASS: Once = Once::new();

const BORDER_PX: i32 = 1;
const BORDER_NORMAL: Color = Color::rgb(56, 56, 66); // #383842
const BORDER_HOVER: Color = Color::rgb(228, 228, 231); // #E4E4E7

const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 4.0;
const ZOOM_STEP: f32 = 1.10;
const MIN_PIN_DIM: i32 = 48;
const MIN_OPACITY: u8 = 76;
const MAX_OPACITY: u8 = 255;
const OPACITY_STEP: f32 = 18.0;
const CASCADE_STEP_PX: i32 = 24;

thread_local! {
    static ACTIVE_PINS: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
    static HIDDEN_PINS: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
}

struct PinWindowState {
    image: ImageBuf,
    has_alpha: bool,
    surface: FrameSurface,
    zoom: f32,
    opacity: u8,
    win_w: i32,
    win_h: i32,
    hovered: bool,
    dragging: bool,
    drag_cursor_start: (i32, i32),
    drag_win_start: (i32, i32),
    dirty: bool,
}

impl PinWindowState {
    fn new(image: ImageBuf, zoom: f32, win_w: i32, win_h: i32) -> SnipResult<Self> {
        let has_alpha = image.bgra.as_chunks::<4>().0.iter().any(|px| px[3] < 255);
        let surface = FrameSurface::new()?;
        Ok(Self {
            image,
            has_alpha,
            surface,
            zoom,
            opacity: MAX_OPACITY,
            win_w: win_w.max(2),
            win_h: win_h.max(2),
            hovered: false,
            dragging: false,
            drag_cursor_start: (0, 0),
            drag_win_start: (0, 0),
            dirty: true,
        })
    }

    fn render(&mut self) -> SnipResult<()> {
        let w = self.win_w.max(2);
        let h = self.win_h.max(2);
        self.surface.ensure_size(w as u32, h as u32)?;

        let Some(mut canvas) = self.surface.canvas_mut() else {
            return Ok(());
        };
        let outer = RectI {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        let inner = RectI {
            left: BORDER_PX,
            top: BORDER_PX,
            right: (w - BORDER_PX).max(BORDER_PX),
            bottom: (h - BORDER_PX).max(BORDER_PX),
        };
        if !inner.is_empty() {
            if self.has_alpha {
                draw_checkerboard_canvas(&mut canvas, inner, 8);
            }
            blit_scaled_canvas(&mut canvas, &self.image, inner, inner);
        }
        let border_col = if self.hovered {
            BORDER_HOVER
        } else {
            BORDER_NORMAL
        };
        stroke_rect_1px_canvas(&mut canvas, outer, border_col);
        self.dirty = false;
        Ok(())
    }
}

/// Pin an image to the screen in an independent borderless always-on-top floating window.
pub fn pin_image(img: ImageBuf) -> SnipResult<()> {
    if img.width == 0 || img.height == 0 {
        return Err(SnipError::EmptyCapture);
    }

    let cursor = query_cursor_pos();
    let work_area = query_work_area(cursor);
    let existing = open_count();
    let (rect, zoom) = compute_initial_layout(img.width, img.height, work_area, cursor, existing);

    let mut state = Box::new(PinWindowState::new(img, zoom, rect.width(), rect.height())?);
    state.render()?;

    // SAFETY: Registers the `SnipRS_PinWindow` class once and creates a layered topmost tool window.
    let hwnd = unsafe {
        let hinst = GetModuleHandleW(None)
            .map_err(|e| SnipError::Win32("GetModuleHandleW(Pin)", e.code().0 as u32))?;
        REGISTER_PIN_CLASS.call_once(|| {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(pin_wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PIN_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        });

        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            PIN_CLASS,
            w!("SnipRS Pin"),
            WS_POPUP | WS_VISIBLE,
            rect.left,
            rect.top,
            rect.width(),
            rect.height(),
            None,
            None,
            HINSTANCE::from(hinst),
            None,
        )
        .map_err(|e| SnipError::Win32("CreateWindowExW(Pin)", e.code().0 as u32))?
    };

    let raw_state = Box::into_raw(state);
    // SAFETY: Transfers ownership of `Box<PinWindowState>` into `GWLP_USERDATA`; freed in `WM_NCDESTROY`.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_state as isize);
    }
    ACTIVE_PINS.with(|pins| pins.borrow_mut().push(hwnd));

    // SAFETY: `hwnd` has `WS_EX_LAYERED`; setting initial 100% alpha makes it visible and repaints it.
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), MAX_OPACITY, LWA_ALPHA);
        let _ = InvalidateRect(hwnd, None, false);
        let _ = UpdateWindow(hwnd);
    }

    Ok(())
}

/// Hide all currently visible pinned windows before a new capture.
/// Returns `true` if at least one visible pin was hidden.
pub fn hide_all() -> bool {
    let candidates: Vec<HWND> = ACTIVE_PINS.with(|pins| pins.borrow().clone());
    let mut newly_hidden = Vec::new();
    for hwnd in candidates {
        if is_valid_window(hwnd) && is_window_visible(hwnd) {
            // SAFETY: `hwnd` is a valid pin window created on this UI thread.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            newly_hidden.push(hwnd);
        }
    }
    if newly_hidden.is_empty() {
        return false;
    }
    HIDDEN_PINS.with(|hidden| {
        let mut list = hidden.borrow_mut();
        for hwnd in newly_hidden {
            if !list.contains(&hwnd) {
                list.push(hwnd);
            }
        }
    });
    true
}

/// Restore pins previously hidden by `hide_all()` without stealing focus.
pub fn restore_all() {
    let to_restore: Vec<HWND> = HIDDEN_PINS.with(|hidden| hidden.borrow_mut().drain(..).collect());
    for hwnd in to_restore {
        if is_valid_window(hwnd) {
            // SAFETY: `hwnd` is still alive; `SW_SHOWNOACTIVATE` restores it without stealing focus.
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
    }
}

/// Destroy all open pinned windows cleanly on application exit.
pub fn close_all() {
    HIDDEN_PINS.with(|hidden| hidden.borrow_mut().clear());
    let snapshot: Vec<HWND> = ACTIVE_PINS.with(|pins| pins.borrow().clone());
    for hwnd in snapshot {
        if is_valid_window(hwnd) {
            // SAFETY: Destroying a pin window triggers `WM_NCDESTROY`, which frees `PinWindowState`.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
    ACTIVE_PINS.with(|pins| pins.borrow_mut().retain(|&h| is_valid_window(h)));
}

/// Count currently open pinned windows.
pub fn open_count() -> usize {
    ACTIVE_PINS.with(|pins| {
        let mut list = pins.borrow_mut();
        list.retain(|&h| is_valid_window(h));
        list.len()
    })
}

// ============================================================================
// Pure Layout, Zoom & Opacity Math (Unit-Tested)
// ============================================================================

fn clamp_pin_zoom_and_size(
    img_w: u32,
    img_h: u32,
    requested_zoom: f32,
    screen_w: i32,
    screen_h: i32,
) -> (i32, i32, f32) {
    let iw = img_w.max(1) as f32;
    let ih = img_h.max(1) as f32;
    let border_total = BORDER_PX * 2;

    let max_w = screen_w.saturating_mul(2).max(MIN_PIN_DIM);
    let max_h = screen_h.saturating_mul(2).max(MIN_PIN_DIM);

    let max_z_w = (max_w - border_total).max(1) as f32 / iw;
    let max_z_h = (max_h - border_total).max(1) as f32 / ih;
    let upper_z = MAX_ZOOM.min(max_z_w).min(max_z_h).max(0.01);

    let min_inner = (MIN_PIN_DIM - border_total).max(1) as f32;
    let min_z_major = min_inner / iw.max(ih);
    let min_z_minor = (min_inner / iw.min(ih)).min(1.0);
    let lower_z = MIN_ZOOM.max(min_z_major).max(min_z_minor).min(upper_z);

    let zoom = requested_zoom.clamp(lower_z, upper_z);
    let w = ((iw * zoom).round() as i32 + border_total).clamp(border_total + 1, max_w);
    let h = ((ih * zoom).round() as i32 + border_total).clamp(border_total + 1, max_h);
    (w, h, zoom)
}

fn compute_initial_layout(
    img_w: u32,
    img_h: u32,
    work_area: RectI,
    cursor: Option<(i32, i32)>,
    existing_count: usize,
) -> (RectI, f32) {
    let work_w = work_area.width().max(MIN_PIN_DIM);
    let work_h = work_area.height().max(MIN_PIN_DIM);
    let max_init_w = ((work_w as f32 * 0.75).round() as i32).max(MIN_PIN_DIM);
    let max_init_h = ((work_h as f32 * 0.75).round() as i32).max(MIN_PIN_DIM);

    let avail_w = (max_init_w - BORDER_PX * 2).max(1) as f32;
    let avail_h = (max_init_h - BORDER_PX * 2).max(1) as f32;
    let iw = img_w.max(1) as f32;
    let ih = img_h.max(1) as f32;

    let fit_scale = if iw <= avail_w && ih <= avail_h {
        1.0
    } else {
        (avail_w / iw).min(avail_h / ih).clamp(MIN_ZOOM, 1.0)
    };
    let (win_w, win_h, zoom) = clamp_pin_zoom_and_size(img_w, img_h, fit_scale, work_w, work_h);

    let (base_cx, base_cy) = match cursor {
        Some((cx, cy)) if work_area.contains(cx, cy) => (cx, cy),
        _ => (work_area.left + work_w / 2, work_area.top + work_h / 2),
    };
    let cascade = ((existing_count % 8) as i32) * CASCADE_STEP_PX;
    let max_left = (work_area.right - win_w).max(work_area.left);
    let max_top = (work_area.bottom - win_h).max(work_area.top);
    let left = (base_cx - win_w / 2 + cascade).clamp(work_area.left, max_left);
    let top = (base_cy - win_h / 2 + cascade).clamp(work_area.top, max_top);

    (
        RectI {
            left,
            top,
            right: left + win_w,
            bottom: top + win_h,
        },
        zoom,
    )
}

fn compute_zoomed_rect(
    current_rect: RectI,
    img_w: u32,
    img_h: u32,
    requested_zoom: f32,
    screen_w: i32,
    screen_h: i32,
) -> (RectI, f32) {
    let (new_w, new_h, zoom) =
        clamp_pin_zoom_and_size(img_w, img_h, requested_zoom, screen_w, screen_h);
    let cx = current_rect.left + current_rect.width() / 2;
    let cy = current_rect.top + current_rect.height() / 2;
    let left = cx - new_w / 2;
    let top = cy - new_h / 2;
    (
        RectI {
            left,
            top,
            right: left + new_w,
            bottom: top + new_h,
        },
        zoom,
    )
}

fn compute_wheel_zoom(current_zoom: f32, wheel_delta: i32) -> f32 {
    if wheel_delta == 0 {
        return current_zoom;
    }
    let steps = wheel_delta as f32 / 120.0;
    (current_zoom * ZOOM_STEP.powf(steps)).clamp(MIN_ZOOM, MAX_ZOOM)
}

fn adjust_opacity(current: u8, wheel_delta: i32) -> u8 {
    if wheel_delta == 0 {
        return current;
    }
    let mut delta_alpha = ((wheel_delta as f32 / 120.0) * OPACITY_STEP).round() as i32;
    if delta_alpha == 0 {
        delta_alpha = if wheel_delta > 0 { 1 } else { -1 };
    }
    (i32::from(current) + delta_alpha).clamp(i32::from(MIN_OPACITY), i32::from(MAX_OPACITY)) as u8
}

// ============================================================================
// Win32 Helpers & Window Procedure
// ============================================================================

#[inline]
fn is_valid_window(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    // SAFETY: Read-only Win32 validity query.
    unsafe { IsWindow(hwnd).as_bool() }
}

#[inline]
fn is_window_visible(hwnd: HWND) -> bool {
    // SAFETY: Read-only Win32 visibility query.
    unsafe { IsWindowVisible(hwnd).as_bool() }
}

#[inline]
fn is_key_down(vk: u16) -> bool {
    // SAFETY: Read-only Win32 key state query.
    unsafe { (GetKeyState(i32::from(vk)) as u16 & 0x8000) != 0 }
}

#[inline]
fn lparam_xy(lparam: LPARAM) -> (i32, i32) {
    let raw = lparam.0 as u32;
    let x = (raw & 0xFFFF) as i16 as i32;
    let y = ((raw >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

fn query_cursor_pos() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    // SAFETY: Standard Win32 cursor query into stack `POINT`.
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        Some((pt.x, pt.y))
    } else {
        None
    }
}

fn query_work_area(point: Option<(i32, i32)>) -> RectI {
    if let Some((x, y)) = point {
        // SAFETY: Queries monitor info for the monitor nearest to `(x, y)`.
        unsafe {
            let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            if !hmon.is_invalid() {
                let mut mi = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                    let r = mi.rcWork;
                    if r.right > r.left && r.bottom > r.top {
                        return RectI {
                            left: r.left,
                            top: r.top,
                            right: r.right,
                            bottom: r.bottom,
                        };
                    }
                }
            }
        }
    }

    let mut rc = RECT::default();
    // SAFETY: Standard Win32 `SPI_GETWORKAREA` query into stack `RECT`.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut rc as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    if ok && rc.right > rc.left && rc.bottom > rc.top {
        RectI {
            left: rc.left,
            top: rc.top,
            right: rc.right,
            bottom: rc.bottom,
        }
    } else {
        RectI {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    }
}

fn query_window_rect(hwnd: HWND) -> RectI {
    let mut rc = RECT::default();
    // SAFETY: Standard Win32 window rect query.
    if unsafe { GetWindowRect(hwnd, &mut rc) }.is_ok() {
        RectI {
            left: rc.left,
            top: rc.top,
            right: rc.right,
            bottom: rc.bottom,
        }
    } else {
        RectI {
            left: 0,
            top: 0,
            right: MIN_PIN_DIM,
            bottom: MIN_PIN_DIM,
        }
    }
}

fn query_monitor_screen_size(rect: RectI) -> (i32, i32) {
    let cx = rect.left + rect.width() / 2;
    let cy = rect.top + rect.height() / 2;
    // SAFETY: Queries monitor bounds nearest to window center.
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: cx, y: cy }, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_invalid() {
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                let w = (mi.rcMonitor.right - mi.rcMonitor.left).max(MIN_PIN_DIM);
                let h = (mi.rcMonitor.bottom - mi.rcMonitor.top).max(MIN_PIN_DIM);
                return (w, h);
            }
        }
    }
    let work = query_work_area(None);
    (
        work.width().max(MIN_PIN_DIM),
        work.height().max(MIN_PIN_DIM),
    )
}

#[inline]
fn state_ptr(hwnd: HWND) -> *mut PinWindowState {
    // SAFETY: Reads the `Box<PinWindowState>` pointer attached to this pin window.
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PinWindowState }
}

unsafe extern "system" fn pin_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }

    if msg == WM_NCDESTROY {
        ACTIVE_PINS.with(|pins| pins.borrow_mut().retain(|&h| h != hwnd));
        HIDDEN_PINS.with(|hidden| hidden.borrow_mut().retain(|&h| h != hwnd));
        let ptr = state_ptr(hwnd);
        // SAFETY: Clears `GWLP_USERDATA` and reclaims the `Box<PinWindowState>` allocated in `pin_image`.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
    }

    let ptr = state_ptr(hwnd);
    if ptr.is_null() {
        // SAFETY: Default message processing before `PinWindowState` is attached.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    match msg {
        WM_SIZE => {
            let (w, h) = lparam_xy(lparam);
            if w > 0 && h > 0 {
                // SAFETY: `ptr` is valid for this window and no re-entrant calls occur inside this block.
                unsafe {
                    let state = &mut *ptr;
                    state.win_w = w;
                    state.win_h = h;
                    state.dirty = true;
                }
                // SAFETY: Marks client area dirty so `WM_PAINT` redraws at the new size.
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            // SAFETY: `ptr` is valid; `WM_ERASEBKGND` returns early without dereferencing `ptr`.
            unsafe {
                let state = &mut *ptr;
                if state.dirty {
                    let _ = state.render();
                }
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                state.surface.present_rect(hdc, ps.rcPaint);
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            // SAFETY: `ptr` is valid for a read-only field access.
            let dragging = unsafe { (*ptr).dragging };
            let cursor_id = if dragging { IDC_SIZEALL } else { IDC_ARROW };
            // SAFETY: Loads and applies standard system cursor.
            unsafe {
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
                    SetCursor(cur);
                }
            }
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            // SAFETY: Focuses this pin window so `Ctrl+C` and `Esc` target it immediately.
            unsafe {
                let _ = SetFocus(hwnd);
            }
            let cur = query_cursor_pos().unwrap_or((0, 0));
            let wr = query_window_rect(hwnd);
            // SAFETY: `ptr` is valid; borrow ends before `SetCapture`.
            unsafe {
                let state = &mut *ptr;
                state.dragging = true;
                state.drag_cursor_start = cur;
                state.drag_win_start = (wr.left, wr.top);
            }
            // SAFETY: Captures mouse so fast drags outside window bounds stay smooth.
            unsafe {
                SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            // SAFETY: `ptr` is valid; borrow ends before `ReleaseCapture`.
            let was_dragging = unsafe {
                let state = &mut *ptr;
                let d = state.dragging;
                state.dragging = false;
                d
            };
            if was_dragging {
                // SAFETY: Releases capture acquired in `WM_LBUTTONDOWN`.
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            // SAFETY: `ptr` is valid; resets drag flag when capture is lost externally.
            unsafe {
                (*ptr).dragging = false;
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // SAFETY: `ptr` is valid; borrow ends before Win32 calls.
            let (need_track, drag_origin) = unsafe {
                let state = &mut *ptr;
                let need_track = !state.hovered;
                if need_track {
                    state.hovered = true;
                    state.dirty = true;
                }
                let drag = if state.dragging {
                    Some((state.drag_cursor_start, state.drag_win_start))
                } else {
                    None
                };
                (need_track, drag)
            };

            if need_track {
                // SAFETY: Registers one-shot `WM_MOUSELEAVE` notification and repaints bright hover border.
                unsafe {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }

            if let Some(((cx0, cy0), (wx0, wy0))) = drag_origin
                && let Some((cx, cy)) = query_cursor_pos()
            {
                let new_x = wx0 + (cx - cx0);
                let new_y = wy0 + (cy - cy0);
                // SAFETY: Moves window smoothly without resizing or changing Z-order.
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        new_x,
                        new_y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            // SAFETY: `ptr` is valid; borrow ends before `InvalidateRect`.
            let changed = unsafe {
                let state = &mut *ptr;
                if state.hovered {
                    state.hovered = false;
                    state.dirty = true;
                    true
                } else {
                    false
                }
            };
            if changed {
                // SAFETY: Repaints normal subtle border after cursor leaves.
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16 as i16) as i32;
            let shift_down = ((wparam.0 as u32) & MK_SHIFT.0) != 0 || is_key_down(VK_SHIFT.0);

            if shift_down {
                // SAFETY: `ptr` is valid; borrow ends before `SetLayeredWindowAttributes`.
                let next_opacity = unsafe {
                    let state = &mut *ptr;
                    state.opacity = adjust_opacity(state.opacity, delta);
                    state.opacity
                };
                // SAFETY: Applies updated layered alpha to this pin window.
                unsafe {
                    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), next_opacity, LWA_ALPHA);
                }
            } else {
                // SAFETY: `ptr` is valid; reads image size and current zoom without holding borrow across `SetWindowPos`.
                let (img_w, img_h, cur_zoom) = unsafe {
                    let state = &*ptr;
                    (state.image.width, state.image.height, state.zoom)
                };
                let cur_rect = query_window_rect(hwnd);
                let (screen_w, screen_h) = query_monitor_screen_size(cur_rect);
                let requested = compute_wheel_zoom(cur_zoom, delta);
                let (next_rect, next_zoom) =
                    compute_zoomed_rect(cur_rect, img_w, img_h, requested, screen_w, screen_h);

                // SAFETY: `ptr` is valid; borrow ends before `SetWindowPos`.
                unsafe {
                    let state = &mut *ptr;
                    state.zoom = next_zoom;
                    state.win_w = next_rect.width();
                    state.win_h = next_rect.height();
                    state.dirty = true;
                }
                // SAFETY: Resizes and re-centers pin window around its previous center.
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        next_rect.left,
                        next_rect.top,
                        next_rect.width(),
                        next_rect.height(),
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            // SAFETY: `ptr` is valid; reads image dimensions and resets opacity/drag state.
            let (img_w, img_h, was_dragging) = unsafe {
                let state = &mut *ptr;
                let d = state.dragging;
                state.dragging = false;
                state.opacity = MAX_OPACITY;
                (state.image.width, state.image.height, d)
            };
            if was_dragging {
                // SAFETY: Releases capture if a drag started before double-click.
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            let cur_rect = query_window_rect(hwnd);
            let (screen_w, screen_h) = query_monitor_screen_size(cur_rect);
            let (next_rect, next_zoom) =
                compute_zoomed_rect(cur_rect, img_w, img_h, 1.0, screen_w, screen_h);

            // SAFETY: `ptr` is valid; borrow ends before Win32 calls.
            unsafe {
                let state = &mut *ptr;
                state.zoom = next_zoom;
                state.win_w = next_rect.width();
                state.win_h = next_rect.height();
                state.dirty = true;
            }
            // SAFETY: Resets layered opacity to 100% and restores 100% centered dimensions.
            unsafe {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), MAX_OPACITY, LWA_ALPHA);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    next_rect.left,
                    next_rect.top,
                    next_rect.width(),
                    next_rect.height(),
                    SWP_NOZORDER,
                );
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            // SAFETY: `ptr` is valid; clear drag state before destroying window.
            let was_dragging = unsafe {
                let state = &mut *ptr;
                let d = state.dragging;
                state.dragging = false;
                d
            };
            if was_dragging {
                // SAFETY: Releases mouse capture before closing.
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            // SAFETY: Closes this pin window cleanly; `WM_NCDESTROY` frees `PinWindowState`.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                // SAFETY: `ptr` is valid; clear drag state before destroying window.
                let was_dragging = unsafe {
                    let state = &mut *ptr;
                    let d = state.dragging;
                    state.dragging = false;
                    d
                };
                if was_dragging {
                    // SAFETY: Releases capture before closing.
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
                // SAFETY: Closes this pin window cleanly; `WM_NCDESTROY` frees `PinWindowState`.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            } else if is_key_down(VK_CONTROL.0) && vk == b'C' as u16 {
                // SAFETY: `ptr` is valid; `clipboard::copy_image` does not re-enter `pin_wnd_proc`.
                let state = unsafe { &*ptr };
                let _ = clipboard::copy_image(&state.image);
            }
            LRESULT(0)
        }
        _ => {
            // SAFETY: Default Win32 message processing.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_clamps_within_bounds_and_preserves_center() {
        let cur = RectI {
            left: 200,
            top: 150,
            right: 602,
            bottom: 452,
        };
        let prev_cx = cur.left + cur.width() / 2;
        let prev_cy = cur.top + cur.height() / 2;

        // Wheel up increases zoom by ~1.10x and keeps center aligned
        let z_up = compute_wheel_zoom(1.0, 120);
        assert!((z_up - 1.10).abs() < 1e-4);
        let (rect_up, applied_up) = compute_zoomed_rect(cur, 400, 300, z_up, 1920, 1080);
        assert!((applied_up - 1.10).abs() < 1e-4);
        assert!((rect_up.left + rect_up.width() / 2 - prev_cx).abs() <= 1);
        assert!((rect_up.top + rect_up.height() / 2 - prev_cy).abs() <= 1);

        // Extreme zoom out clamps to min 48px for small images
        let (rect_min, z_min) = compute_zoomed_rect(cur, 100, 100, 0.05, 1920, 1080);
        assert!(rect_min.width() >= MIN_PIN_DIM);
        assert!(rect_min.height() >= MIN_PIN_DIM);
        assert!(z_min >= MIN_ZOOM);

        // Extreme zoom in clamps to max 4.0x and never exceeds 2x screen size
        let (rect_max, z_max) = compute_zoomed_rect(cur, 1600, 1200, 10.0, 1920, 1080);
        assert!(z_max <= MAX_ZOOM);
        assert!(rect_max.width() <= 1920 * 2);
        assert!(rect_max.height() <= 1080 * 2);
    }

    #[test]
    fn initial_layout_clamps_huge_images_and_cascades_multiple_pins() {
        let work = RectI {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };

        // Huge 4K image is clamped to <= 75% of primary work area
        let (huge_rect, huge_zoom) = compute_initial_layout(3840, 2160, work, Some((960, 520)), 0);
        assert!(huge_zoom < 1.0);
        assert!(huge_rect.width() <= (1920.0_f32 * 0.75).round() as i32);
        assert!(huge_rect.height() <= (1040.0_f32 * 0.75).round() as i32);
        assert!(huge_rect.left >= work.left && huge_rect.right <= work.right);
        assert!(huge_rect.top >= work.top && huge_rect.bottom <= work.bottom);

        // Normal image keeps 100% scale and cascades when additional pins are open
        let (r0, z0) = compute_initial_layout(320, 200, work, Some((500, 400)), 0);
        let (r1, z1) = compute_initial_layout(320, 200, work, Some((500, 400)), 1);
        assert!((z0 - 1.0).abs() < 1e-4);
        assert!((z1 - 1.0).abs() < 1e-4);
        assert_eq!(r0.width(), 322);
        assert_eq!(r0.height(), 202);
        assert_eq!(r1.left - r0.left, CASCADE_STEP_PX);
        assert_eq!(r1.top - r0.top, CASCADE_STEP_PX);
    }

    #[test]
    fn opacity_adjustment_clamps_to_valid_range() {
        assert_eq!(adjust_opacity(255, 0), 255);
        assert_eq!(adjust_opacity(255, 120), MAX_OPACITY);
        assert_eq!(adjust_opacity(MIN_OPACITY, -120), MIN_OPACITY);

        let down = adjust_opacity(255, -120);
        assert!((MIN_OPACITY..255).contains(&down));
        let back_up = adjust_opacity(down, 120);
        assert_eq!(back_up, 255);

        // Small high-resolution scroll wheel delta still moves by at least 1
        assert_eq!(adjust_opacity(150, 1), 151);
        assert_eq!(adjust_opacity(150, -1), 149);
    }
}
