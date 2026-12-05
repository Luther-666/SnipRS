use std::mem::size_of;
use std::path::Path;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT, UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, ReleaseCapture, SendInput, SetCapture,
    UnregisterHotKey, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN,
    VK_SHIFT, VK_SNAPSHOT, VK_SPACE,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CS_DBLCLKS, CW_USEDEFAULT, CallNextHookEx, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW,
    GWLP_USERDATA, GetClientRect, GetCursorPos, GetMessageW, GetWindowLongPtrW, HHOOK, HICON,
    IDC_ARROW, IDC_CROSS, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LoadCursorW, MF_SEPARATOR, MF_STRING,
    MSG, PostMessageW, PostQuitMessage, RegisterClassExW, SW_HIDE, SW_RESTORE, SW_SHOW, SetCursor,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowsHookExW, ShowWindow, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN,
    WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WNDCLASSEXW, WS_EX_APPWINDOW, WS_OVERLAPPEDWINDOW,
};
use windows::core::w;

use crate::capture;
use crate::clipboard;
use crate::error::{SnipError, SnipResult};
use crate::image_buf::ImageBuf;
use crate::integration;
use crate::ocr;
use crate::overlay::{SnipMode, SnipOutcome, run_snip_overlay};
use crate::raster::{
    Annotation, AnnotationStack, Color, PALETTE, PointF, RectI, ToolKind, blit_scaled_canvas,
    copy_subrect, draw_capsule, draw_checkerboard_canvas, fill_rect_canvas,
    fill_rounded_rect_canvas, render_annotation, stroke_rect_1px_canvas,
};
use crate::storage::{self, AppConfig};
use crate::win_gdi::{FontKind, FrameSurface, TextAlign, create_app_icon, enable_dark_titlebar};

const TOP_BAR_H: i32 = 46;
const TOOL_BAR_H: i32 = 42;
const HEADER_H: i32 = TOP_BAR_H + TOOL_BAR_H;
const STATUS_H: i32 = 28;

const HOTKEY_SNIP_ID: i32 = 1;
const WM_TRAY_ICON: u32 = WM_APP + 10;
const WM_REMOTE_ACTION: u32 = WM_APP + 11;
const TRAY_ICON_ID: u32 = 1001;

pub const REMOTE_RECT_SNIP: usize = 1;
pub const REMOTE_WINDOW_SNIP: usize = 2;
pub const REMOTE_FREEFORM_SNIP: usize = 3;
pub const REMOTE_FULL_INSTANT: usize = 4;
pub const REMOTE_COLOR_PICK: usize = 5;
pub const REMOTE_SHOW_EDITOR: usize = 6;

const MENU_NEW_RECT: usize = 2001;
const MENU_NEW_WINDOW: usize = 2002;
const MENU_NEW_FREEFORM: usize = 2003;
const MENU_NEW_FULL: usize = 2004;
const MENU_COLOR_PICK: usize = 2005;
const MENU_SHOW_EDITOR: usize = 2006;
const MENU_EXIT: usize = 2007;
const MENU_REGISTER_DEFAULT: usize = 2008;
const MENU_TOGGLE_AUTOSTART: usize = 2009;
const MENU_TOGGLE_QUIET: usize = 2010;
const MENU_TOGGLE_AUTOSAVE: usize = 2011;
const NIN_BALLOONUSERCLICK_MSG: u32 = 0x0405;

static HOOK_TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static SNIP_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static SWALLOWED_PRTSC: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq)]
enum UiAction {
    NewSnip,
    SetMode(SnipMode),
    CycleDelay,
    OcrCopy,
    CopyImage,
    SaveImage,
    OpenImage,
    ToggleAutoSave,
    MinimizeToTray,
    SetTool(ToolKind),
    SetColor(usize),
    StrokeDec,
    StrokeInc,
    Undo,
    Redo,
    ZoomFit,
    Zoom100,
    ApplyCrop,
    CancelCrop,
}

#[derive(Clone, Copy)]
struct UiBtn {
    rect: RectI,
    label: &'static str,
    action: UiAction,
    active: bool,
    primary: bool,
    disabled: bool,
    swatch: Option<Color>,
}

pub struct EditorLaunch {
    pub initial_image: Option<ImageBuf>,
    pub start_in_tray: bool,
    pub start_with_snip: Option<SnipMode>,
    pub delay_override: Option<u8>,
    pub initial_status: Option<String>,
}

struct EditorState {
    hwnd: HWND,
    app_icon: Option<HICON>,
    tray_active: bool,
    config: AppConfig,
    snip_mode: SnipMode,
    delay_secs: u8,
    tool: ToolKind,
    color_idx: usize,
    stroke_width: f32,

    /// Original unannotated capture.
    base_image: Option<ImageBuf>,
    /// All committed annotations baked once (only rebuilt on commit/undo/redo).
    committed_image: Option<ImageBuf>,
    /// Live display image (= `committed_image` + incremental active preview).
    baked_image: Option<ImageBuf>,
    annotations: AnnotationStack,
    active_preview: Option<Annotation>,
    prev_preview_bounds: Option<RectI>,
    pending_crop: Option<RectI>,

    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    auto_fit: bool,

    win_w: i32,
    win_h: i32,
    mouse_x: i32,
    mouse_y: i32,
    hovered_btn: Option<usize>,
    drawing: bool,
    panning: bool,
    pan_anchor_x: i32,
    pan_anchor_y: i32,
    pan_start_x: f32,
    pan_start_y: f32,
    drag_start_img: PointF,

    status_text: String,
    buttons: Vec<UiBtn>,
    dirty: bool,
    last_present: Instant,
    surface: FrameSurface,
}

impl EditorState {
    fn new(launch: EditorLaunch) -> SnipResult<Self> {
        let config = AppConfig::load();
        let snip_mode = launch
            .start_with_snip
            .unwrap_or_else(|| SnipMode::from_u8(config.default_mode));
        let delay_secs = launch.delay_override.unwrap_or(config.delay_secs);
        let surface = FrameSurface::new()?;

        let mut s = Self {
            hwnd: HWND::default(),
            app_icon: create_app_icon(),
            tray_active: false,
            config,
            snip_mode,
            delay_secs,
            tool: ToolKind::Pen,
            color_idx: 0,
            stroke_width: 4.0,
            base_image: None,
            committed_image: None,
            baked_image: None,
            annotations: AnnotationStack::default(),
            active_preview: None,
            prev_preview_bounds: None,
            pending_crop: None,
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            auto_fit: true,
            win_w: 1080,
            win_h: 720,
            mouse_x: -1,
            mouse_y: -1,
            hovered_btn: None,
            drawing: false,
            panning: false,
            pan_anchor_x: 0,
            pan_anchor_y: 0,
            pan_start_x: 0.0,
            pan_start_y: 0.0,
            drag_start_img: PointF { x: 0.0, y: 0.0 },
            status_text: launch.initial_status.unwrap_or_else(|| {
                "Ready — PrtSc: Rect | Win+PrtSc: Fullscreen Save | Ctrl+Shift+S: Snip".to_owned()
            }),
            buttons: Vec::with_capacity(32),
            dirty: true,
            last_present: Instant::now() - Duration::from_millis(20),
            surface,
        };
        if let Some(img) = launch.initial_image {
            s.set_image(img, false);
        }
        Ok(s)
    }

