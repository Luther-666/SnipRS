use std::mem::size_of;
use std::path::Path;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT, UpdateWindow,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, ReleaseCapture, SendInput, SetCapture,
    UnregisterHotKey, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RETURN,
    VK_RWIN, VK_SHIFT, VK_SNAPSHOT, VK_SPACE,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CS_DBLCLKS, CW_USEDEFAULT, CallNextHookEx, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW,
    GWLP_USERDATA, GetClientRect, GetCursorPos, GetMessageW, GetWindowLongPtrW, HHOOK, HICON,
    IDC_ARROW, IDC_CROSS, IDC_IBEAM, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LoadCursorW, MF_SEPARATOR,
    MF_STRING, MINMAXINFO, MSG, PostMessageW, PostQuitMessage, RegisterClassExW, SW_HIDE,
    SW_RESTORE, SW_SHOW, SendMessageW, SetCursor, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowsHookExW, ShowWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_APP, WM_CHAR, WM_CLOSE, WM_COMMAND,
    WM_COPYDATA, WM_DESTROY, WM_ENDSESSION, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_HOTKEY, WM_KEYDOWN,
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
use crate::pin;
use crate::raster::{
    Annotation, AnnotationStack, PALETTE, PointF, RectI, ToolKind, copy_subrect, draw_capsule,
    render_annotation,
};
use crate::storage::{self, AppConfig, RecentSnip};
use crate::views::{
    self, ActivePage, ActiveTextEdit, DEFAULT_WINDOW_H, DEFAULT_WINDOW_W, HitStyle, MIN_WINDOW_H,
    MIN_WINDOW_W, RECENT_ROW_H, UiAction, UiHitItem, ViewModel,
};
use crate::win_gdi::{FrameSurface, create_app_icon, enable_dark_titlebar};

const HOTKEY_SNIP_ID: i32 = 1;
const WM_TRAY_ICON: u32 = WM_APP + 10;
const WM_REMOTE_ACTION: u32 = WM_APP + 11;
const TRAY_ICON_ID: u32 = 1001;
const COPYDATA_OPEN_IMAGE_MAGIC: usize = 0x534E_4950;
const RECENT_SCAN_LIMIT: usize = 100;

pub const REMOTE_RECT_SNIP: usize = 1;
pub const REMOTE_WINDOW_SNIP: usize = 2;
pub const REMOTE_FREEFORM_SNIP: usize = 3;
pub const REMOTE_FULL_INSTANT: usize = 4;
pub const REMOTE_COLOR_PICK: usize = 5;
pub const REMOTE_SHOW_EDITOR: usize = 6;
pub const REMOTE_EXIT: usize = 7;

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
const MENU_PIN_LAST: usize = 2012;
const MENU_CHANGE_FOLDER: usize = 2013;
const MENU_OPEN_FOLDER: usize = 2014;
const NIN_BALLOONUSERCLICK_MSG: u32 = 0x0405;

static HOOK_TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static SNIP_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static SWALLOWED_PRTSC: AtomicBool = AtomicBool::new(false);

struct SnipInProgressGuard;

impl SnipInProgressGuard {
    fn try_enter() -> Option<Self> {
        if SNIP_IN_PROGRESS.swap(true, Ordering::SeqCst) {
            None
        } else {
            Some(Self)
        }
    }
}

impl Drop for SnipInProgressGuard {
    fn drop(&mut self) {
        SNIP_IN_PROGRESS.store(false, Ordering::SeqCst);
    }
}

/// RAII guard guaranteeing pinned windows hidden before a capture are restored on EVERY exit path.
struct PinRestoreGuard(bool);

impl PinRestoreGuard {
    fn disarm(&mut self) {
        self.0 = false;
    }
}

impl Drop for PinRestoreGuard {
    fn drop(&mut self) {
        if self.0 {
            pin::restore_all();
        }
    }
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
    tray_icon_added: bool,
    window_hidden: bool,
    close_hint_shown: bool,
    exit_requested: bool,

    config: AppConfig,
    snip_mode: SnipMode,
    delay_secs: u8,

    active_page: ActivePage,
    sidebar_user_collapsed: bool,

    tool: ToolKind,
    color_idx: usize,
    stroke_width: f32,
    next_step_number: u32,

    /// Original unannotated capture (retained across hide_to_tray so work is never lost).
    base_image: Option<ImageBuf>,
    /// Committed annotations baked once (lazily dropped on hide_to_tray and rebuilt on restore).
    committed_image: Option<ImageBuf>,
    /// Live display image (= `committed_image` + incremental active preview).
    baked_image: Option<ImageBuf>,
    annotations: AnnotationStack,
    active_preview: Option<Annotation>,
    prev_preview_bounds: Option<RectI>,
    pending_crop: Option<RectI>,
    active_text: Option<ActiveTextEdit>,
    pending_surrogate: Option<u16>,

    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    auto_fit: bool,

    recent_snips: Vec<RecentSnip>,
    recent_ocr: views::RecentOcr,
    recent_search: String,
    recent_search_focused: bool,
    recent_scroll_y: i32,
    max_recent_scroll: i32,

    settings_scroll_y: i32,
    max_settings_scroll: i32,
    autostart_enabled: bool,
    default_app_registered: bool,

    win_w: i32,
    win_h: i32,
    mouse_x: i32,
    mouse_y: i32,
    hovered_hit: Option<usize>,
    drawing: bool,
    panning: bool,
    pan_anchor_x: i32,
    pan_anchor_y: i32,
    pan_start_x: f32,
    pan_start_y: f32,
    drag_start_img: PointF,

    status_text: String,
    hits: Vec<UiHitItem>,
    dirty: bool,
    last_present: Instant,
    surface: FrameSurface,
}

fn blur_radius_for_stroke(stroke_width: f32) -> u32 {
    ((stroke_width.round().max(1.0) as u32).saturating_mul(3)).clamp(6, 24)
}

fn text_font_size_for_stroke(stroke_width: f32) -> f32 {
    (stroke_width * 4.5).clamp(14.0, 64.0)
}

fn step_radius_for_stroke(stroke_width: f32) -> f32 {
    (stroke_width * 2.5 + 8.0).clamp(12.0, 28.0)
}