    fn set_image(&mut self, img: ImageBuf, auto_actions: bool) {
        let dims = format!("{} × {} px", img.width, img.height);
        self.annotations.clear();
        self.active_preview = None;
        self.prev_preview_bounds = None;
        self.pending_crop = None;
        self.committed_image = Some(img.clone());
        self.baked_image = Some(img.clone());
        self.base_image = Some(img);
        self.auto_fit = true;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.dirty = true;

        if auto_actions && let Some(ref cur) = self.baked_image {
            let mut msg = format!("Captured {dims}");
            if clipboard::copy_image(cur).is_ok() {
                msg.push_str(" • Copied to clipboard");
            }
            if self.config.auto_save {
                match storage::auto_save_image(&self.config, cur) {
                    Ok(path) => {
                        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                            msg.push_str(&format!(" • Auto-saved {name}"));
                        }
                    }
                    Err(e) => msg.push_str(&format!(" • Auto-save failed: {e}")),
                }
            }
            self.status_text = msg;
        }
    }

    /// Rebuild `committed_image` & `baked_image` from scratch (only on Undo/Redo/Clear).
    fn rebake_committed(&mut self) {
        if let Some(ref base) = self.base_image {
            let committed = self.annotations.bake(base, None);
            self.baked_image = Some(committed.clone());
            self.committed_image = Some(committed);
            self.prev_preview_bounds = None;
            self.dirty = true;
        }
    }

    /// O(delta) preview update during dragging shapes/highlighter/redact:
    /// restores ONLY the previous preview bounding box from `committed_image`, then renders ONLY the new preview.
    fn update_preview_incremental(&mut self, preview: Annotation) {
        let new_bounds = preview.bounds();
        if let (Some(committed), Some(baked)) = (&self.committed_image, &mut self.baked_image) {
            if let Some(old_b) = self.prev_preview_bounds {
                copy_subrect(baked, committed, old_b);
            }
            render_annotation(baked, &preview);
            self.prev_preview_bounds = Some(new_bounds);
        }
        self.active_preview = Some(preview);
        self.dirty = true;
    }

    /// O(1) incremental Pen segment append directly onto `baked_image`.
    fn append_pen_point(&mut self, pt: PointF) {
        let width = self.stroke_width;
        let col = PALETTE[self.color_idx];
        let prev_pt = if let Some(Annotation::Stroke { points, .. }) = &mut self.active_preview {
            let last = points.last().copied();
            let push = match last {
                Some(l) => (l.x - pt.x).hypot(l.y - pt.y) >= 1.25,
                None => true,
            };
            if !push {
                return;
            }
            points.push(pt);
            last
        } else {
            None
        };

        if let (Some(a), Some(baked)) = (prev_pt, &mut self.baked_image) {
            draw_capsule(baked, a, pt, (width * 0.5).max(0.75), col);
            self.dirty = true;
        }
    }

    fn commit_active_preview(&mut self) {
        if let Some(ann) = self.active_preview.take() {
            let bounds = ann.bounds();
            self.annotations.push(ann);
            if let (Some(committed), Some(baked)) = (&mut self.committed_image, &self.baked_image) {
                let sync_rc = match self.prev_preview_bounds.take() {
                    Some(pb) => pb.union(bounds),
                    None => bounds,
                };
                copy_subrect(committed, baked, sync_rc);
            }
            self.dirty = true;
        }
    }

    fn viewport_rect(&self) -> RectI {
        RectI {
            left: 0,
            top: HEADER_H,
            right: self.win_w.max(1),
            bottom: (self.win_h - STATUS_H).max(HEADER_H + 1),
        }
    }

    fn compute_image_screen_rect(&mut self) -> Option<RectI> {
        let (iw, ih) = self.baked_image.as_ref().map(|i| (i.width, i.height))?;
        let vp = self.viewport_rect();
        let pad = 28.0f32;
        let avail_w = (vp.width() as f32 - pad * 2.0).max(32.0);
        let avail_h = (vp.height() as f32 - pad * 2.0).max(32.0);
        if self.auto_fit {
            let zx = avail_w / iw as f32;
            let zy = avail_h / ih as f32;
            self.zoom = zx.min(zy).clamp(0.1, 1.0);
        }
        let dw = (iw as f32 * self.zoom).round() as i32;
        let dh = (ih as f32 * self.zoom).round() as i32;
        let cx = vp.left + vp.width() / 2 + self.pan_x.round() as i32;
        let cy = vp.top + vp.height() / 2 + self.pan_y.round() as i32;
        Some(RectI {
            left: cx - dw / 2,
            top: cy - dh / 2,
            right: cx - dw / 2 + dw,
            bottom: cy - dh / 2 + dh,
        })
    }

    fn screen_to_image(&mut self, sx: i32, sy: i32) -> Option<PointF> {
        let rc = self.compute_image_screen_rect()?;
        let (iw, ih) = self.baked_image.as_ref().map(|i| (i.width, i.height))?;
        let x = ((sx - rc.left) as f32 / self.zoom).clamp(0.0, iw as f32);
        let y = ((sy - rc.top) as f32 / self.zoom).clamp(0.0, ih as f32);
        Some(PointF { x, y })
    }

    fn layout_buttons(&mut self) {
        self.buttons.clear();
        let has_img = self.base_image.is_some();

        // === Row 1: Capture & Output Actions ===
        let mut x = 10;
        let y1 = 7;
        let h1 = 32;

        self.buttons.push(UiBtn {
            rect: RectI {
                left: x,
                top: y1,
                right: x + 74,
                bottom: y1 + h1,
            },
            label: "+ New",
            action: UiAction::NewSnip,
            active: false,
            primary: true,
            disabled: false,
            swatch: None,
        });
        x += 74 + 11;

        for m in [
            SnipMode::Rect,
            SnipMode::Window,
            SnipMode::Freeform,
            SnipMode::Fullscreen,
            SnipMode::ColorPicker,
        ] {
            let bw = if m == SnipMode::Freeform { 68 } else { 52 };
            self.buttons.push(UiBtn {
                rect: RectI {
                    left: x,
                    top: y1,
                    right: x + bw,
                    bottom: y1 + h1,
                },
                label: m.label(),
                action: UiAction::SetMode(m),
                active: self.snip_mode == m,
                primary: false,
                disabled: false,
                swatch: None,
            });
            x += bw + 5;
        }
        x += 6;
        let delay_lbl = match self.delay_secs {
            3 => "3s",
            5 => "5s",
            10 => "10s",
            _ => "0s",
        };
        self.buttons.push(UiBtn {
            rect: RectI {
                left: x,
                top: y1,
                right: x + 40,
                bottom: y1 + h1,
            },
            label: delay_lbl,
            action: UiAction::CycleDelay,
            active: self.delay_secs > 0,
            primary: false,
            disabled: false,
            swatch: None,
        });
        x += 40 + 5;

        let right_actions: [(&'static str, i32, UiAction, bool, bool); 6] = [
            ("Tray", 48, UiAction::MinimizeToTray, false, false),
            (
                if self.config.auto_save {
                    "Auto:ON"
                } else {
                    "Auto:OFF"
                },
                68,
                UiAction::ToggleAutoSave,
                self.config.auto_save,
                false,
            ),
            ("Open", 50, UiAction::OpenImage, false, false),
            ("Save", 50, UiAction::SaveImage, false, !has_img),
            ("Copy", 52, UiAction::CopyImage, false, !has_img),
            ("OCR", 48, UiAction::OcrCopy, false, !has_img),
        ];
        let mut rx = self.win_w - 10;
        for (label, bw, action, active, disabled) in right_actions {
            let left = rx - bw;
            if left > x + 4 {
                self.buttons.push(UiBtn {
                    rect: RectI {
                        left,
                        top: y1,
                        right: rx,
                        bottom: y1 + h1,
                    },
                    label,
                    action,
                    active,
                    primary: false,
                    disabled,
                    swatch: None,
                });
                rx = left - 5;
            }
        }

        // === Row 2: Annotation Tools, Colors, Size, Undo/Redo, Zoom ===
        let mut tx = 10;
        let y2 = TOP_BAR_H + 5;
        let h2 = 30;
        let tools: [(&'static str, i32, ToolKind); 8] = [
            ("Pen", 44, ToolKind::Pen),
            ("HiLite", 52, ToolKind::Highlighter),
            ("Arrow", 54, ToolKind::Arrow),
            ("Rect", 46, ToolKind::Rect),
            ("Oval", 46, ToolKind::Ellipse),
            ("Line", 44, ToolKind::Line),
            ("Redact", 58, ToolKind::Redact),
            ("Crop", 48, ToolKind::Crop),
        ];
        for (label, bw, kind) in tools {
            self.buttons.push(UiBtn {
                rect: RectI {
                    left: tx,
                    top: y2,
                    right: tx + bw,
                    bottom: y2 + h2,
                },
                label,
                action: UiAction::SetTool(kind),
                active: self.tool == kind,
                primary: false,
                disabled: !has_img,
                swatch: None,
            });
            tx += bw + 4;
        }

        tx += 8;
        for (i, &col) in PALETTE.iter().enumerate() {
            self.buttons.push(UiBtn {
                rect: RectI {
                    left: tx,
                    top: y2 + 4,
                    right: tx + 22,
                    bottom: y2 + 26,
                },
                label: "",
                action: UiAction::SetColor(i),
                active: self.color_idx == i,
                primary: false,
                disabled: !has_img,
                swatch: Some(col),
            });
            tx += 26;
        }

        tx += 6;
        for (label, bw, action, disabled) in [
            ("-", 26, UiAction::StrokeDec, !has_img),
            ("+", 26, UiAction::StrokeInc, !has_img),
            ("Undo", 48, UiAction::Undo, !self.annotations.can_undo()),
            ("Redo", 48, UiAction::Redo, !self.annotations.can_redo()),
            ("Fit", 36, UiAction::ZoomFit, !has_img),
            ("1:1", 36, UiAction::Zoom100, !has_img),
        ] {
            if tx + bw < self.win_w - 8 {
                self.buttons.push(UiBtn {
                    rect: RectI {
                        left: tx,
                        top: y2,
                        right: tx + bw,
                        bottom: y2 + h2,
                    },
                    label,
                    action,
                    active: false,
                    primary: false,
                    disabled,
                    swatch: None,
                });
                tx += bw + 4;
            }
        }

        if let Some(crop) = self.pending_crop
            && crop.width() >= 4
            && crop.height() >= 4
        {
            let cx = self.win_w / 2;
            let cy = HEADER_H + 14;
            self.buttons.push(UiBtn {
                rect: RectI {
                    left: cx - 104,
                    top: cy,
                    right: cx - 4,
                    bottom: cy + 30,
                },
                label: "Apply Crop",
                action: UiAction::ApplyCrop,
                active: false,
                primary: true,
                disabled: false,
                swatch: None,
            });
            self.buttons.push(UiBtn {
                rect: RectI {
                    left: cx + 4,
                    top: cy,
                    right: cx + 94,
                    bottom: cy + 30,
                },
                label: "Cancel",
                action: UiAction::CancelCrop,
                active: false,
                primary: false,
                disabled: false,
                swatch: None,
            });
        }
    }

    /// Zero-copy render directly into `self.surface` DIBSection (no `baked_image.clone()` or extra frame buffer!).
    fn render(&mut self) -> SnipResult<()> {
        let w = self.win_w.max(1) as u32;
        let h = self.win_h.max(1) as u32;
        self.surface.ensure_size(w, h)?;
        self.layout_buttons();

        let vp = self.viewport_rect();
        let img_rect = self.compute_image_screen_rect();
        let status_rc = RectI {
            left: 0,
            top: self.win_h - STATUS_H,
            right: self.win_w,
            bottom: self.win_h,
        };

        if let Some(mut canvas) = self.surface.canvas_mut() {
            // 1. Header & viewport backgrounds
            fill_rect_canvas(
                &mut canvas,
                RectI {
                    left: 0,
                    top: 0,
                    right: self.win_w,
                    bottom: TOP_BAR_H,
                },
                Color::rgb(24, 26, 33),
            );
            fill_rect_canvas(
                &mut canvas,
                RectI {
                    left: 0,
                    top: TOP_BAR_H,
                    right: self.win_w,
                    bottom: HEADER_H,
                },
                Color::rgb(30, 33, 42),
            );
            fill_rect_canvas(
                &mut canvas,
                RectI {
                    left: 0,
                    top: TOP_BAR_H - 1,
                    right: self.win_w,
                    bottom: TOP_BAR_H,
                },
                Color::rgb(46, 51, 64),
            );
            fill_rect_canvas(
                &mut canvas,
                RectI {
                    left: 0,
                    top: HEADER_H - 1,
                    right: self.win_w,
                    bottom: HEADER_H,
                },
                Color::rgb(46, 51, 64),
            );
            fill_rect_canvas(&mut canvas, vp, Color::rgb(17, 19, 24));

            // 2. Canvas image (zero clone!) or empty state
            if let (Some(rc), Some(baked)) = (img_rect, self.baked_image.as_ref()) {
                fill_rect_canvas(
                    &mut canvas,
                    RectI {
                        left: rc.left + 4,
                        top: rc.top + 4,
                        right: rc.right + 4,
                        bottom: rc.bottom + 4,
                    },
                    Color::rgba(0, 0, 0, 110),
                );
                draw_checkerboard_canvas(&mut canvas, rc, 10);
                blit_scaled_canvas(&mut canvas, baked, rc, vp);
                stroke_rect_1px_canvas(&mut canvas, rc, Color::rgba(255, 255, 255, 45));

                if let Some(crop) = self.pending_crop {
                    let cr = RectI {
                        left: rc.left + (crop.left as f32 * self.zoom).round() as i32,
                        top: rc.top + (crop.top as f32 * self.zoom).round() as i32,
                        right: rc.left + (crop.right as f32 * self.zoom).round() as i32,
                        bottom: rc.top + (crop.bottom as f32 * self.zoom).round() as i32,
                    };
                    let dim = Color::rgba(0, 0, 0, 140);
                    fill_rect_canvas(
                        &mut canvas,
                        RectI {
                            left: rc.left,
                            top: rc.top,
                            right: rc.right,
                            bottom: cr.top,
                        },
                        dim,
                    );
                    fill_rect_canvas(
                        &mut canvas,
                        RectI {
                            left: rc.left,
                            top: cr.bottom,
                            right: rc.right,
                            bottom: rc.bottom,
                        },
                        dim,
                    );
                    fill_rect_canvas(
                        &mut canvas,
                        RectI {
                            left: rc.left,
                            top: cr.top,
                            right: cr.left,
                            bottom: cr.bottom,
                        },
                        dim,
                    );
                    fill_rect_canvas(
                        &mut canvas,
                        RectI {
                            left: cr.right,
                            top: cr.top,
                            right: rc.right,
                            bottom: cr.bottom,
                        },
                        dim,
                    );
                    stroke_rect_1px_canvas(&mut canvas, cr, Color::rgb(56, 189, 248));
                }
            } else {
                let cw = 420.min(self.win_w - 40);
                let ch = 156;
                let card = RectI {
                    left: (self.win_w - cw) / 2,
                    top: vp.top + (vp.height() - ch) / 2,
                    right: (self.win_w + cw) / 2,
                    bottom: vp.top + (vp.height() + ch) / 2,
                };
                fill_rounded_rect_canvas(
                    &mut canvas,
                    card,
                    12.0,
                    Color::rgb(26, 29, 38),
                    Some(Color::rgb(51, 65, 85)),
                );
            }

            // 3. Status bar
            fill_rect_canvas(&mut canvas, status_rc, Color::rgb(22, 24, 31));
            fill_rect_canvas(
                &mut canvas,
                RectI {
                    left: 0,
                    top: self.win_h - STATUS_H,
                    right: self.win_w,
                    bottom: self.win_h - STATUS_H + 1,
                },
                Color::rgb(46, 51, 64),
            );

            // 4. Toolbar buttons & color swatches
            for (i, btn) in self.buttons.iter().enumerate() {
                let hovered = !btn.disabled && self.hovered_btn == Some(i);
                if let Some(sw) = btn.swatch {
                    let border = if btn.active {
                        Some(Color::rgb(255, 255, 255))
                    } else if hovered {
                        Some(Color::rgb(148, 163, 184))
                    } else {
                        Some(Color::rgba(255, 255, 255, 45))
                    };
                    fill_rounded_rect_canvas(&mut canvas, btn.rect, 11.0, sw, border);
                } else {
                    let fill = if btn.disabled {
                        Color::rgb(35, 39, 49)
                    } else if btn.primary {
                        if hovered {
                            Color::rgb(2, 132, 199)
                        } else {
                            Color::rgb(14, 165, 233)
                        }
                    } else if btn.active {
                        Color::rgb(51, 65, 85)
                    } else if hovered {
                        Color::rgb(45, 51, 66)
                    } else {
                        Color::rgb(35, 39, 50)
                    };
                    let border = if btn.active {
                        Some(Color::rgb(56, 189, 248))
                    } else {
                        Some(Color::rgba(255, 255, 255, 18))
                    };
                    fill_rounded_rect_canvas(&mut canvas, btn.rect, 6.0, fill, border);
                }
            }
        }

        // 5. Crisp ClearType labels on top of the DIBSection
        for btn in &self.buttons {
            if btn.swatch.is_some() {
                continue;
            }
            let fg = if btn.disabled {
                Color::rgb(100, 116, 139)
            } else if btn.primary || btn.active {
                Color::rgb(255, 255, 255)
            } else {
                Color::rgb(226, 232, 240)
            };
            self.surface.draw_text(
                btn.label,
                btn.rect,
                fg,
                if btn.primary || btn.active {
                    FontKind::Bold
                } else {
                    FontKind::Small
                },
                TextAlign::Center,
            );
        }

        if self.base_image.is_none() {
            let cw = 420.min(self.win_w - 40);
            let ch = 156;
            let cx = (self.win_w - cw) / 2;
            let cy = vp.top + (vp.height() - ch) / 2;
            self.surface.draw_text(
                "SnipRS — Native Rust Snipping Tool",
                RectI {
                    left: cx + 16,
                    top: cy + 20,
                    right: cx + cw - 16,
                    bottom: cy + 56,
                },
                Color::rgb(248, 250, 252),
                FontKind::LargeBold,
                TextAlign::Center,
            );
            self.surface.draw_text(
                "Click '+ New' or press Ctrl+N to start a snip",
                RectI {
                    left: cx + 16,
                    top: cy + 68,
                    right: cx + cw - 16,
                    bottom: cy + 94,
                },
                Color::rgb(148, 163, 184),
                FontKind::Normal,
                TextAlign::Center,
            );
            self.surface.draw_text(
                "PrtSc: Rect Snip  •  Win+PrtSc: Fullscreen Save  •  Ctrl+Shift+S: Snip",
                RectI {
                    left: cx + 16,
                    top: cy + 100,
                    right: cx + cw - 16,
                    bottom: cy + 128,
                },
                Color::rgb(56, 189, 248),
                FontKind::Small,
                TextAlign::Center,
            );
        }

        let right_info = if let Some(ref img) = self.baked_image {
            format!(
                "{} × {} px  |  {}%  |  Size {}px  |  {:?}",
                img.width,
                img.height,
                (self.zoom * 100.0).round() as i32,
                self.stroke_width.round() as i32,
                self.tool
            )
        } else {
            "Pure Win32 + Rust • Zero XAML/ONNX/GPU Bloat".to_owned()
        };
        let rw = self
            .surface
            .measure_text_width(&right_info, FontKind::Small)
            + 20;
        self.surface.draw_text(
            &self.status_text,
            RectI {
                left: 12,
                top: status_rc.top,
                right: (self.win_w - rw - 12).max(40),
                bottom: status_rc.bottom,
            },
            Color::rgb(203, 213, 225),
            FontKind::Small,
            TextAlign::Left,
        );
        self.surface.draw_text(
            &right_info,
            RectI {
                left: (self.win_w - rw - 8).max(40),
                top: status_rc.top,
                right: self.win_w - 12,
                bottom: status_rc.bottom,
            },
            Color::rgb(148, 163, 184),
            FontKind::Small,
            TextAlign::Right,
        );

        self.dirty = false;
        Ok(())
    }

    fn schedule_paint(&mut self, force_now: bool) {
        self.dirty = true;
        if self.hwnd.is_invalid() || self.tray_active {
            return;
        }
        let now = Instant::now();
        // SAFETY: Requests coalesced WM_PAINT (~120 Hz pacing during continuous dragging).
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
            if force_now || now.duration_since(self.last_present) >= Duration::from_millis(8) {
                let _ = UpdateWindow(self.hwnd);
            }
        }
    }

    fn trigger_snip(&mut self, mode: SnipMode, from_shortcut: bool) {
        if SNIP_IN_PROGRESS.swap(true, Ordering::SeqCst) {
            return;
        }
        let was_visible = !self.tray_active;
        let stay_quiet = from_shortcut && self.config.quiet_shortcut;
        // SAFETY: Hides our own window temporarily during capture.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        if was_visible {
            std::thread::sleep(Duration::from_millis(140));
        }

        let res = run_snip_overlay(mode, self.delay_secs);
        SNIP_IN_PROGRESS.store(false, Ordering::SeqCst);

        match res {
            Ok(SnipOutcome::Image(img)) => {
                if stay_quiet {
                    let dims = format!("{}×{}", img.width, img.height);
                    let copied = clipboard::copy_image(&img).is_ok();
                    let saved = storage::auto_save_image(&self.config, &img);
                    let msg = match saved {
                        Ok(path) => {
                            let name = path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("screenshot.png");
                            if copied {
                                format!("Saved {name} ({dims}) & copied. Click to edit.")
                            } else {
                                format!("Saved {name} ({dims}). Click to edit.")
                            }
                        }
                        Err(e) => {
                            if copied {
                                format!("Copied ({dims}) — save failed: {e}")
                            } else {
                                format!("Save failed: {e}")
                            }
                        }
                    };
                    self.set_image(img, false);
                    self.status_text = msg.clone();
                    if !self.tray_active {
                        self.hide_to_tray();
                    }
                    self.show_tray_balloon("SnipRS — Saved & Copied", &msg);
                } else {
                    self.set_image(img, true);
                    self.restore_from_tray();
                }
            }
            Ok(SnipOutcome::PickedColor { r, g, b, text }) => {
                let copy_note = if clipboard::copy_text(&text).is_ok() {
                    "copied to clipboard"
                } else {
                    "clipboard busy"
                };
                self.status_text = format!("Picked {text} (R:{r} G:{g} B:{b}) — {copy_note}");
                if was_visible && !stay_quiet {
                    self.restore_from_tray();
                } else {
                    if !self.tray_active {
                        self.hide_to_tray();
                    }
                    self.show_tray_balloon("SnipRS Color Picker", &self.status_text.clone());
                }
            }
            Ok(SnipOutcome::Cancelled) => {
                if was_visible && !stay_quiet {
                    self.status_text = "Snip cancelled".to_owned();
                    self.restore_from_tray();
                } else if !self.tray_active {
                    self.hide_to_tray();
                }
            }
            Err(e) => {
                self.status_text = format!("Capture failed: {e}");
                if was_visible && !stay_quiet {
                    self.restore_from_tray();
                } else {
                    if !self.tray_active {
                        self.hide_to_tray();
                    }
                    self.show_tray_balloon("SnipRS Error", &self.status_text.clone());
                }
            }
        }
        if !self.tray_active {
            self.schedule_paint(true);
        }
    }

    /// Instant fullscreen screenshot (`Win+PrtSc`): captures entire virtual desktop immediately,
    /// copies to clipboard, and saves to `Pictures\Screenshots\SnipRS_...png` without popping open
    /// the Editor window when quiet shortcut mode is enabled.
    fn trigger_instant_fullscreen(&mut self) {
        if SNIP_IN_PROGRESS.swap(true, Ordering::SeqCst) {
            return;
        }
        let was_visible = !self.tray_active;
        let stay_quiet = self.config.quiet_shortcut || self.tray_active;
        if was_visible {
            // SAFETY: Briefly hides editor so it doesn't appear in its own screenshot.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            std::thread::sleep(Duration::from_millis(120));
        }

        let cap = capture::capture_virtual_screen();
        SNIP_IN_PROGRESS.store(false, Ordering::SeqCst);

        match cap {
            Ok((_, img)) => {
                let dims = format!("{}×{}", img.width, img.height);
                let copied = clipboard::copy_image(&img).is_ok();
                let saved = storage::auto_save_image(&self.config, &img);
                let msg = match saved {
                    Ok(path) => {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("screenshot.png");
                        if copied {
                            format!("Saved {name} ({dims}) & copied. Click to edit.")
                        } else {
                            format!("Saved {name} ({dims}). Click to edit.")
                        }
                    }
                    Err(e) => {
                        if copied {
                            format!("Fullscreen ({dims}) copied (save failed: {e})")
                        } else {
                            format!("Fullscreen save failed: {e}")
                        }
                    }
                };
                self.set_image(img, false);
                self.status_text = msg.clone();
                if was_visible && !stay_quiet {
                    self.restore_from_tray();
                } else {
                    if !self.tray_active {
                        self.hide_to_tray();
                    }
                    self.show_tray_balloon("SnipRS — Fullscreen Saved", &msg);
                }
            }
            Err(e) => {
                let msg = format!("Fullscreen capture failed: {e}");
                self.status_text = msg.clone();
                if was_visible && !stay_quiet {
                    self.restore_from_tray();
                } else {
                    if !self.tray_active {
                        self.hide_to_tray();
                    }
                    self.show_tray_balloon("SnipRS Error", &msg);
                }
            }
        }
    }

    fn perform_action(&mut self, action: UiAction) {
        match action {
            UiAction::NewSnip => self.trigger_snip(self.snip_mode, false),
            UiAction::SetMode(m) => {
                self.snip_mode = m;
                self.config.default_mode = m.to_u8();
                self.config.save();
                self.status_text = format!("Capture mode: {}", m.label());
            }
            UiAction::CycleDelay => {
                self.delay_secs = match self.delay_secs {
                    0 => 3,
                    3 => 5,
                    5 => 10,
                    _ => 0,
                };
                self.config.delay_secs = self.delay_secs;
                self.config.save();
                self.status_text = format!("Snip delay set to {}s", self.delay_secs);
            }
            UiAction::OcrCopy => {
                if let Some(img) = self.baked_image.clone() {
                    self.status_text = "Running Windows OS OCR...".to_owned();
                    self.schedule_paint(true);
                    match ocr::recognize_text(&img) {
                        Ok(txt) if !txt.trim().is_empty() => {
                            let chars = txt.chars().count();
                            match clipboard::copy_text(&txt) {
                                Ok(()) => {
                                    self.status_text =
                                        format!("OCR copied {chars} characters to clipboard");
                                }
                                Err(e) => self.status_text = format!("OCR clipboard error: {e}"),
                            }
                        }
                        Ok(_) => self.status_text = "OCR found no text in image".to_owned(),
                        Err(e) => self.status_text = format!("OCR error: {e}"),
                    }
                }
            }
            UiAction::CopyImage => {
                if let Some(ref img) = self.baked_image {
                    match clipboard::copy_image(img) {
                        Ok(()) => {
                            self.status_text =
                                format!("Copied to clipboard ({} × {} px)", img.width, img.height);
                        }
                        Err(e) => self.status_text = format!("Clipboard error: {e}"),
                    }
                }
            }
            UiAction::SaveImage => {
                if let Some(ref img) = self.baked_image {
                    match storage::save_file_dialog(self.hwnd, &self.config.save_dir) {
                        Ok(Some(path)) => match img.save_to_path(&path) {
                            Ok(()) => {
                                if let Some(parent) = path.parent() {
                                    self.config.save_dir = parent.to_path_buf();
                                    self.config.save();
                                }
                                self.status_text = format!("Saved to {}", path.display());
                            }
                            Err(e) => self.status_text = format!("Save failed: {e}"),
                        },
                        Ok(None) => {}
                        Err(e) => self.status_text = format!("Save dialog error: {e}"),
                    }
                }
            }
            UiAction::OpenImage => match storage::open_file_dialog(self.hwnd) {
                Ok(Some(path)) => match ImageBuf::load_from_path(&path) {
                    Ok(img) => {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("image")
                            .to_owned();
                        self.set_image(img, false);
                        self.status_text = format!("Opened {name}");
                    }
                    Err(e) => self.status_text = format!("Open failed: {e}"),
                },
                Ok(None) | Err(SnipError::Cancelled) => {}
                Err(e) => self.status_text = format!("Open dialog error: {e}"),
            },
            UiAction::ToggleAutoSave => {
                self.config.auto_save = !self.config.auto_save;
                self.config.save();
                self.status_text = if self.config.auto_save {
                    format!("Auto-save ON ({})", self.config.save_dir.display())
                } else {
                    "Auto-save OFF".to_owned()
                };
            }
            UiAction::MinimizeToTray => self.hide_to_tray(),
            UiAction::SetTool(t) => {
                self.tool = t;
                if t != ToolKind::Crop {
                    self.pending_crop = None;
                }
                self.status_text = format!("Tool: {t:?}");
            }
            UiAction::SetColor(idx) => {
                self.color_idx = idx.min(PALETTE.len() - 1);
            }
            UiAction::StrokeDec => {
                self.stroke_width = (self.stroke_width - 2.0).max(2.0);
            }
            UiAction::StrokeInc => {
                self.stroke_width = (self.stroke_width + 2.0).min(28.0);
            }
            UiAction::Undo => {
                if self.annotations.undo() {
                    self.rebake_committed();
                    self.status_text = "Undo".to_owned();
                }
            }
            UiAction::Redo => {
                if self.annotations.redo() {
                    self.rebake_committed();
                    self.status_text = "Redo".to_owned();
                }
            }
            UiAction::ZoomFit => {
                self.auto_fit = true;
                self.pan_x = 0.0;
                self.pan_y = 0.0;
            }
            UiAction::Zoom100 => {
                self.auto_fit = false;
                self.zoom = 1.0;
                self.pan_x = 0.0;
                self.pan_y = 0.0;
            }
            UiAction::ApplyCrop => {
                if let (Some(crop), Some(baked)) =
                    (self.pending_crop.take(), self.baked_image.clone())
                    && let Ok(cropped) =
                        baked.crop(crop.left, crop.top, crop.width(), crop.height())
                {
                    self.set_image(cropped, false);
                    self.tool = ToolKind::Pen;
                    self.status_text = "Cropped image".to_owned();
                }
            }
            UiAction::CancelCrop => {
                self.pending_crop = None;
                self.status_text = "Crop cancelled".to_owned();
            }
        }
        self.schedule_paint(true);
    }

    fn hide_to_tray(&mut self) {
        self.add_tray_icon();
        self.tray_active = true;
        self.surface.release_bitmap();
        // SAFETY: Hides our editor window while keeping the lightweight message loop + hotkey alive.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn restore_from_tray(&mut self) {
        self.tray_active = false;
        // SAFETY: Restores and focuses our editor window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_RESTORE);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.schedule_paint(true);
    }

    fn add_tray_icon(&mut self) {
        if self.tray_active {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: self.app_icon.unwrap_or_default(),
            ..Default::default()
        };
        let tip: Vec<u16> = "SnipRS (PrtSc: Rect | Win+PrtSc: Fullscreen)"
            .encode_utf16()
            .collect();
        let len = tip.len().min(nid.szTip.len() - 1);
        nid.szTip[..len].copy_from_slice(&tip[..len]);
        // SAFETY: Registers our notification tray icon with Explorer.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    fn show_tray_balloon(&self, title: &str, body: &str) {
        if !self.tray_active {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };
        let t_w: Vec<u16> = title.encode_utf16().collect();
        let t_len = t_w.len().min(nid.szInfoTitle.len() - 1);
        nid.szInfoTitle[..t_len].copy_from_slice(&t_w[..t_len]);
        let b_w: Vec<u16> = body.encode_utf16().collect();
        let b_len = b_w.len().min(nid.szInfo.len() - 1);
        nid.szInfo[..b_len].copy_from_slice(&b_w[..b_len]);
        // SAFETY: Updates existing tray icon with a lightweight toast balloon.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn remove_tray_icon(&mut self) {
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        // SAFETY: Removes our tray icon on exit.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.tray_active = false;
    }

    fn show_tray_menu(&self) {
        let quiet_lbl = if self.config.quiet_shortcut {
            w!("Quiet Shortcut (Auto-Save, No Popup): ON")
        } else {
            w!("Quiet Shortcut (Auto-Save, No Popup): OFF")
        };
        let autosave_lbl = if self.config.auto_save {
            w!("Auto-Save Screenshots: ON")
        } else {
            w!("Auto-Save Screenshots: OFF")
        };
        let default_app_lbl = if integration::is_registered_default_app() {
            w!("Default Apps: Registered (Open Settings...)")
        } else {
            w!("Register in Windows Default Apps...")
        };
        let autostart_lbl = if integration::is_autostart_enabled() {
            w!("Start with Windows (Tray): ON")
        } else {
            w!("Start with Windows (Tray): OFF")
        };
        // SAFETY: Builds a temporary Win32 popup menu anchored at the cursor and destroys it after.
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let _ = AppendMenuW(menu, MF_STRING, MENU_NEW_RECT, w!("Rect Snip\tPrtSc"));
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                MENU_NEW_FULL,
                w!("Fullscreen Save + Copy\tWin+PrtSc"),
            );
            let _ = AppendMenuW(menu, MF_STRING, MENU_NEW_WINDOW, w!("Window Snip"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_NEW_FREEFORM, w!("Freeform Snip"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_COLOR_PICK, w!("Color Picker"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE_QUIET, quiet_lbl);
            let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE_AUTOSAVE, autosave_lbl);
            let _ = AppendMenuW(menu, MF_STRING, MENU_REGISTER_DEFAULT, default_app_lbl);
            let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE_AUTOSTART, autostart_lbl);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, MENU_SHOW_EDITOR, w!("Open SnipRS Editor"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT, w!("Exit"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }
}

static REGISTER_EDITOR_CLASS: Once = Once::new();
const EDITOR_CLASS: windows::core::PCWSTR = w!("SnipRS_EditorWindow");

/// If a SnipRS instance is already running (e.g. in System Tray), wake it cleanly via message
/// instead of spawning a duplicate process.
pub fn try_notify_running_instance(action: usize) -> bool {
    // SAFETY: Read-only window lookup + asynchronous PostMessageW to our own window class.
    unsafe {
        if let Ok(hwnd) = FindWindowW(EDITOR_CLASS, None)
            && !hwnd.is_invalid()
        {
            return PostMessageW(hwnd, WM_REMOTE_ACTION, WPARAM(action), LPARAM(0)).is_ok();
        }
    }
    false
}

/// Mask key release (`0xFF`, unassigned) so releasing `Win` after intercepting `Win+PrtSc`
/// does not open the Windows Start Menu.
fn send_win_menu_mask_key() {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0xFF),
                wScan: 0,
                dwFlags: KEYEVENTF_KEYUP,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    // SAFETY: Standard Win32 SendInput with a single valid stack-allocated INPUT struct.
    unsafe {
        let _ = SendInput(&[input], size_of::<INPUT>() as i32);
    }
}

/// Ultra-lightweight low-level keyboard hook that ONLY checks `VK_SNAPSHOT` (`PrtSc` / `Win+PrtSc`).
/// Every other key immediately passes through via `CallNextHookEx` in <50 ns.
unsafe extern "system" fn prtsc_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: `lparam` points to a valid `KBDLLHOOKSTRUCT` when `code >= 0` in WH_KEYBOARD_LL.
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let is_injected = (kb.flags.0 & LLKHF_INJECTED.0) != 0;
        if !is_injected && kb.vkCode == u32::from(VK_SNAPSHOT.0) {
            let msg = wparam.0 as u32;
            if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                let target_raw = HOOK_TARGET_HWND.load(Ordering::Relaxed);
                if target_raw != 0 {
                    // SAFETY: Read-only modifier state queries.
                    let (win_down, ctrl_down, alt_down) = unsafe {
                        let win = (GetAsyncKeyState(i32::from(VK_LWIN.0)) as u16 & 0x8000) != 0
                            || (GetAsyncKeyState(i32::from(VK_RWIN.0)) as u16 & 0x8000) != 0;
                        let ctrl = (GetAsyncKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0;
                        let alt = (GetAsyncKeyState(i32::from(VK_MENU.0)) as u16 & 0x8000) != 0;
                        (win, ctrl, alt)
                    };
                    if !ctrl_down && !alt_down {
                        let target = HWND(target_raw as *mut std::ffi::c_void);
                        let action = if win_down {
                            send_win_menu_mask_key();
                            REMOTE_FULL_INSTANT
                        } else {
                            REMOTE_RECT_SNIP
                        };
                        SWALLOWED_PRTSC.store(true, Ordering::Relaxed);
                        // SAFETY: Asynchronous PostMessageW to our own main window HWND.
                        unsafe {
                            let _ =
                                PostMessageW(target, WM_REMOTE_ACTION, WPARAM(action), LPARAM(0));
                        }
                        return LRESULT(1);
                    }
                }
            } else if (msg == WM_KEYUP || msg == WM_SYSKEYUP)
                && SWALLOWED_PRTSC.swap(false, Ordering::Relaxed)
            {
                return LRESULT(1);
            }
        }
    }
    // SAFETY: Standard Win32 hook chain continuation.
    unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) }
}