fn sanitize_pasted_text(raw: &str, allow_newlines: bool) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len());
    for ch in normalized.chars() {
        if ch == '\n' {
            if allow_newlines {
                out.push('\n');
            } else {
                break;
            }
        } else if ch == '\t' {
            out.push(' ');
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

fn decode_wm_char_unit(pending_surrogate: &mut Option<u16>, unit: u16) -> Option<char> {
    if (0xD800..=0xDBFF).contains(&unit) {
        *pending_surrogate = Some(unit);
        return None;
    }
    if (0xDC00..=0xDFFF).contains(&unit) {
        if let Some(hi) = pending_surrogate.take() {
            return char::decode_utf16([hi, unit]).next().and_then(Result::ok);
        }
        return None;
    }
    *pending_surrogate = None;
    char::from_u32(u32::from(unit))
}

fn clean_canonical_path(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = canonical.to_string_lossy();
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        s.into_owned()
    }
}

fn save_image_preserving_save_dir(img: &ImageBuf, target_path: &Path) -> SnipResult<()> {
    img.save_to_path(target_path)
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
            tray_icon_added: false,
            window_hidden: launch.start_in_tray || launch.start_with_snip.is_some(),
            close_hint_shown: false,
            exit_requested: false,
            config,
            snip_mode,
            delay_secs,
            active_page: ActivePage::Editor,
            sidebar_user_collapsed: false,
            tool: ToolKind::Pen,
            color_idx: 0,
            stroke_width: 4.0,
            next_step_number: 1,
            base_image: None,
            committed_image: None,
            baked_image: None,
            annotations: AnnotationStack::default(),
            active_preview: None,
            prev_preview_bounds: None,
            pending_crop: None,
            active_text: None,
            pending_surrogate: None,
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            auto_fit: true,
            recent_snips: Vec::new(),
            recent_ocr: views::RecentOcr::default(),
            recent_search: String::new(),
            recent_search_focused: false,
            recent_scroll_y: 0,
            max_recent_scroll: 0,
            settings_scroll_y: 0,
            max_settings_scroll: 0,
            autostart_enabled: false,
            default_app_registered: false,
            win_w: DEFAULT_WINDOW_W,
            win_h: DEFAULT_WINDOW_H,
            mouse_x: -1,
            mouse_y: -1,
            hovered_hit: None,
            drawing: false,
            panning: false,
            pan_anchor_x: 0,
            pan_anchor_y: 0,
            pan_start_x: 0.0,
            pan_start_y: 0.0,
            drag_start_img: PointF { x: 0.0, y: 0.0 },
            status_text: launch.initial_status.unwrap_or_else(|| {
                "Ready — PrtSc: Rect | Win+PrtSc: Fullscreen | Ctrl+Shift+S: Snip".to_owned()
            }),
            hits: Vec::with_capacity(64),
            dirty: true,
            last_present: Instant::now() - Duration::from_millis(20),
            surface,
        };
        if let Some(img) = launch.initial_image {
            s.set_image(img, false);
        }
        Ok(s)
    }

    fn sidebar_width(&self) -> i32 {
        views::compute_sidebar_width(self.win_w, self.sidebar_user_collapsed)
    }

    fn viewport_rect(&self) -> RectI {
        views::editor_viewport_rect(self.win_w, self.win_h, self.sidebar_width())
    }

    fn refresh_recent_snips(&mut self) {
        self.recent_ocr.reset();
        self.recent_snips = storage::list_recent_snips(&self.config.save_dir, RECENT_SCAN_LIMIT);
        self.recent_scroll_y = self.recent_scroll_y.clamp(0, self.max_recent_scroll);
        self.dirty = true;
    }

    fn refresh_integration_status(&mut self) {
        self.autostart_enabled = integration::is_autostart_enabled();
        self.default_app_registered = integration::is_registered_default_app();
    }

    fn ensure_baked(&mut self) {
        if self.baked_image.is_none() {
            self.rebake_committed();
        }
    }

    fn set_image(&mut self, img: ImageBuf, auto_actions: bool) {
        let dims = format!("{} × {} px", img.width, img.height);
        self.annotations.clear();
        self.active_preview = None;
        self.prev_preview_bounds = None;
        self.pending_crop = None;
        self.active_text = None;
        self.pending_surrogate = None;
        self.next_step_number = 1;
        self.auto_fit = true;
        self.pan_x = 0.0;
        self.pan_y = 0.0;

        if self.window_hidden {
            self.committed_image = None;
            self.baked_image = None;
            self.base_image = Some(img);
        } else {
            self.committed_image = Some(img.clone());
            self.baked_image = Some(img.clone());
            self.base_image = Some(img);
        }
        self.dirty = true;

        if auto_actions {
            let source = self.baked_image.as_ref().or(self.base_image.as_ref());
            if let Some(cur) = source {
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
                            if !self.window_hidden {
                                self.refresh_recent_snips();
                            }
                        }
                        Err(e) => msg.push_str(&format!(" • Auto-save failed: {e}")),
                    }
                }
                self.status_text = msg;
            }
        }
    }

    fn open_path_in_editor(&mut self, path: &Path) {
        match ImageBuf::load_from_path(path) {
            Ok(img) => {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("image")
                    .to_owned();
                self.set_image(img, false);
                self.active_page = ActivePage::Editor;
                self.status_text = format!("Opened {name}");
            }
            Err(e) => {
                self.status_text = format!("Open failed: {e}");
            }
        }
    }

    fn install_committed(&mut self, committed: ImageBuf) {
        if self
            .committed_image
            .as_ref()
            .is_some_and(|old| (old.width, old.height) != (committed.width, committed.height))
        {
            self.pending_crop = None;
            self.auto_fit = true;
            self.pan_x = 0.0;
            self.pan_y = 0.0;
        }
        self.baked_image = Some(committed.clone());
        self.committed_image = Some(committed);
        self.prev_preview_bounds = None;
        self.active_preview = None;
        self.dirty = true;
    }

    fn rebake_committed(&mut self) {
        if let Some(ref base) = self.base_image {
            match self.annotations.bake(base, None) {
                Ok(committed) => self.install_committed(committed),
                Err(e) => {
                    // Never expose an uncropped or stale image if replay fails.
                    self.baked_image = None;
                    self.committed_image = None;
                    self.status_text = format!("Could not restore edits: {e}");
                }
            }
        }
    }

    fn update_preview_incremental(&mut self, preview: Annotation) {
        self.ensure_baked();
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

    fn sync_active_text_preview(&mut self) {
        self.ensure_baked();
        if let (Some(committed), Some(baked)) = (&self.committed_image, &mut self.baked_image) {
            if let Some(old_b) = self.prev_preview_bounds.take() {
                copy_subrect(baked, committed, old_b);
            }
            if let Some(ref te) = self.active_text
                && !te.text.is_empty()
            {
                let ann = Annotation::Text {
                    pos: te.pos,
                    text: te.text.clone(),
                    color: te.color,
                    font_size: te.font_size,
                };
                let b = ann.bounds();
                render_annotation(baked, &ann);
                self.prev_preview_bounds = Some(b);
            }
        }
        self.dirty = true;
    }

    fn commit_active_text(&mut self) {
        let Some(te) = self.active_text.take() else {
            return;
        };
        self.pending_surrogate = None;
        if te.text.trim().is_empty() {
            // Restore any cleared preview rect without pushing an empty annotation
            if let (Some(committed), Some(baked)) = (&self.committed_image, &mut self.baked_image)
                && let Some(old_b) = self.prev_preview_bounds.take()
            {
                copy_subrect(baked, committed, old_b);
            }
            self.dirty = true;
            return;
        }

        let ann = Annotation::Text {
            pos: te.pos,
            text: te.text,
            color: te.color,
            font_size: te.font_size,
        };
        let bounds = ann.bounds();
        self.ensure_baked();
        if let (Some(committed), Some(baked)) = (&mut self.committed_image, &mut self.baked_image) {
            if let Some(old_b) = self.prev_preview_bounds.take() {
                copy_subrect(baked, committed, old_b);
            }
            render_annotation(baked, &ann);
            copy_subrect(committed, baked, bounds);
        }
        self.annotations.push(ann);
        self.status_text = "Text added".to_owned();
        self.dirty = true;
    }

    fn cancel_active_text(&mut self) {
        if self.active_text.take().is_some() {
            self.pending_surrogate = None;
            if let (Some(committed), Some(baked)) = (&self.committed_image, &mut self.baked_image)
                && let Some(old_b) = self.prev_preview_bounds.take()
            {
                copy_subrect(baked, committed, old_b);
            }
            self.status_text = "Text cancelled".to_owned();
            self.dirty = true;
        }
    }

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
        let Some(ann) = self.active_preview.take() else {
            return;
        };
        let is_empty_box = match &ann {
            Annotation::Redact { rect, .. } | Annotation::Blur { rect, .. } => {
                rect.width() < 2 || rect.height() < 2
            }
            _ => false,
        };
        if is_empty_box {
            if let (Some(committed), Some(baked)) = (&self.committed_image, &mut self.baked_image)
                && let Some(old_b) = self.prev_preview_bounds.take()
            {
                copy_subrect(baked, committed, old_b);
            }
            self.dirty = true;
            return;
        }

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

    fn stamp_step_at(&mut self, pt: PointF) {
        self.ensure_baked();
        let number = self.next_step_number;
        let radius = step_radius_for_stroke(self.stroke_width);
        let ann = Annotation::Step {
            pos: pt,
            number,
            color: PALETTE[self.color_idx],
            radius,
        };
        let bounds = ann.bounds();
        if let (Some(committed), Some(baked)) = (&mut self.committed_image, &mut self.baked_image) {
            render_annotation(baked, &ann);
            copy_subrect(committed, baked, bounds);
        }
        self.annotations.push(ann);
        self.next_step_number = number.saturating_add(1);
        self.status_text = format!("Placed step #{number} (next: #{})", self.next_step_number);
        self.dirty = true;
    }

    fn compute_image_screen_rect(&mut self) -> Option<RectI> {
        let (iw, ih) = self
            .baked_image
            .as_ref()
            .or(self.base_image.as_ref())
            .map(|i| (i.width, i.height))?;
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
        let (iw, ih) = self
            .baked_image
            .as_ref()
            .or(self.base_image.as_ref())
            .map(|i| (i.width, i.height))?;
        let x = ((sx - rc.left) as f32 / self.zoom).clamp(0.0, iw as f32);
        let y = ((sy - rc.top) as f32 / self.zoom).clamp(0.0, ih as f32);
        Some(PointF { x, y })
    }

    fn render(&mut self) -> SnipResult<()> {
        let w = self.win_w.max(1) as u32;
        let h = self.win_h.max(1) as u32;
        self.surface.ensure_size(w, h)?;
        if self.active_page == ActivePage::Editor {
            self.ensure_baked();
        }

        let img_rect = if self.active_page == ActivePage::Editor {
            self.compute_image_screen_rect()
        } else {
            None
        };
        let base_dims = self
            .baked_image
            .as_ref()
            .or(self.base_image.as_ref())
            .map(|i| (i.width, i.height));
        let open_pin_count = pin::open_count();
        self.recent_ocr.sync(
            self.hwnd,
            self.active_page == ActivePage::Recent,
            &self.recent_snips,
            &self.recent_search,
        );

        let vm = ViewModel {
            win_w: self.win_w,
            win_h: self.win_h,
            active_page: self.active_page,
            sidebar_user_collapsed: self.sidebar_user_collapsed,
            hovered_hit: self.hovered_hit,
            tool: self.tool,
            color_idx: self.color_idx,
            stroke_width: self.stroke_width,
            next_step_number: self.next_step_number,
            can_undo: self.annotations.can_undo(),
            can_redo: self.annotations.can_redo(),
            base_dims,
            baked_image: self.baked_image.as_ref(),
            img_rect,
            zoom: self.zoom,
            pending_crop: self.pending_crop,
            active_text: self.active_text.as_ref(),
            config: &self.config,
            recent_snips: &self.recent_snips,
            recent_ocr: &self.recent_ocr,
            recent_search: &self.recent_search,
            recent_search_focused: self.recent_search_focused,
            recent_scroll_y: self.recent_scroll_y,
            settings_scroll_y: self.settings_scroll_y,
            autostart_enabled: self.autostart_enabled,
            default_app_registered: self.default_app_registered,
            open_pin_count,
            status_text: &self.status_text,
        };

        let metrics = views::build_layout(&vm, &mut self.hits);
        self.max_recent_scroll = metrics.max_recent_scroll;
        self.max_settings_scroll = metrics.max_settings_scroll;
        self.recent_scroll_y = self.recent_scroll_y.clamp(0, self.max_recent_scroll);
        self.settings_scroll_y = self.settings_scroll_y.clamp(0, self.max_settings_scroll);

        // Refresh hovered index against fresh layout
        self.hovered_hit = self.hit_test_index(self.mouse_x, self.mouse_y);

        let vm_final = ViewModel {
            hovered_hit: self.hovered_hit,
            recent_scroll_y: self.recent_scroll_y,
            settings_scroll_y: self.settings_scroll_y,
            ..vm
        };
        views::render_ui(&mut self.surface, &vm_final, &self.hits);
        self.dirty = false;
        Ok(())
    }

    fn hit_test_index(&self, x: i32, y: i32) -> Option<usize> {
        self.hits
            .iter()
            .enumerate()
            .rev()
            .find(|(_, item)| !item.disabled && item.rect.contains(x, y))
            .map(|(idx, _)| idx)
    }

    fn schedule_paint(&mut self, force_now: bool) {
        self.dirty = true;
        if self.hwnd.is_invalid() || self.window_hidden {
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

    fn change_save_folder(&mut self, notify_balloon_if_hidden: bool) {
        if let Some(dir) = storage::pick_save_folder(self.hwnd) {
            self.config.save_dir = dir;
            self.config.save();
            self.recent_scroll_y = 0;
            if !self.window_hidden {
                self.refresh_recent_snips();
            }
            self.status_text = format!("Folder updated: {}", self.config.save_dir.display());
            if notify_balloon_if_hidden && self.window_hidden {
                self.show_tray_balloon(
                    "SnipRS Save Folder",
                    &format!(
                        "Screenshots will save to {}",
                        self.config.save_dir.display()
                    ),
                );
            }
        }
    }

    fn pin_current_image(&mut self) {
        self.commit_active_text();
        self.ensure_baked();
        let Some(img) = self.baked_image.clone() else {
            self.status_text = "Nothing to pin yet".to_owned();
            return;
        };
        match pin::pin_image(img) {
            Ok(()) => {
                self.status_text =
                    "Pinned to screen (drag move • wheel zoom • right-click/Esc close)".to_owned();
            }
            Err(e) => {
                self.status_text = format!("Pin failed: {e}");
            }
        }
    }

    fn pin_last_snip(&mut self) {
        let candidate = if let Some(ref baked) = self.baked_image {
            Some(baked.clone())
        } else if let Some(ref base) = self.base_image {
            match self.annotations.bake(base, None) {
                Ok(img) => Some(img),
                Err(e) => {
                    self.status_text = format!("Pin failed: {e}");
                    return;
                }
            }
        } else {
            storage::list_recent_snips(&self.config.save_dir, 1)
                .first()
                .and_then(|s| ImageBuf::load_from_path(&s.path).ok())
        };

        match candidate {
            Some(img) => match pin::pin_image(img) {
                Ok(()) => {
                    self.status_text = "Pinned last snip to screen".to_owned();
                    if self.window_hidden {
                        self.show_tray_balloon(
                            "SnipRS Pin",
                            "Pinned to screen — drag to move, wheel to zoom, right-click/Esc to close.",
                        );
                    }
                }
                Err(e) => {
                    self.status_text = format!("Pin failed: {e}");
                    if self.window_hidden {
                        self.show_tray_balloon("SnipRS Pin Error", &self.status_text);
                    }
                }
            },
            None => {
                self.status_text = "No screenshot available to pin yet".to_owned();
                if self.window_hidden {
                    self.show_tray_balloon("SnipRS Pin", "No screenshot available to pin yet.");
                }
            }
        }
    }

    fn trigger_snip(&mut self, mode: SnipMode, from_shortcut: bool) {
        let Some(_snip_guard) = SnipInProgressGuard::try_enter() else {
            return;
        };
        self.commit_active_text();
        let was_visible = !self.window_hidden;
        let stay_quiet = from_shortcut && self.config.quiet_shortcut;

        let pins_hidden = pin::hide_all();
        let mut pin_guard = PinRestoreGuard(pins_hidden);

        if was_visible {
            // SAFETY: Hides our own window temporarily during capture.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        if was_visible || pins_hidden {
            std::thread::sleep(Duration::from_millis(130));
        }

        let res = run_snip_overlay(mode, self.delay_secs);

        if self.exit_requested {
            pin_guard.disarm();
            pin::close_all();
            // SAFETY: Exits cleanly after modal overlay unwound on REMOTE_EXIT.
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
            return;
        }

        // Restore all pins before showing notifications or restoring Editor
        drop(pin_guard);

        match res {
            Ok(SnipOutcome::Image(img)) => {
                if stay_quiet {
                    let dims = format!("{}×{}", img.width, img.height);
                    let copied = clipboard::copy_image(&img).is_ok();
                    let saved = if self.config.auto_save {
                        Some(storage::auto_save_image(&self.config, &img))
                    } else {
                        None
                    };
                    let msg = match saved {
                        Some(Ok(path)) => {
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
                        Some(Err(e)) => {
                            if copied {
                                format!("Copied ({dims}) — save failed: {e}")
                            } else {
                                format!("Save failed: {e}")
                            }
                        }
                        None => {
                            if copied {
                                format!("Captured {dims} & copied. Click to edit.")
                            } else {
                                format!("Captured {dims}. Click to edit.")
                            }
                        }
                    };
                    self.set_image(img, false);
                    self.status_text = msg.clone();
                    self.hide_to_tray();
                    self.show_tray_balloon("SnipRS — Saved & Copied", &msg);
                } else {
                    self.active_page = ActivePage::Editor;
                    self.window_hidden = false;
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
                    self.hide_to_tray();
                    self.show_tray_balloon("SnipRS Color Picker", &self.status_text);
                }
            }
            Ok(SnipOutcome::Cancelled) => {
                if was_visible && !stay_quiet {
                    self.status_text = "Snip cancelled".to_owned();
                    self.restore_from_tray();
                } else {
                    self.hide_to_tray();
                }
            }
            Err(e) => {
                self.status_text = format!("Capture failed: {e}");
                if was_visible && !stay_quiet {
                    self.restore_from_tray();
                } else {
                    self.hide_to_tray();
                    self.show_tray_balloon("SnipRS Error", &self.status_text);
                }
            }
        }
        if !self.window_hidden {
            self.schedule_paint(true);
        }
    }

    /// Instant fullscreen screenshot (`Win+PrtSc` or Tray Instant Fullscreen).
    fn trigger_instant_fullscreen(&mut self) {
        let Some(_snip_guard) = SnipInProgressGuard::try_enter() else {
            return;
        };
        self.commit_active_text();
        let was_visible = !self.window_hidden;
        let stay_quiet = self.config.quiet_shortcut || self.window_hidden;

        let pins_hidden = pin::hide_all();
        let _pin_guard = PinRestoreGuard(pins_hidden);

        if was_visible {
            // SAFETY: Briefly hides editor so it doesn't appear in its own screenshot.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        if was_visible || pins_hidden {
            std::thread::sleep(Duration::from_millis(130));
        }

        let cap = capture::capture_virtual_screen();
        drop(_pin_guard);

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
                    self.active_page = ActivePage::Editor;
                    self.restore_from_tray();
                } else {
                    self.hide_to_tray();
                    self.show_tray_balloon("SnipRS — Fullscreen Saved", &msg);
                }
            }
            Err(e) => {
                let msg = format!("Fullscreen capture failed: {e}");
                self.status_text = msg.clone();
                if was_visible && !stay_quiet {
                    self.restore_from_tray();
                } else {
                    self.hide_to_tray();
                    self.show_tray_balloon("SnipRS Error", &msg);
                }
            }
        }
    }

    fn perform_action(&mut self, action: UiAction) {
        if !matches!(
            action,
            UiAction::FocusRecentSearch | UiAction::ClearRecentSearch
        ) {
            self.recent_search_focused = false;
        }

        // Commit pending inline text before actions that leave or export the canvas
        if !matches!(
            action,
            UiAction::SetColor(_) | UiAction::StrokeDec | UiAction::StrokeInc | UiAction::Undo
        ) {
            self.commit_active_text();
        }

        match action {
            UiAction::ToggleSidebar => {
                if self.win_w >= views::SIDEBAR_AUTO_COLLAPSE_W {
                    self.sidebar_user_collapsed = !self.sidebar_user_collapsed;
                }
            }
            UiAction::SetPage(page) => {
                self.active_page = page;
                match page {
                    ActivePage::Editor => self.ensure_baked(),
                    ActivePage::Recent => self.refresh_recent_snips(),
                    ActivePage::Settings => self.refresh_integration_status(),
                }
            }
            UiAction::QuickCapture(mode) => {
                self.snip_mode = mode;
                self.config.default_mode = mode.to_u8();
                self.config.save();
                self.status_text = format!("Starting {} capture...", mode.label());
                self.trigger_snip(mode, false);
                return;
            }
            UiAction::ChangeSaveFolder => {
                self.change_save_folder(false);
            }
            UiAction::HideToTray => {
                self.hide_to_tray();
                return;
            }
            UiAction::NewSnip => {
                self.trigger_snip(self.snip_mode, false);
                return;
            }
            UiAction::PinImage => {
                self.pin_current_image();
            }
            UiAction::OcrCopy => {
                self.ensure_baked();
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
                self.ensure_baked();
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
                self.ensure_baked();
                if let Some(ref img) = self.baked_image {
                    match storage::save_file_dialog(self.hwnd, &self.config.save_dir) {
                        Ok(Some(path)) => match save_image_preserving_save_dir(img, &path) {
                            Ok(()) => {
                                self.status_text = format!("Saved to {}", path.display());
                                self.refresh_recent_snips();
                            }
                            Err(e) => self.status_text = format!("Save failed: {e}"),
                        },
                        Ok(None) => {}
                        Err(e) => self.status_text = format!("Save dialog error: {e}"),
                    }
                }
            }
            UiAction::OpenImage => match storage::open_file_dialog(self.hwnd) {
                Ok(Some(path)) => self.open_path_in_editor(&path),
                Ok(None) | Err(SnipError::Cancelled) => {}
                Err(e) => self.status_text = format!("Open dialog error: {e}"),
            },
            UiAction::SetTool(t) => {
                self.tool = t;
                if t != ToolKind::Crop {
                    self.pending_crop = None;
                }
                self.status_text = match t {
                    ToolKind::Text => {
                        "Text tool — click canvas to type (Enter: commit, Shift+Enter: newline)"
                            .to_owned()
                    }
                    ToolKind::Step => format!(
                        "Step tool — click canvas to stamp #{} (right-click to reset)",
                        self.next_step_number
                    ),
                    ToolKind::Blur => "Blur tool — drag over sensitive regions to blur".to_owned(),
                    ToolKind::Redact => {
                        "Mosaic tool — drag over sensitive regions to pixelate".to_owned()
                    }
                    ToolKind::Crop => {
                        "Crop tool — drag area, then click Apply or press Enter".to_owned()
                    }
                    _ => format!("Tool: {t:?}"),
                };
            }
            UiAction::SetColor(idx) => {
                self.color_idx = idx.min(PALETTE.len() - 1);
                if let Some(ref mut te) = self.active_text {
                    te.color = PALETTE[self.color_idx];
                    self.sync_active_text_preview();
                }
            }
            UiAction::StrokeDec => {
                self.stroke_width = (self.stroke_width - 2.0).max(2.0);
                if let Some(ref mut te) = self.active_text {
                    te.font_size = text_font_size_for_stroke(self.stroke_width);
                    self.sync_active_text_preview();
                }
            }
            UiAction::StrokeInc => {
                self.stroke_width = (self.stroke_width + 2.0).min(28.0);
                if let Some(ref mut te) = self.active_text {
                    te.font_size = text_font_size_for_stroke(self.stroke_width);
                    self.sync_active_text_preview();
                }
            }
            UiAction::Undo => {
                if self.active_text.is_some() {
                    self.cancel_active_text();
                } else if self.annotations.undo() {
                    self.next_step_number = self.annotations.next_step_number();
                    self.rebake_committed();
                    self.status_text = "Undo".to_owned();
                }
            }
            UiAction::Redo => {
                if self.annotations.redo() {
                    self.next_step_number = self.annotations.next_step_number();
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
                self.ensure_baked();
                if let (Some(crop), Some(current)) =
                    (self.pending_crop.take(), self.committed_image.as_ref())
                {
                    match self.annotations.apply_crop(current, crop) {
                        Ok(cropped) => {
                            self.install_committed(cropped);
                            self.next_step_number = self.annotations.next_step_number();
                            self.tool = ToolKind::Pen;
                            self.status_text = "Cropped image".to_owned();
                        }
                        Err(e) => self.status_text = format!("Crop failed: {e}"),
                    }
                }
            }
            UiAction::CancelCrop => {
                self.pending_crop = None;
                self.status_text = "Crop cancelled".to_owned();
            }
            UiAction::ResetStepCounter => {
                self.next_step_number = 1;
                self.status_text = "Step counter reset to #1".to_owned();
            }
            UiAction::ToggleRecentOcr => {
                self.recent_ocr.toggle();
                self.recent_scroll_y = 0;
                self.recent_search_focused = true;
            }
            UiAction::FocusRecentSearch => {
                self.recent_search_focused = true;
            }
            UiAction::ClearRecentSearch => {
                self.recent_search.clear();
                self.recent_scroll_y = 0;
                self.recent_search_focused = true;
            }
            UiAction::RefreshRecent => {
                self.refresh_recent_snips();
                self.status_text = format!("Refreshed ({} files)", self.recent_snips.len());
            }
            UiAction::OpenSaveFolder => {
                storage::open_folder_in_explorer(&self.config.save_dir);
                self.status_text = format!("Opened {}", self.config.save_dir.display());
            }
            UiAction::RecentOpen(idx) => {
                if let Some(path) = self.recent_snips.get(idx).map(|s| s.path.clone()) {
                    self.open_path_in_editor(&path);
                }
            }
            UiAction::RecentCopy(idx) => {
                if let Some((path, name)) = self
                    .recent_snips
                    .get(idx)
                    .map(|s| (s.path.clone(), s.file_name.clone()))
                {
                    match ImageBuf::load_from_path(&path) {
                        Ok(img) => match clipboard::copy_image(&img) {
                            Ok(()) => {
                                self.status_text = format!("Copied {name} to clipboard");
                            }
                            Err(e) => self.status_text = format!("Clipboard error: {e}"),
                        },
                        Err(e) => self.status_text = format!("Load failed: {e}"),
                    }
                }
            }
            UiAction::RecentPin(idx) => {
                if let Some((path, name)) = self
                    .recent_snips
                    .get(idx)
                    .map(|s| (s.path.clone(), s.file_name.clone()))
                {
                    match ImageBuf::load_from_path(&path) {
                        Ok(img) => match pin::pin_image(img) {
                            Ok(()) => self.status_text = format!("Pinned {name} to screen"),
                            Err(e) => self.status_text = format!("Pin failed: {e}"),
                        },
                        Err(e) => self.status_text = format!("Load failed: {e}"),
                    }
                }
            }
            UiAction::ResetSaveFolder => {
                self.config.save_dir = storage::default_screenshots_dir();
                self.config.save();
                self.recent_scroll_y = 0;
                self.refresh_recent_snips();
                self.status_text =
                    format!("Save folder reset to {}", self.config.save_dir.display());
            }
            UiAction::ToggleAutoSave => {
                self.config.auto_save = !self.config.auto_save;
                self.config.save();
                self.status_text = if self.config.auto_save {
                    format!("Auto-save ON ({})", self.config.save_dir.display())
                } else {
                    "Auto-save OFF".to_owned()
                };
            }
            UiAction::ToggleQuietShortcut => {
                self.config.quiet_shortcut = !self.config.quiet_shortcut;
                self.config.save();
                self.status_text = if self.config.quiet_shortcut {
                    "Quiet keyboard shortcuts ON".to_owned()
                } else {
                    "Quiet keyboard shortcuts OFF (shortcuts open Editor)".to_owned()
                };
            }
            UiAction::SetDelay(secs) => {
                self.delay_secs = secs.min(10);
                self.config.delay_secs = self.delay_secs;
                self.config.save();
                self.status_text = format!("Capture delay set to {}s", self.delay_secs);
            }
            UiAction::ToggleAutostart => {
                let next = !self.autostart_enabled;
                match integration::set_autostart(next) {
                    Ok(()) => {
                        self.autostart_enabled = next;
                        self.status_text = if next {
                            "Autostart at Windows login enabled".to_owned()
                        } else {
                            "Autostart at Windows login disabled".to_owned()
                        };
                    }
                    Err(e) => self.status_text = format!("Autostart error: {e}"),
                }
            }
            UiAction::RegisterDefaultApps => match integration::register_default_app() {
                Ok(_) => {
                    self.default_app_registered = true;
                    integration::open_default_apps_settings();
                    self.status_text =
                        "Registered in Windows Default Apps — opening Settings".to_owned();
                }
                Err(e) => self.status_text = format!("Default Apps error: {e}"),
            },
        }
        self.schedule_paint(true);
    }

    fn hide_to_tray(&mut self) {
        self.recent_ocr.reset();
        self.commit_active_text();
        self.active_preview = None;
        self.prev_preview_bounds = None;
        self.drawing = false;
        self.panning = false;
        self.recent_search_focused = false;
        self.ensure_tray_icon();
        self.window_hidden = true;
        self.surface.release_bitmap();
        // Drop duplicated buffers & transient recent list while hidden to keep background RAM low
        self.committed_image = None;
        self.baked_image = None;
        self.recent_snips.clear();
        self.recent_snips.shrink_to_fit();
        // SAFETY: Hides our editor window while keeping the lightweight message loop + hooks alive.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn restore_from_tray(&mut self) {
        self.window_hidden = false;
        self.ensure_baked();
        self.refresh_recent_snips();
        self.refresh_integration_status();
        // SAFETY: Restores and focuses our editor window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_RESTORE);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.schedule_paint(true);
    }

    fn ensure_tray_icon(&mut self) {
        if self.tray_icon_added || self.hwnd.is_invalid() {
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
        // SAFETY: Registers our persistent notification tray icon with Explorer.
        unsafe {
            if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                self.tray_icon_added = true;
            }
        }
    }

    fn show_tray_balloon(&self, title: &str, body: &str) {
        if !self.tray_icon_added {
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
        if !self.tray_icon_added {
            return;
        }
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
        self.tray_icon_added = false;
    }

    fn request_clean_exit(&mut self, hwnd: HWND) {
        if SNIP_IN_PROGRESS.load(Ordering::SeqCst) {
            self.exit_requested = true;
            // SAFETY: Breaks out of nested modal overlay message loop so trigger_snip can exit cleanly.
            unsafe {
                PostQuitMessage(0);
            }
            return;
        }
        pin::close_all();
        // SAFETY: Destroys main window and triggers WM_DESTROY -> PostQuitMessage(0).
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    fn show_tray_menu(&mut self) {
        self.refresh_integration_status();
        let quiet_lbl = if self.config.quiet_shortcut {
            w!("Quiet Mode: ON")
        } else {
            w!("Quiet Mode: OFF")
        };
        let autosave_lbl = if self.config.auto_save {
            w!("Auto-Save: ON")
        } else {
            w!("Auto-Save: OFF")
        };
        let default_app_lbl = if self.default_app_registered {
            w!("Default Apps: Registered (Settings...)")
        } else {
            w!("Register Default Apps")
        };
        let autostart_lbl = if self.autostart_enabled {
            w!("Start at Login: ON")
        } else {
            w!("Start at Login: OFF")
        };
        // SAFETY: Builds a temporary Win32 popup menu anchored at the cursor and destroys it after.
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let _ = AppendMenuW(menu, MF_STRING, MENU_SHOW_EDITOR, w!("Open SnipRS"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_NEW_RECT, w!("New Rect Snip\tPrtSc"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_NEW_WINDOW, w!("New Window Snip"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_NEW_FREEFORM, w!("New Freeform Snip"));
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                MENU_NEW_FULL,
                w!("Instant Fullscreen\tWin+PrtSc"),
            );
            let _ = AppendMenuW(menu, MF_STRING, MENU_COLOR_PICK, w!("Color Picker"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_PIN_LAST, w!("Pin Last Snip"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                MENU_CHANGE_FOLDER,
                w!("Change Save Folder..."),
            );
            let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN_FOLDER, w!("Open Save Folder"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE_AUTOSAVE, autosave_lbl);
            let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE_QUIET, quiet_lbl);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE_AUTOSTART, autostart_lbl);
            let _ = AppendMenuW(menu, MF_STRING, MENU_REGISTER_DEFAULT, default_app_lbl);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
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

/// Returns `true` if another SnipRS instance window (`SnipRS_EditorWindow`) is already running.
pub fn is_instance_running() -> bool {
    // SAFETY: Read-only Win32 window class lookup.
    unsafe { FindWindowW(EDITOR_CLASS, None).is_ok_and(|h| !h.is_invalid()) }
}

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

/// Forward an image path to an already-running SnipRS instance over `WM_COPYDATA`, opening it
/// in the Editor and restoring the window.
pub fn try_open_in_running_instance(path: &Path) -> bool {
    let clean = clean_canonical_path(path);
    let bytes = clean.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 * 1024 {
        return false;
    }
    let cds = COPYDATASTRUCT {
        dwData: COPYDATA_OPEN_IMAGE_MAGIC,
        cbData: bytes.len() as u32,
        lpData: bytes.as_ptr() as *mut std::ffi::c_void,
    };
    // SAFETY: Synchronous SendMessageW(WM_COPYDATA) keeps `cds` and `clean` alive on the stack
    // until the target window processes the message.
    unsafe {
        if let Ok(hwnd) = FindWindowW(EDITOR_CLASS, None)
            && !hwnd.is_invalid()
        {
            let res = SendMessageW(
                hwnd,
                WM_COPYDATA,
                WPARAM(0),
                LPARAM((&cds as *const COPYDATASTRUCT) as isize),
            );
            return res.0 != 0;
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
            DEFAULT_WINDOW_W,
            DEFAULT_WINDOW_H,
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

        // Always keep the Tray icon active from startup so closing Editor never loses Tray access
        state.ensure_tray_icon();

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
            state.window_hidden = false;
            state.refresh_recent_snips();
            state.refresh_integration_status();
            let _ = state.render();
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        pin::close_all();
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
    // SAFETY: `ptr` is non-null and points to `EditorState` owned by `run_editor` on this same UI thread.
    let state = unsafe { &mut *ptr };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_GETMINMAXINFO => {
            if lparam.0 != 0 {
                // SAFETY: Windows passes a valid `MINMAXINFO` pointer in `lparam` for `WM_GETMINMAXINFO`.
                let mmi = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
                mmi.ptMinTrackSize.x = MIN_WINDOW_W;
                mmi.ptMinTrackSize.y = MIN_WINDOW_H;
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let (w, h) = lparam_xy(lparam);
            if w > 0 && h > 0 {
                state.win_w = w;
                state.win_h = h;
                if !state.window_hidden {
                    state.schedule_paint(false);
                }
            }
            LRESULT(0)
        }
        views::WM_RECENT_OCR => {
            if !state.window_hidden && state.active_page == ActivePage::Recent {
                state.schedule_paint(true);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            if !state.window_hidden && state.dirty {
                let _ = state.render();
            }
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: Paired BeginPaint / EndPaint.
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                if !state.window_hidden {
                    state.surface.present_rect(hdc, ps.rcPaint);
                }
                let _ = EndPaint(hwnd, &ps);
            }
            state.last_present = Instant::now();
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let over_search = state
                .hovered_hit
                .and_then(|idx| state.hits.get(idx))
                .is_some_and(|h| matches!(h.style, HitStyle::SearchInput { .. }));
            let in_editor_canvas = state.active_page == ActivePage::Editor
                && state.base_image.is_some()
                && state.viewport_rect().contains(state.mouse_x, state.mouse_y);

            let cursor_id = if over_search || (in_editor_canvas && state.tool == ToolKind::Text) {
                IDC_IBEAM
            } else if in_editor_canvas {
                IDC_CROSS
            } else {
                IDC_ARROW
            };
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
                REMOTE_EXIT => state.request_clean_exit(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_COPYDATA => {
            if lparam.0 == 0 {
                return LRESULT(0);
            }
            // SAFETY: Windows guarantees `lparam` points to a valid `COPYDATASTRUCT` during `WM_COPYDATA`.
            let cds = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
            if cds.dwData != COPYDATA_OPEN_IMAGE_MAGIC
                || cds.lpData.is_null()
                || cds.cbData == 0
                || cds.cbData > 64 * 1024
            {
                return LRESULT(0);
            }
            // SAFETY: `cds.lpData` is valid for `cds.cbData` bytes for the duration of `WM_COPYDATA`.
            let bytes =
                unsafe { std::slice::from_raw_parts(cds.lpData.cast::<u8>(), cds.cbData as usize) };
            let Ok(path_str) = std::str::from_utf8(bytes) else {
                return LRESULT(0);
            };
            state.open_path_in_editor(Path::new(path_str));
            state.active_page = ActivePage::Editor;
            state.restore_from_tray();
            LRESULT(1)
        }
        WM_TRAY_ICON => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == NIN_BALLOONUSERCLICK_MSG
                || event == WM_LBUTTONUP
                || event == WM_LBUTTONDBLCLK
            {
                state.restore_from_tray();
            } else if event == WM_RBUTTONUP {
                state.show_tray_menu();
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            match cmd {
                MENU_SHOW_EDITOR => state.restore_from_tray(),
                MENU_NEW_RECT => state.trigger_snip(SnipMode::Rect, true),
                MENU_NEW_WINDOW => state.trigger_snip(SnipMode::Window, true),
                MENU_NEW_FREEFORM => state.trigger_snip(SnipMode::Freeform, true),
                MENU_NEW_FULL => state.trigger_instant_fullscreen(),
                MENU_COLOR_PICK => state.trigger_snip(SnipMode::ColorPicker, true),
                MENU_PIN_LAST => {
                    state.pin_last_snip();
                    if !state.window_hidden {
                        state.schedule_paint(true);
                    }
                }
                MENU_CHANGE_FOLDER => {
                    state.change_save_folder(true);
                    if !state.window_hidden {
                        state.schedule_paint(true);
                    }
                }
                MENU_OPEN_FOLDER => {
                    storage::open_folder_in_explorer(&state.config.save_dir);
                }
                MENU_TOGGLE_QUIET => {
                    state.config.quiet_shortcut = !state.config.quiet_shortcut;
                    state.config.save();
                    let msg = if state.config.quiet_shortcut {
                        "Shortcuts will auto-save & copy silently without opening the Editor."
                    } else {
                        "Shortcuts will now open the Editor after each capture."
                    };
                    state.status_text = msg.to_owned();
                    if state.window_hidden {
                        state.show_tray_balloon("SnipRS Quiet Mode", msg);
                    } else {
                        state.schedule_paint(true);
                    }
                }
                MENU_TOGGLE_AUTOSAVE => {
                    state.config.auto_save = !state.config.auto_save;
                    state.config.save();
                    let msg = if state.config.auto_save {
                        format!("Auto-save ON ({})", state.config.save_dir.display())
                    } else {
                        "Auto-save OFF".to_owned()
                    };
                    state.status_text = msg.clone();
                    if state.window_hidden {
                        state.show_tray_balloon("SnipRS Auto-Save", &msg);
                    } else {
                        state.schedule_paint(true);
                    }
                }
                MENU_REGISTER_DEFAULT => match integration::register_default_app() {
                    Ok(_) => {
                        state.default_app_registered = true;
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
                            state.autostart_enabled = next;
                            let msg = if next {
                                "SnipRS will now start silently in Tray at Windows login."
                            } else {
                                "Removed SnipRS from Windows startup."
                            };
                            state.status_text = msg.to_owned();
                            if state.window_hidden {
                                state.show_tray_balloon("SnipRS Startup", msg);
                            } else {
                                state.schedule_paint(true);
                            }
                        }
                        Err(e) => {
                            state.show_tray_balloon("SnipRS Startup Error", &e.to_string());
                        }
                    }
                }
                MENU_EXIT => state.request_clean_exit(hwnd),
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
                && state.active_page == ActivePage::Editor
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
                    ToolKind::Blur => {
                        let r = RectI::normalized(
                            state.drag_start_img.x.round() as i32,
                            state.drag_start_img.y.round() as i32,
                            pt.x.round() as i32,
                            pt.y.round() as i32,
                        );
                        state.update_preview_incremental(Annotation::Blur {
                            rect: r,
                            radius: blur_radius_for_stroke(width),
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
                    ToolKind::Text | ToolKind::Step => {}
                }
                state.schedule_paint(false);
                return LRESULT(0);
            }

            let next_hover = state.hit_test_index(x, y);
            if next_hover != state.hovered_hit {
                state.hovered_hit = next_hover;
                state.schedule_paint(false);
            }
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            if state.active_page == ActivePage::Editor && state.viewport_rect().contains(x, y) {
                state.panning = true;
                state.pan_anchor_x = x;
                state.pan_anchor_y = y;
                state.pan_start_x = state.pan_x;
                state.pan_start_y = state.pan_y;
                // SAFETY: Captures mouse for smooth canvas panning.
                unsafe {
                    SetCapture(hwnd);
                }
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
        WM_RBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            if state.active_page == ActivePage::Editor
                && state.tool == ToolKind::Step
                && state.base_image.is_some()
                && state.viewport_rect().contains(x, y)
            {
                state.next_step_number = 1;
                state.status_text = "Step counter reset to #1".to_owned();
                state.schedule_paint(true);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            state.mouse_x = x;
            state.mouse_y = y;

            if let Some(idx) = state.hit_test_index(x, y) {
                let action = state.hits[idx].action;
                state.perform_action(action);
                return LRESULT(0);
            }

            // Clicking outside search unfocuses it
            if state.recent_search_focused {
                state.recent_search_focused = false;
                state.schedule_paint(true);
            }

            if state.active_page != ActivePage::Editor {
                return LRESULT(0);
            }

            let vp = state.viewport_rect();
            if is_key_down(VK_SPACE.0) && vp.contains(x, y) {
                state.commit_active_text();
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

            if vp.contains(x, y)
                && let Some(pt) = state.screen_to_image(x, y)
            {
                // Commit any existing inline text first before starting a new click/stroke
                state.commit_active_text();

                match state.tool {
                    ToolKind::Text => {
                        state.active_text = Some(ActiveTextEdit {
                            pos: pt,
                            text: String::new(),
                            color: PALETTE[state.color_idx],
                            font_size: text_font_size_for_stroke(state.stroke_width),
                        });
                        state.pending_surrogate = None;
                        state.status_text =
                            "Typing text — Enter: commit • Shift+Enter: newline • Esc: cancel"
                                .to_owned();
                        state.schedule_paint(true);
                        return LRESULT(0);
                    }
                    ToolKind::Step => {
                        state.stamp_step_at(pt);
                        state.schedule_paint(true);
                        return LRESULT(0);
                    }
                    _ => {}
                }

                state.drawing = true;
                state.drag_start_img = pt;
                state.prev_preview_bounds = None;
                let col = PALETTE[state.color_idx];
                let width = state.stroke_width;
                match state.tool {
                    ToolKind::Pen => {
                        state.ensure_baked();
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
                    ToolKind::Arrow
                    | ToolKind::Rect
                    | ToolKind::Ellipse
                    | ToolKind::Line
                    | ToolKind::Redact
                    | ToolKind::Blur
                    | ToolKind::Text
                    | ToolKind::Step => {}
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
            let delta = ((wparam.0 >> 16) as u16 as i16) as f32;
            match state.active_page {
                ActivePage::Editor => {
                    if state.base_image.is_some() {
                        let factor = if delta > 0.0 { 1.15 } else { 1.0 / 1.15 };
                        state.auto_fit = false;
                        state.zoom = (state.zoom * factor).clamp(0.1, 12.0);
                        state.schedule_paint(true);
                    }
                }
                ActivePage::Recent => {
                    let notches = (delta / 120.0).round() as i32;
                    let step = if notches == 0 {
                        if delta > 0.0 { 1 } else { -1 }
                    } else {
                        notches
                    };
                    let next = (state.recent_scroll_y - step * RECENT_ROW_H)
                        .clamp(0, state.max_recent_scroll);
                    if next != state.recent_scroll_y {
                        state.recent_scroll_y = next;
                        state.schedule_paint(true);
                    }
                }
                ActivePage::Settings => {
                    let notches = (delta / 120.0).round() as i32;
                    let step = if notches == 0 {
                        if delta > 0.0 { 1 } else { -1 }
                    } else {
                        notches
                    };
                    let next =
                        (state.settings_scroll_y - step * 40).clamp(0, state.max_settings_scroll);
                    if next != state.settings_scroll_y {
                        state.settings_scroll_y = next;
                        state.schedule_paint(true);
                    }
                }
            }
            LRESULT(0)
        }
        WM_CHAR => {
            let unit = wparam.0 as u16;
            let Some(ch) = decode_wm_char_unit(&mut state.pending_surrogate, unit) else {
                return LRESULT(0);
            };
            if ch.is_control() {
                return LRESULT(0);
            }

            if let Some(ref mut te) = state.active_text {
                te.text.push(ch);
                state.sync_active_text_preview();
                state.schedule_paint(true);
            } else if state.active_page == ActivePage::Recent
                && state.recent_search_focused
                && state.recent_search.chars().count() < 120
            {
                state.recent_search.push(ch);
                state.recent_scroll_y = 0;
                state.schedule_paint(true);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl = is_key_down(VK_CONTROL.0);
            let shift = is_key_down(VK_SHIFT.0);
            let alt = is_key_down(VK_MENU.0);

            // 1. Inline Canvas Text Editing mode (suppresses single-key tool shortcuts!)
            if state.active_text.is_some() {
                if ctrl && vk == b'V' as u16 {
                    if let Some(raw) = clipboard::read_text() {
                        let cleaned = sanitize_pasted_text(&raw, true);
                        if !cleaned.is_empty()
                            && let Some(ref mut te) = state.active_text
                        {
                            te.text.push_str(&cleaned);
                            state.sync_active_text_preview();
                            state.schedule_paint(true);
                        }
                    }
                } else if ctrl && shift && vk == b'T' as u16 {
                    state.perform_action(UiAction::OcrCopy);
                } else if ctrl {
                    match vk as u8 {
                        b'N' => state.perform_action(UiAction::NewSnip),
                        b'P' => state.perform_action(UiAction::PinImage),
                        b'C' => state.perform_action(UiAction::CopyImage),
                        b'S' => state.perform_action(UiAction::SaveImage),
                        b'O' => state.perform_action(UiAction::OpenImage),
                        b'Z' => state.perform_action(UiAction::Undo),
                        _ => {}
                    }
                } else if vk == VK_ESCAPE.0 {
                    state.cancel_active_text();
                    state.schedule_paint(true);
                } else if vk == VK_RETURN.0 {
                    if shift {
                        if let Some(ref mut te) = state.active_text {
                            te.text.push('\n');
                            state.sync_active_text_preview();
                            state.schedule_paint(true);
                        }
                    } else {
                        state.commit_active_text();
                        state.schedule_paint(true);
                    }
                } else if vk == VK_BACK.0
                    && let Some(ref mut te) = state.active_text
                {
                    te.text.pop();
                    state.sync_active_text_preview();
                    state.schedule_paint(true);
                }
                return LRESULT(0);
            }

            if state.active_page == ActivePage::Recent && ctrl && !alt && vk == b'F' as u16 {
                // Bit 30 marks auto-repeat. Holding the chord must not toggle OCR twice.
                if lparam.0 & (1 << 30) == 0 {
                    state.perform_action(if shift {
                        UiAction::ToggleRecentOcr
                    } else {
                        UiAction::FocusRecentSearch
                    });
                }
                return LRESULT(0);
            }

            // 2. Recent Snips Search Input mode
            if state.active_page == ActivePage::Recent && state.recent_search_focused {
                if ctrl && vk == b'V' as u16 {
                    if let Some(raw) = clipboard::read_text() {
                        let cleaned = sanitize_pasted_text(&raw, false);
                        if !cleaned.is_empty() {
                            for ch in cleaned.chars() {
                                if state.recent_search.chars().count() < 120 {
                                    state.recent_search.push(ch);
                                }
                            }
                            state.recent_scroll_y = 0;
                            state.schedule_paint(true);
                        }
                    }
                } else if vk == VK_ESCAPE.0 {
                    if !state.recent_search.is_empty() {
                        state.recent_search.clear();
                        state.recent_scroll_y = 0;
                    } else {
                        state.recent_search_focused = false;
                    }
                    state.schedule_paint(true);
                } else if vk == VK_RETURN.0 {
                    state.recent_search_focused = false;
                    state.schedule_paint(true);
                } else if vk == VK_BACK.0 {
                    state.recent_search.pop();
                    state.recent_scroll_y = 0;
                    state.schedule_paint(true);
                }
                return LRESULT(0);
            }

            // 3. Global & Editor Keyboard Shortcuts
            if ctrl && shift && vk == b'T' as u16 {
                state.perform_action(UiAction::OcrCopy);
            } else if ctrl {
                match vk as u8 {
                    b'N' => state.perform_action(UiAction::NewSnip),
                    b'P' => state.perform_action(UiAction::PinImage),
                    b'O' => state.perform_action(UiAction::OpenImage),
                    b'C' if state.active_page == ActivePage::Editor => {
                        state.perform_action(UiAction::CopyImage);
                    }
                    b'S' if state.active_page == ActivePage::Editor => {
                        state.perform_action(UiAction::SaveImage);
                    }
                    b'Z' if state.active_page == ActivePage::Editor => {
                        state.perform_action(UiAction::Undo);
                    }
                    b'Y' if state.active_page == ActivePage::Editor => {
                        state.perform_action(UiAction::Redo);
                    }
                    b'0' if state.active_page == ActivePage::Editor => {
                        state.perform_action(UiAction::ZoomFit);
                    }
                    b'1' if state.active_page == ActivePage::Editor => {
                        state.perform_action(UiAction::Zoom100);
                    }
                    _ => {}
                }
            } else if state.active_page == ActivePage::Editor
                && vk == VK_RETURN.0
                && state.pending_crop.is_some()
            {
                state.perform_action(UiAction::ApplyCrop);
            } else if state.active_page == ActivePage::Editor
                && vk == VK_ESCAPE.0
                && state.pending_crop.is_some()
            {
                state.perform_action(UiAction::CancelCrop);
            } else if state.active_page == ActivePage::Editor && !alt {
                match vk as u8 {
                    b'1' => state.perform_action(UiAction::SetTool(ToolKind::Pen)),
                    b'2' => state.perform_action(UiAction::SetTool(ToolKind::Highlighter)),
                    b'3' => state.perform_action(UiAction::SetTool(ToolKind::Arrow)),
                    b'4' => state.perform_action(UiAction::SetTool(ToolKind::Rect)),
                    b'5' => state.perform_action(UiAction::SetTool(ToolKind::Ellipse)),
                    b'6' => state.perform_action(UiAction::SetTool(ToolKind::Line)),
                    b'7' => state.perform_action(UiAction::SetTool(ToolKind::Redact)),
                    b'8' => state.perform_action(UiAction::SetTool(ToolKind::Blur)),
                    b'9' => state.perform_action(UiAction::SetTool(ToolKind::Text)),
                    b'0' => state.perform_action(UiAction::SetTool(ToolKind::Step)),
                    b'C' => state.perform_action(UiAction::SetTool(ToolKind::Crop)),
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            state.hide_to_tray();
            if !state.close_hint_shown {
                state.close_hint_shown = true;
                state.show_tray_balloon(
                    "SnipRS is still running",
                    "PrtSc & Win+PrtSc remain active in the System Tray. Right-click the tray icon -> Exit to quit.",
                );
            }
            LRESULT(0)
        }
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                pin::close_all();
                state.remove_tray_icon();
                // SAFETY: Windows session is ending; destroy main window cleanly so shutdown is never blocked.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            state.recent_ocr.reset();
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn remote_exit_and_copydata_magic_match_spec() {
        assert_eq!(REMOTE_EXIT, 7);
        assert_eq!(COPYDATA_OPEN_IMAGE_MAGIC, 0x534E_4950);
    }

    #[test]
    fn sidebar_collapse_threshold_enforces_narrow_window_collapse() {
        // Below 960px client width always collapses to 56px
        assert_eq!(
            views::compute_sidebar_width(820, false),
            views::SIDEBAR_COLLAPSED_W
        );
        assert_eq!(
            views::compute_sidebar_width(959, false),
            views::SIDEBAR_COLLAPSED_W
        );
        assert!(!views::is_sidebar_expanded(959, false));

        // At or above 960px respects user_collapsed flag
        assert_eq!(
            views::compute_sidebar_width(960, false),
            views::SIDEBAR_EXPANDED_W
        );
        assert_eq!(
            views::compute_sidebar_width(1160, false),
            views::SIDEBAR_EXPANDED_W
        );
        assert_eq!(
            views::compute_sidebar_width(1160, true),
            views::SIDEBAR_COLLAPSED_W
        );
        assert!(views::is_sidebar_expanded(1160, false));
        assert!(!views::is_sidebar_expanded(1160, true));
    }

    #[test]
    fn recent_search_filters_case_insensitively() {
        let snips = vec![
            RecentSnip {
                path: PathBuf::from("a.png"),
                file_name: "SnipRS_2026-12-10_LoginBug.png".to_owned(),
                size_bytes: 1024,
                modified_secs: 300,
                modified_label: "10 Dec 2026 10:00".to_owned(),
            },
            RecentSnip {
                path: PathBuf::from("b.jpg"),
                file_name: "Dashboard_Overview.jpg".to_owned(),
                size_bytes: 2048,
                modified_secs: 200,
                modified_label: "10 Dec 2026 09:00".to_owned(),
            },
            RecentSnip {
                path: PathBuf::from("c.bmp"),
                file_name: "login_screen_v2.bmp".to_owned(),
                size_bytes: 4096,
                modified_secs: 100,
                modified_label: "10 Dec 2026 08:00".to_owned(),
            },
        ];

        assert_eq!(views::filter_recent_indices(&snips, ""), vec![0, 1, 2]);
        assert_eq!(views::filter_recent_indices(&snips, "   "), vec![0, 1, 2]);
        assert_eq!(views::filter_recent_indices(&snips, "LOGIN"), vec![0, 2]);
        assert_eq!(views::filter_recent_indices(&snips, "dash"), vec![1]);
        assert!(views::filter_recent_indices(&snips, "nonexistent").is_empty());
    }

    #[test]
    fn save_as_does_not_mutate_config_save_dir() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "sniprs_save_as_test_{}_{}",
            std::process::id(),
            stamp
        ));
        let configured_dir = root.join("configured_screenshots");
        let export_dir = root.join("custom_export");
        assert!(std::fs::create_dir_all(&configured_dir).is_ok());
        assert!(std::fs::create_dir_all(&export_dir).is_ok());

        let cfg = AppConfig {
            save_dir: configured_dir.clone(),
            ..AppConfig::default()
        };
        let img = ImageBuf::new_filled(8, 8, 10, 20, 30, 255).expect("create test image");
        let target = export_dir.join("exported.png");

        assert!(save_image_preserving_save_dir(&img, &target).is_ok());
        assert!(target.is_file());
        assert_eq!(cfg.save_dir, configured_dir);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn step_counter_and_tool_sizing_helpers_behave_consistently() {
        let mut stack = AnnotationStack::default();
        assert_eq!(stack.next_step_number(), 1);

        stack.push(Annotation::Step {
            pos: PointF { x: 10.0, y: 10.0 },
            number: 1,
            color: PALETTE[0],
            radius: step_radius_for_stroke(4.0),
        });
        stack.push(Annotation::Step {
            pos: PointF { x: 40.0, y: 10.0 },
            number: 2,
            color: PALETTE[0],
            radius: step_radius_for_stroke(4.0),
        });
        assert_eq!(stack.next_step_number(), 3);
        assert!(stack.undo());
        assert_eq!(stack.next_step_number(), 2);
        assert!(stack.redo());
        assert_eq!(stack.next_step_number(), 3);

        assert_eq!(blur_radius_for_stroke(1.0), 6);
        assert_eq!(blur_radius_for_stroke(4.0), 12);
        assert_eq!(blur_radius_for_stroke(20.0), 24);
        assert_eq!(text_font_size_for_stroke(2.0), 14.0);
        assert_eq!(text_font_size_for_stroke(4.0), 18.0);
        assert_eq!(text_font_size_for_stroke(28.0), 64.0);
        assert_eq!(step_radius_for_stroke(2.0), 13.0);
        assert_eq!(step_radius_for_stroke(4.0), 18.0);
        assert_eq!(step_radius_for_stroke(28.0), 28.0);

        assert_eq!(sanitize_pasted_text("a\r\nb\tc\x07", true), "a\nb c");
        assert_eq!(sanitize_pasted_text("first\r\nsecond", false), "first");
    }

    #[test]
    fn editor_layout_fits_without_overflow_across_target_resolutions() {
        let cfg = AppConfig::default();
        let snips: Vec<RecentSnip> = Vec::new();
        for (win_w, win_h) in [(820, 560), (960, 620), (1160, 740), (1366, 768)] {
            for page in [ActivePage::Editor, ActivePage::Recent, ActivePage::Settings] {
                let vm = ViewModel {
                    win_w,
                    win_h,
                    active_page: page,
                    sidebar_user_collapsed: false,
                    hovered_hit: None,
                    tool: ToolKind::Step,
                    color_idx: 0,
                    stroke_width: 4.0,
                    next_step_number: 1,
                    can_undo: true,
                    can_redo: true,
                    base_dims: Some((1920, 1080)),
                    baked_image: None,
                    img_rect: None,
                    zoom: 0.5,
                    pending_crop: None,
                    active_text: None,
                    config: &cfg,
                    recent_snips: &snips,
                    recent_ocr: &views::RecentOcr::default(),
                    recent_search: "",
                    recent_search_focused: false,
                    recent_scroll_y: 0,
                    settings_scroll_y: 0,
                    autostart_enabled: false,
                    default_app_registered: false,
                    open_pin_count: 1,
                    status_text: "Ready",
                };
                let mut hits = Vec::new();
                let _ = views::build_layout(&vm, &mut hits);
                assert!(!hits.is_empty());
                for item in &hits {
                    assert!(
                        item.rect.left >= 0
                            && item.rect.top >= 0
                            && item.rect.right <= win_w
                            && item.rect.bottom <= win_h,
                        "hit {:?} out of bounds {:?} for {win_w}x{win_h} on {page:?}",
                        item.action,
                        item.rect
                    );
                }
                if page == ActivePage::Editor {
                    // All 11 annotation tools + Undo + Redo must always be present without overflow
                    let tool_count = hits
                        .iter()
                        .filter(|h| matches!(h.action, UiAction::SetTool(_)))
                        .count();
                    assert_eq!(
                        tool_count, 11,
                        "expected all 11 tools visible at {win_w}x{win_h}, got {tool_count}"
                    );
                }
            }
        }
    }
}