pub fn run_editor(launch: EditorLaunch) -> SnipResult<()> {
    let start_in_tray = launch.start_in_tray;
    let start_with_snip = launch.start_with_snip;
    let mut state = Box::new(EditorState::new(launch)?);

    // SAFETY: Standard Win32 main window creation, hotkey registration, and message loop.
    unsafe {
        let hinst = GetModuleHandleW(None)
            .map_err(|e| SnipError::Win32("GetModuleHandleW", e.code().0 as u32))?;
        let hicon = state.app_icon.unwrap_or_default();
        REGISTER_EDITOR_CLASS.call_once(|| {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(editor_wnd_proc),
                hInstance: hinst.into(),
                hIcon: hicon,
                hIconSm: hicon,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: EDITOR_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        });

        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            EDITOR_CLASS,
            w!("SnipRS — Native Rust Snipping Tool"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1080,
            720,
            None,
            None,
            HINSTANCE::from(hinst),
            None,
        )
        .map_err(|e| SnipError::Win32("CreateWindowExW(Editor)", e.code().0 as u32))?;

        state.hwnd = hwnd;
        enable_dark_titlebar(hwnd);

        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        state.win_w = (rc.right - rc.left).max(1);
        state.win_h = (rc.bottom - rc.top).max(1);

        let state_ptr = (&mut *state as *mut EditorState) as isize;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr);

        let _ = RegisterHotKey(
            hwnd,
            HOTKEY_SNIP_ID,
            MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
            0x53,
        );

        // Install lightweight PrtSc / Win+PrtSc global hook (handles VK_SNAPSHOT only)
        HOOK_TARGET_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        let kb_hook = SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(prtsc_hook_proc),
            HINSTANCE::from(hinst),
            0,
        )
        .ok();

        if start_in_tray {
            state.hide_to_tray();
        } else if let Some(mode) = start_with_snip {
            state.hide_to_tray();
            state.trigger_snip(mode, true);
        } else {
            let _ = state.render();
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        HOOK_TARGET_HWND.store(0, Ordering::SeqCst);
        if let Some(h) = kb_hook {
            let _ = UnhookWindowsHookEx(h);
        }
        let _ = UnregisterHotKey(hwnd, HOTKEY_SNIP_ID);
        state.remove_tray_icon();
        if let Some(icon) = state.app_icon.take() {
            let _ = DestroyIcon(icon);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    }

    Ok(())
}

#[inline]
fn lparam_xy(lparam: LPARAM) -> (i32, i32) {
    let raw = lparam.0 as u32;
    let x = (raw & 0xFFFF) as i16 as i32;
    let y = ((raw >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

#[inline]
fn is_key_down(vk: u16) -> bool {
    // SAFETY: Read-only key state query.
    unsafe { (GetKeyState(i32::from(vk)) as u16 & 0x8000) != 0 }
}

unsafe extern "system" fn editor_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Pointer stored via SetWindowLongPtrW lives on `run_editor`'s stack until window teardown.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut EditorState;
    if ptr.is_null() {
        // SAFETY: Fallback before user data is attached.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let state = unsafe { &mut *ptr };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            let (w, h) = lparam_xy(lparam);
            if w > 0 && h > 0 {
                state.win_w = w;
                state.win_h = h;
                if !state.tray_active {
                    state.schedule_paint(false);
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            if !state.tray_active && state.dirty {
                let _ = state.render();
            }
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: Paired BeginPaint / EndPaint.
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                if !state.tray_active {
                    state.surface.present_rect(hdc, ps.rcPaint);
                }
                let _ = EndPaint(hwnd, &ps);
            }
            state.last_present = Instant::now();
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let in_canvas = state.mouse_y > HEADER_H
                && state.mouse_y < state.win_h - STATUS_H
                && state.base_image.is_some();
            let cursor_id = if in_canvas { IDC_CROSS } else { IDC_ARROW };
            // SAFETY: Sets system cursor.
            unsafe {
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
                    SetCursor(cur);
                }
            }
            LRESULT(1)
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_SNIP_ID {
                state.trigger_snip(state.snip_mode, true);
            }
            LRESULT(0)
        }
        WM_REMOTE_ACTION => {
            match wparam.0 {
                REMOTE_RECT_SNIP => state.trigger_snip(SnipMode::Rect, true),
                REMOTE_WINDOW_SNIP => state.trigger_snip(SnipMode::Window, true),
                REMOTE_FREEFORM_SNIP => state.trigger_snip(SnipMode::Freeform, true),
                REMOTE_FULL_INSTANT => state.trigger_instant_fullscreen(),
                REMOTE_COLOR_PICK => state.trigger_snip(SnipMode::ColorPicker, true),
                REMOTE_SHOW_EDITOR => state.restore_from_tray(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == NIN_BALLOONUSERCLICK_MSG {
                state.restore_from_tray();
            } else if event == WM_LBUTTONDBLCLK || event == WM_LBUTTONUP {
                state.trigger_snip(SnipMode::Rect, true);
            } else if event == WM_RBUTTONUP {
                state.show_tray_menu();
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            match cmd {
                MENU_NEW_RECT => state.trigger_snip(SnipMode::Rect, true),
                MENU_NEW_WINDOW => state.trigger_snip(SnipMode::Window, true),
                MENU_NEW_FREEFORM => state.trigger_snip(SnipMode::Freeform, true),
                MENU_NEW_FULL => state.trigger_instant_fullscreen(),
                MENU_COLOR_PICK => state.trigger_snip(SnipMode::ColorPicker, true),
                MENU_TOGGLE_QUIET => {
                    state.config.quiet_shortcut = !state.config.quiet_shortcut;
                    state.config.save();
                    let msg = if state.config.quiet_shortcut {
                        "Shortcuts will auto-save & copy silently without opening the Editor."
                    } else {
                        "Shortcuts will now open the Editor after each capture."
                    };
                    state.show_tray_balloon("SnipRS Quiet Mode", msg);
                }
                MENU_TOGGLE_AUTOSAVE => {
                    state.config.auto_save = !state.config.auto_save;
                    state.config.save();
                    let msg = if state.config.auto_save {
                        format!("Auto-save ON ({})", state.config.save_dir.display())
                    } else {
                        "Auto-save OFF".to_owned()
                    };
                    state.show_tray_balloon("SnipRS Auto-Save", &msg);
                }
                MENU_REGISTER_DEFAULT => match integration::register_default_app() {
                    Ok(_) => {
                        integration::open_default_apps_settings();
                        state.show_tray_balloon(
                                "SnipRS Registered",
                                "Search 'SnipRS' or 'ms-screenclip' in Default Apps to set it as default.",
                            );
                    }
                    Err(e) => {
                        state.show_tray_balloon("SnipRS Registration Error", &e.to_string());
                    }
                },
                MENU_TOGGLE_AUTOSTART => {
                    let next = !integration::is_autostart_enabled();
                    match integration::set_autostart(next) {
                        Ok(()) => {
                            let msg = if next {
                                "SnipRS will now start silently in Tray at Windows login."
                            } else {
                                "Removed SnipRS from Windows startup."
                            };
                            state.show_tray_balloon("SnipRS Startup", msg);
                        }
                        Err(e) => {
                            state.show_tray_balloon("SnipRS Startup Error", &e.to_string());
                        }
                    }
                }
                MENU_SHOW_EDITOR => state.restore_from_tray(),
                MENU_EXIT => {
                    // SAFETY: Destroys main window and exits cleanly.
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            if x == state.mouse_x && y == state.mouse_y {
                return LRESULT(0);
            }
            state.mouse_x = x;
            state.mouse_y = y;

            if state.panning {
                state.auto_fit = false;
                state.pan_x = state.pan_start_x + (x - state.pan_anchor_x) as f32;
                state.pan_y = state.pan_start_y + (y - state.pan_anchor_y) as f32;
                state.schedule_paint(false);
                return LRESULT(0);
            }

            if state.drawing
                && let Some(pt) = state.screen_to_image(x, y)
            {
                let col = PALETTE[state.color_idx];
                let width = state.stroke_width;
                match state.tool {
                    ToolKind::Pen => {
                        state.append_pen_point(pt);
                    }
                    ToolKind::Highlighter => {
                        let mut points = match state.active_preview.take() {
                            Some(Annotation::Stroke { points, .. }) => points,
                            _ => vec![state.drag_start_img],
                        };
                        let push = match points.last() {
                            Some(last) => (last.x - pt.x).hypot(last.y - pt.y) >= 2.0,
                            None => true,
                        };
                        if push {
                            points.push(pt);
                        }
                        state.update_preview_incremental(Annotation::Stroke {
                            points,
                            color: col,
                            width,
                            highlighter: true,
                        });
                    }
                    ToolKind::Arrow => {
                        state.update_preview_incremental(Annotation::Arrow {
                            start: state.drag_start_img,
                            end: pt,
                            color: col,
                            width,
                        });
                    }
                    ToolKind::Rect => {
                        state.update_preview_incremental(Annotation::Rect {
                            start: state.drag_start_img,
                            end: pt,
                            color: col,
                            width,
                        });
                    }
                    ToolKind::Ellipse => {
                        state.update_preview_incremental(Annotation::Ellipse {
                            start: state.drag_start_img,
                            end: pt,
                            color: col,
                            width,
                        });
                    }
                    ToolKind::Line => {
                        state.update_preview_incremental(Annotation::Line {
                            start: state.drag_start_img,
                            end: pt,
                            color: col,
                            width,
                        });
                    }
                    ToolKind::Redact => {
                        let r = RectI::normalized(
                            state.drag_start_img.x.round() as i32,
                            state.drag_start_img.y.round() as i32,
                            pt.x.round() as i32,
                            pt.y.round() as i32,
                        );
                        state.update_preview_incremental(Annotation::Redact {
                            rect: r,
                            block_size: (width as u32 * 3).max(10),
                        });
                    }
                    ToolKind::Crop => {
                        state.pending_crop = Some(RectI::normalized(
                            state.drag_start_img.x.round() as i32,
                            state.drag_start_img.y.round() as i32,
                            pt.x.round() as i32,
                            pt.y.round() as i32,
                        ));
                    }
                }
                state.schedule_paint(false);
                return LRESULT(0);
            }

            // Only repaint toolbar when hovered button actually changes!
            let next_hover = state
                .buttons
                .iter()
                .position(|b| !b.disabled && b.rect.contains(x, y));
            if next_hover != state.hovered_btn {
                state.hovered_btn = next_hover;
                state.schedule_paint(false);
            }
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            state.panning = true;
            state.pan_anchor_x = x;
            state.pan_anchor_y = y;
            state.pan_start_x = state.pan_x;
            state.pan_start_y = state.pan_y;
            // SAFETY: Captures mouse for smooth canvas panning.
            unsafe {
                SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            if state.panning {
                state.panning = false;
                // SAFETY: Releases capture acquired on WM_MBUTTONDOWN.
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            state.mouse_x = x;
            state.mouse_y = y;

            let clicked = state
                .buttons
                .iter()
                .find(|b| !b.disabled && b.rect.contains(x, y))
                .map(|b| b.action);
            if let Some(action) = clicked {
                state.perform_action(action);
                return LRESULT(0);
            }

            if is_key_down(VK_SPACE.0) && y > HEADER_H && y < state.win_h - STATUS_H {
                state.panning = true;
                state.pan_anchor_x = x;
                state.pan_anchor_y = y;
                state.pan_start_x = state.pan_x;
                state.pan_start_y = state.pan_y;
                // SAFETY: Captures mouse while Space-panning.
                unsafe {
                    SetCapture(hwnd);
                }
                return LRESULT(0);
            }

            if y > HEADER_H
                && y < state.win_h - STATUS_H
                && let Some(pt) = state.screen_to_image(x, y)
            {
                state.drawing = true;
                state.drag_start_img = pt;
                state.prev_preview_bounds = None;
                let col = PALETTE[state.color_idx];
                let width = state.stroke_width;
                match state.tool {
                    ToolKind::Pen => {
                        state.active_preview = Some(Annotation::Stroke {
                            points: vec![pt],
                            color: col,
                            width,
                            highlighter: false,
                        });
                        if let Some(baked) = &mut state.baked_image {
                            draw_capsule(baked, pt, pt, (width * 0.5).max(0.75), col);
                        }
                    }
                    ToolKind::Highlighter => {
                        state.update_preview_incremental(Annotation::Stroke {
                            points: vec![pt],
                            color: col,
                            width,
                            highlighter: true,
                        });
                    }
                    ToolKind::Crop => {
                        state.pending_crop = Some(RectI::normalized(
                            pt.x.round() as i32,
                            pt.y.round() as i32,
                            pt.x.round() as i32,
                            pt.y.round() as i32,
                        ));
                    }
                    _ => {}
                }
                // SAFETY: Captures mouse while drawing an annotation.
                unsafe {
                    SetCapture(hwnd);
                }
                state.schedule_paint(true);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if state.panning {
                state.panning = false;
                // SAFETY: Releases mouse capture.
                unsafe {
                    let _ = ReleaseCapture();
                }
                return LRESULT(0);
            }
            if state.drawing {
                state.drawing = false;
                // SAFETY: Releases mouse capture acquired on WM_LBUTTONDOWN.
                unsafe {
                    let _ = ReleaseCapture();
                }
                state.commit_active_preview();
                state.schedule_paint(true);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if state.base_image.is_some() {
                let delta = ((wparam.0 >> 16) as u16 as i16) as f32;
                let factor = if delta > 0.0 { 1.15 } else { 1.0 / 1.15 };
                state.auto_fit = false;
                state.zoom = (state.zoom * factor).clamp(0.1, 12.0);
                state.schedule_paint(true);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl = is_key_down(VK_CONTROL.0);
            let shift = is_key_down(VK_SHIFT.0);
            if ctrl && shift && vk == b'T' as u16 {
                state.perform_action(UiAction::OcrCopy);
            } else if ctrl {
                match vk as u8 {
                    b'N' => state.perform_action(UiAction::NewSnip),
                    b'C' => state.perform_action(UiAction::CopyImage),
                    b'S' => state.perform_action(UiAction::SaveImage),
                    b'O' => state.perform_action(UiAction::OpenImage),
                    b'Z' => state.perform_action(UiAction::Undo),
                    b'Y' => state.perform_action(UiAction::Redo),
                    b'0' => state.perform_action(UiAction::ZoomFit),
                    b'1' => state.perform_action(UiAction::Zoom100),
                    _ => {}
                }
            } else if vk == VK_RETURN.0 && state.pending_crop.is_some() {
                state.perform_action(UiAction::ApplyCrop);
            } else if vk == VK_ESCAPE.0 && state.pending_crop.is_some() {
                state.perform_action(UiAction::CancelCrop);
            } else {
                match vk as u8 {
                    b'1' => state.perform_action(UiAction::SetTool(ToolKind::Pen)),
                    b'2' => state.perform_action(UiAction::SetTool(ToolKind::Highlighter)),
                    b'3' => state.perform_action(UiAction::SetTool(ToolKind::Arrow)),
                    b'4' => state.perform_action(UiAction::SetTool(ToolKind::Rect)),
                    b'5' => state.perform_action(UiAction::SetTool(ToolKind::Ellipse)),
                    b'6' => state.perform_action(UiAction::SetTool(ToolKind::Line)),
                    b'7' => state.perform_action(UiAction::SetTool(ToolKind::Redact)),
                    b'8' => state.perform_action(UiAction::SetTool(ToolKind::Crop)),
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // SAFETY: Tears down window cleanly.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: Exits main Win32 message loop.
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => {
            // SAFETY: Default Win32 message processing.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

/// Open an image directly from a path passed on the CLI.
pub fn load_cli_image(path: &Path) -> SnipResult<ImageBuf> {
    ImageBuf::load_from_path(path)
}
