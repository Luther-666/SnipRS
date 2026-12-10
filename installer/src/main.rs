#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ops;

use std::mem::size_of;
use std::path::PathBuf;
use std::sync::Once;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_LEFT,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, EndPaint, FW_BOLD,
    FW_NORMAL, FW_SEMIBOLD, HBITMAP, HDC, HFONT, HGDIOBJ, InvalidateRect, PAINTSTRUCT, SRCCOPY,
    SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GWLP_USERDATA, GetClientRect, GetMessageW, GetWindowLongPtrW, IDC_ARROW, IDC_HAND, LoadCursorW,
    MSG, PostQuitMessage, RegisterClassExW, SPI_GETWORKAREA, SW_SHOW, SetCursor, SetWindowLongPtrW,
    ShowWindow, SystemParametersInfoW, TranslateMessage, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WNDCLASSEXW, WS_CAPTION,
    WS_EX_APPWINDOW, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};
use windows::core::w;

use crate::ops::{
    APP_NAME, APP_VERSION, InstallOptions, SNIPRS_PAYLOAD, detect_installed_dir, has_valid_payload,
    install_sniprs, open_default_apps_settings, pick_install_folder, uninstall_sniprs,
};

const WIN_W: i32 = 520;
const WIN_H: i32 = 438;

const BG_DARK: u32 = 0x16181F;
const CARD_BG: u32 = 0x1F232D;
const BORDER_COL: u32 = 0x313847;
const ACCENT: u32 = 0x3B82F6;
const ACCENT_HOVER: u32 = 0x2563EB;
const DANGER: u32 = 0xDC2626;
const DANGER_HOVER: u32 = 0xB91C1C;
const SUCCESS: u32 = 0x22C55E;
const BTN_BG: u32 = 0x2A303E;
const BTN_HOVER: u32 = 0x363E50;
const TEXT_PRIMARY: u32 = 0xF3F4F6;
const TEXT_MUTED: u32 = 0x9CA3AF;

#[derive(Clone, Copy, PartialEq, Eq)]
struct RectI {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl RectI {
    const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            x0: x,
            y0: y,
            x1: x + w,
            y1: y + h,
        }
    }

    const fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    None,
    BrowseDir,
    CheckStartMenu,
    CheckDesktop,
    CheckAutostart,
    CheckDefaultApp,
    CheckLaunch,
    PrimaryBtn,
    SecondaryBtn,
    OpenDefaultAppsBtn,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SetupStage {
    ReadyInstall,
    Installed,
    ReadyUninstall,
    Uninstalled,
}

struct Surface {
    hdc: HDC,
    hbmp: HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
    font_title: HFONT,
    font_sub: HFONT,
    font_ui: HFONT,
    font_bold: HFONT,
}

impl Surface {
    fn new(w: i32, h: i32) -> Result<Self, String> {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: Standard Win32 offscreen 32bpp DIBSection creation.
        unsafe {
            let hdc = CreateCompatibleDC(HDC::default());
            if hdc.is_invalid() {
                return Err("CreateCompatibleDC failed".to_owned());
            }
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| format!("CreateDIBSection failed: {e}"))?;
            let old_bmp = SelectObject(hdc, hbmp);
            let _ = SetBkMode(hdc, TRANSPARENT);
            let font_title = create_font(-22, FW_BOLD.0 as i32);
            let font_sub = create_font(-13, FW_NORMAL.0 as i32);
            let font_ui = create_font(-14, FW_NORMAL.0 as i32);
            let font_bold = create_font(-14, FW_SEMIBOLD.0 as i32);
            Ok(Self {
                hdc,
                hbmp,
                old_bmp,
                bits: bits.cast::<u32>(),
                w,
                h,
                font_title,
                font_sub,
                font_ui,
                font_bold,
            })
        }
    }

    fn pixels_mut(&mut self) -> &mut [u32] {
        // SAFETY: `bits` is a valid DIBSection buffer of `w * h` BGRA u32 pixels.
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }

    fn clear(&mut self, rgb: u32) {
        let px = 0xFF00_0000 | rgb;
        self.pixels_mut().fill(px);
    }

    fn fill_rect(&mut self, r: RectI, rgb: u32) {
        let w = self.w;
        let h = self.h;
        let x0 = r.x0.clamp(0, w);
        let y0 = r.y0.clamp(0, h);
        let x1 = r.x1.clamp(0, w);
        let y1 = r.y1.clamp(0, h);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let px = 0xFF00_0000 | rgb;
        let buf = self.pixels_mut();
        for y in y0..y1 {
            let row = (y * w) as usize;
            buf[row + x0 as usize..row + x1 as usize].fill(px);
        }
    }

    fn fill_round_rect(&mut self, r: RectI, radius: i32, rgb: u32) {
        let w = self.w;
        let h = self.h;
        let x0 = r.x0.clamp(0, w);
        let y0 = r.y0.clamp(0, h);
        let x1 = r.x1.clamp(0, w);
        let y1 = r.y1.clamp(0, h);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let rad = radius.min((x1 - x0) / 2).min((y1 - y0) / 2).max(0);
        let px = 0xFF00_0000 | rgb;
        let buf = self.pixels_mut();
        let rad2 = rad * rad;
        for y in y0..y1 {
            let dy = if y < r.y0 + rad {
                r.y0 + rad - y
            } else if y >= r.y1 - rad {
                y - (r.y1 - rad - 1)
            } else {
                0
            };
            let row = (y * w) as usize;
            if dy == 0 {
                buf[row + x0 as usize..row + x1 as usize].fill(px);
                continue;
            }
            for x in x0..x1 {
                let dx = if x < r.x0 + rad {
                    r.x0 + rad - x
                } else if x >= r.x1 - rad {
                    x - (r.x1 - rad - 1)
                } else {
                    0
                };
                if dx * dx + dy * dy <= rad2 {
                    buf[row + x as usize] = px;
                }
            }
        }
    }

    fn stroke_rect(&mut self, r: RectI, rgb: u32) {
        self.fill_rect(
            RectI {
                x0: r.x0,
                y0: r.y0,
                x1: r.x1,
                y1: r.y0 + 1,
            },
            rgb,
        );
        self.fill_rect(
            RectI {
                x0: r.x0,
                y0: r.y1 - 1,
                x1: r.x1,
                y1: r.y1,
            },
            rgb,
        );
        self.fill_rect(
            RectI {
                x0: r.x0,
                y0: r.y0,
                x1: r.x0 + 1,
                y1: r.y1,
            },
            rgb,
        );
        self.fill_rect(
            RectI {
                x0: r.x1 - 1,
                y0: r.y0,
                x1: r.x1,
                y1: r.y1,
            },
            rgb,
        );
    }

    fn draw_text(&mut self, text: &str, r: RectI, rgb: u32, font: HFONT, flags: u32) {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let cr = COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF));
        let mut wr = RECT {
            left: r.x0,
            top: r.y0,
            right: r.x1,
            bottom: r.y1,
        };
        // SAFETY: Valid memory DC and HFONT; `wide` buffer stays alive for DrawTextW.
        unsafe {
            let old = SelectObject(self.hdc, font);
            let _ = SetTextColor(self.hdc, cr);
            let _ = DrawTextW(
                self.hdc,
                &mut wide,
                &mut wr,
                windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(flags),
            );
            let _ = SelectObject(self.hdc, old);
        }
    }

    fn draw_checkbox(&mut self, row: RectI, checked: bool, hovered: bool, label: &str) {
        if hovered {
            self.fill_round_rect(row, 6, 0x252B37);
        }
        let box_r = RectI::new(row.x0 + 8, row.y0 + 6, 18, 18);
        self.fill_round_rect(box_r, 4, if checked { ACCENT } else { 0x161922 });
        if !checked {
            self.stroke_rect(box_r, if hovered { ACCENT } else { 0x4B5563 });
        } else {
            // Simple crisp checkmark pixels
            let cx = box_r.x0;
            let cy = box_r.y0;
            for (dx, dy) in [
                (4, 9),
                (5, 10),
                (6, 11),
                (7, 12),
                (8, 11),
                (9, 10),
                (10, 9),
                (11, 8),
                (12, 7),
                (13, 6),
                (5, 9),
                (6, 10),
                (7, 11),
                (8, 10),
                (9, 9),
                (10, 8),
                (11, 7),
                (12, 6),
            ] {
                self.fill_rect(RectI::new(cx + dx, cy + dy, 1, 2), 0xFFFFFF);
            }
        }
        let text_r = RectI {
            x0: box_r.x1 + 10,
            y0: row.y0,
            x1: row.x1 - 6,
            y1: row.y1,
        };
        self.draw_text(
            label,
            text_r,
            TEXT_PRIMARY,
            self.font_ui,
            (DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS).0,
        );
    }

    fn draw_button(&mut self, r: RectI, label: &str, bg: u32, fg: u32) {
        self.fill_round_rect(r, 7, bg);
        let mut wide: Vec<u16> = label.encode_utf16().collect();
        let cr = COLORREF(((fg & 0xFF) << 16) | (fg & 0xFF00) | ((fg >> 16) & 0xFF));
        let mut wr = RECT {
            left: r.x0,
            top: r.y0,
            right: r.x1,
            bottom: r.y1,
        };
        // SAFETY: Standard Win32 centered single-line button text.
        unsafe {
            let old = SelectObject(self.hdc, self.font_bold);
            let _ = SetTextColor(self.hdc, cr);
            let _ = DrawTextW(
                self.hdc,
                &mut wide,
                &mut wr,
                windows::Win32::Graphics::Gdi::DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            let _ = SelectObject(self.hdc, old);
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: Releases GDI objects owned exclusively by `Surface`.
        unsafe {
            let _ = SelectObject(self.hdc, self.old_bmp);
            let _ = DeleteObject(self.hbmp);
            let _ = DeleteObject(self.font_title);
            let _ = DeleteObject(self.font_sub);
            let _ = DeleteObject(self.font_ui);
            let _ = DeleteObject(self.font_bold);
            let _ = DeleteDC(self.hdc);
        }
    }
}

unsafe fn create_font(height: i32, weight: i32) -> HFONT {
    // SAFETY: Caller is inside an unsafe GDI context and owns the returned HFONT.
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
            0,
            0,
            0,
            u32::from(CLEARTYPE_QUALITY.0),
            0,
            w!("Segoe UI"),
        )
    }
}

struct SetupApp {
    hwnd: HWND,
    surface: Surface,
    opts: InstallOptions,
    stage: SetupStage,
    hover: HitTarget,
    status_msg: String,
    status_is_error: bool,
    hit_rects: Vec<(RectI, HitTarget)>,
}

impl SetupApp {
    fn new(uninstall_mode: bool, dir_override: Option<PathBuf>) -> Result<Self, String> {
        let mut opts = InstallOptions::default();
        if let Some(d) = dir_override {
            opts.install_dir = d;
        } else if uninstall_mode && let Some(detected) = detect_installed_dir() {
            opts.install_dir = detected;
        }

        let stage = if uninstall_mode {
            SetupStage::ReadyUninstall
        } else {
            SetupStage::ReadyInstall
        };

        let status_msg = if uninstall_mode {
            "This will remove SnipRS, shortcuts, autostart, and Default Apps registration. Your saved screenshots will NOT be deleted.".to_owned()
        } else if has_valid_payload() {
            format!(
                "Payload: sniprs.exe ({} KB) • Per-user install (no admin rights required)",
                SNIPRS_PAYLOAD.len().div_ceil(1024)
            )
        } else {
            "Warning: sniprs.exe payload missing. Run `cargo build --release -p sniprs` first."
                .to_owned()
        };

        Ok(Self {
            hwnd: HWND::default(),
            surface: Surface::new(WIN_W, WIN_H)?,
            opts,
            stage,
            hover: HitTarget::None,
            status_msg,
            status_is_error: !uninstall_mode && !has_valid_payload(),
            hit_rects: Vec::with_capacity(12),
        })
    }

    fn render(&mut self) {
        self.hit_rects.clear();
        self.surface.clear(BG_DARK);

        // Header banner
        self.surface
            .fill_rect(RectI::new(0, 0, WIN_W, 82), 0x1D2230);
        self.surface
            .fill_rect(RectI::new(0, 81, WIN_W, 1), BORDER_COL);

        // App badge icon
        let badge = RectI::new(22, 18, 46, 46);
        self.surface.fill_round_rect(badge, 10, ACCENT);
        self.surface
            .stroke_rect(RectI::new(32, 28, 26, 26), 0xFFFFFF);
        self.surface.fill_rect(RectI::new(36, 32, 10, 10), 0xFFFFFF);

        let title = match self.stage {
            SetupStage::ReadyInstall | SetupStage::Installed => {
                format!("{APP_NAME} Setup v{APP_VERSION}")
            }
            SetupStage::ReadyUninstall | SetupStage::Uninstalled => {
                format!("Uninstall {APP_NAME}")
            }
        };
        let font_title = self.surface.font_title;
        let font_sub = self.surface.font_sub;
        let font_ui = self.surface.font_ui;
        let font_bold = self.surface.font_bold;

        self.surface.draw_text(
            &title,
            RectI::new(82, 16, WIN_W - 104, 30),
            TEXT_PRIMARY,
            font_title,
            (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
        );
        self.surface.draw_text(
            "Ultra-lightweight native Rust Snipping Tool for Windows",
            RectI::new(82, 46, WIN_W - 104, 22),
            TEXT_MUTED,
            font_sub,
            (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
        );

        match self.stage {
            SetupStage::ReadyInstall => {
                // Install folder section
                self.surface.draw_text(
                    "Installation folder:",
                    RectI::new(22, 96, 260, 20),
                    TEXT_MUTED,
                    font_sub,
                    (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
                );
                let path_box = RectI::new(22, 120, WIN_W - 134, 34);
                self.surface.fill_round_rect(path_box, 6, CARD_BG);
                self.surface.stroke_rect(path_box, BORDER_COL);
                let dir_str = self.opts.install_dir.display().to_string();
                self.surface.draw_text(
                    &dir_str,
                    RectI::new(
                        path_box.x0 + 10,
                        path_box.y0,
                        path_box.x1 - path_box.x0 - 20,
                        34,
                    ),
                    TEXT_PRIMARY,
                    font_ui,
                    (DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS).0,
                );

                let browse_r = RectI::new(WIN_W - 102, 120, 80, 34);
                let browse_bg = if self.hover == HitTarget::BrowseDir {
                    BTN_HOVER
                } else {
                    BTN_BG
                };
                self.surface
                    .draw_button(browse_r, "Change", browse_bg, TEXT_PRIMARY);
                self.hit_rects.push((browse_r, HitTarget::BrowseDir));

                // Options card
                let card = RectI::new(22, 168, WIN_W - 44, 166);
                self.surface.fill_round_rect(card, 8, CARD_BG);
                self.surface.stroke_rect(card, BORDER_COL);

                let items = [
                    (
                        HitTarget::CheckStartMenu,
                        self.opts.start_menu_shortcut,
                        "Create Start Menu shortcut",
                    ),
                    (
                        HitTarget::CheckDesktop,
                        self.opts.desktop_shortcut,
                        "Create Desktop shortcut",
                    ),
                    (
                        HitTarget::CheckAutostart,
                        self.opts.enable_autostart,
                        "Start silently in System Tray at login (PrtSc / Win+PrtSc)",
                    ),
                    (
                        HitTarget::CheckDefaultApp,
                        self.opts.register_default_app,
                        "Register in Windows Default Apps (ms-screenclip, .png, .jpg, .bmp)",
                    ),
                    (
                        HitTarget::CheckLaunch,
                        self.opts.launch_after,
                        "Launch SnipRS in System Tray after installation",
                    ),
                ];

                for (i, (target, checked, label)) in items.into_iter().enumerate() {
                    let row = RectI::new(
                        card.x0 + 6,
                        card.y0 + 8 + (i as i32) * 30,
                        card.x1 - card.x0 - 12,
                        30,
                    );
                    self.surface
                        .draw_checkbox(row, checked, self.hover == target, label);
                    self.hit_rects.push((row, target));
                }

                // Status line
                self.surface.draw_text(
                    &self.status_msg,
                    RectI::new(22, 344, WIN_W - 44, 28),
                    if self.status_is_error {
                        0xF87171
                    } else {
                        TEXT_MUTED
                    },
                    font_sub,
                    (DT_LEFT | DT_WORDBREAK).0,
                );

                // Action buttons
                let cancel_r = RectI::new(WIN_W - 244, WIN_H - 54, 96, 36);
                let install_r = RectI::new(WIN_W - 138, WIN_H - 54, 116, 36);
                self.surface.draw_button(
                    cancel_r,
                    "Cancel",
                    if self.hover == HitTarget::SecondaryBtn {
                        BTN_HOVER
                    } else {
                        BTN_BG
                    },
                    TEXT_PRIMARY,
                );
                self.surface.draw_button(
                    install_r,
                    "Install",
                    if self.hover == HitTarget::PrimaryBtn {
                        ACCENT_HOVER
                    } else {
                        ACCENT
                    },
                    0xFFFFFF,
                );
                self.hit_rects.push((cancel_r, HitTarget::SecondaryBtn));
                self.hit_rects.push((install_r, HitTarget::PrimaryBtn));
            }
            SetupStage::Installed => {
                let card = RectI::new(22, 108, WIN_W - 44, 224);
                self.surface.fill_round_rect(card, 8, CARD_BG);
                self.surface.stroke_rect(card, BORDER_COL);

                self.surface.draw_text(
                    "SnipRS has been installed!",
                    RectI::new(card.x0 + 18, card.y0 + 18, card.x1 - card.x0 - 36, 26),
                    SUCCESS,
                    font_bold,
                    (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
                );
                let body = format!(
                    "Location: {}\n\nShortcuts ready:\n• PrtSc — Instant Rect Snip (auto-save + clipboard)\n• Win+PrtSc — Instant Fullscreen save + clipboard\n• Ctrl+Shift+S — Snip overlay\n\nYou can uninstall anytime via Windows Settings → Installed apps.",
                    self.opts.install_dir.display()
                );
                self.surface.draw_text(
                    &body,
                    RectI::new(card.x0 + 18, card.y0 + 52, card.x1 - card.x0 - 36, 160),
                    TEXT_PRIMARY,
                    font_ui,
                    (DT_LEFT | DT_WORDBREAK).0,
                );

                if self.opts.register_default_app {
                    let def_r = RectI::new(22, WIN_H - 54, 196, 36);
                    self.surface.draw_button(
                        def_r,
                        "Open Default Apps",
                        if self.hover == HitTarget::OpenDefaultAppsBtn {
                            BTN_HOVER
                        } else {
                            BTN_BG
                        },
                        TEXT_PRIMARY,
                    );
                    self.hit_rects.push((def_r, HitTarget::OpenDefaultAppsBtn));
                }

                let finish_r = RectI::new(WIN_W - 138, WIN_H - 54, 116, 36);
                self.surface.draw_button(
                    finish_r,
                    "Finish",
                    if self.hover == HitTarget::PrimaryBtn {
                        ACCENT_HOVER
                    } else {
                        ACCENT
                    },
                    0xFFFFFF,
                );
                self.hit_rects.push((finish_r, HitTarget::PrimaryBtn));
            }
            SetupStage::ReadyUninstall => {
                let card = RectI::new(22, 108, WIN_W - 44, 210);
                self.surface.fill_round_rect(card, 8, CARD_BG);
                self.surface.stroke_rect(card, BORDER_COL);

                self.surface.draw_text(
                    "Remove SnipRS from this PC?",
                    RectI::new(card.x0 + 18, card.y0 + 18, card.x1 - card.x0 - 36, 26),
                    TEXT_PRIMARY,
                    font_bold,
                    (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
                );
                let body = format!(
                    "Installed folder:\n{}\n\n{}",
                    self.opts.install_dir.display(),
                    self.status_msg
                );
                self.surface.draw_text(
                    &body,
                    RectI::new(card.x0 + 18, card.y0 + 52, card.x1 - card.x0 - 36, 145),
                    TEXT_MUTED,
                    font_ui,
                    (DT_LEFT | DT_WORDBREAK).0,
                );

                let cancel_r = RectI::new(WIN_W - 244, WIN_H - 54, 96, 36);
                let uninst_r = RectI::new(WIN_W - 138, WIN_H - 54, 116, 36);
                self.surface.draw_button(
                    cancel_r,
                    "Cancel",
                    if self.hover == HitTarget::SecondaryBtn {
                        BTN_HOVER
                    } else {
                        BTN_BG
                    },
                    TEXT_PRIMARY,
                );
                self.surface.draw_button(
                    uninst_r,
                    "Uninstall",
                    if self.hover == HitTarget::PrimaryBtn {
                        DANGER_HOVER
                    } else {
                        DANGER
                    },
                    0xFFFFFF,
                );
                self.hit_rects.push((cancel_r, HitTarget::SecondaryBtn));
                self.hit_rects.push((uninst_r, HitTarget::PrimaryBtn));
            }
            SetupStage::Uninstalled => {
                let card = RectI::new(22, 108, WIN_W - 44, 180);
                self.surface.fill_round_rect(card, 8, CARD_BG);
                self.surface.stroke_rect(card, BORDER_COL);

                self.surface.draw_text(
                    "SnipRS has been uninstalled.",
                    RectI::new(card.x0 + 18, card.y0 + 22, card.x1 - card.x0 - 36, 26),
                    SUCCESS,
                    font_bold,
                    (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
                );
                self.surface.draw_text(
                    "All shortcuts, startup entries, and Default Apps registrations have been removed. Your saved screenshots remain untouched.",
                    RectI::new(card.x0 + 18, card.y0 + 58, card.x1 - card.x0 - 36, 100),
                    TEXT_PRIMARY,
                    font_ui,
                    (DT_LEFT | DT_WORDBREAK).0,
                );

                let close_r = RectI::new(WIN_W - 138, WIN_H - 54, 116, 36);
                self.surface.draw_button(
                    close_r,
                    "Close",
                    if self.hover == HitTarget::PrimaryBtn {
                        ACCENT_HOVER
                    } else {
                        ACCENT
                    },
                    0xFFFFFF,
                );
                self.hit_rects.push((close_r, HitTarget::PrimaryBtn));
            }
        }
    }

    fn hit_test(&self, x: i32, y: i32) -> HitTarget {
        for &(r, target) in &self.hit_rects {
            if r.contains(x, y) {
                return target;
            }
        }
        HitTarget::None
    }

    fn redraw(&mut self) {
        self.render();
        // SAFETY: Requests repaint of our own window client area.
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    fn handle_click(&mut self, target: HitTarget) {
        match target {
            HitTarget::None => {}
            HitTarget::BrowseDir => {
                if let Some(dir) = pick_install_folder(self.hwnd) {
                    self.opts.install_dir = dir;
                    self.redraw();
                }
            }
            HitTarget::CheckStartMenu => {
                self.opts.start_menu_shortcut = !self.opts.start_menu_shortcut;
                self.redraw();
            }
            HitTarget::CheckDesktop => {
                self.opts.desktop_shortcut = !self.opts.desktop_shortcut;
                self.redraw();
            }
            HitTarget::CheckAutostart => {
                self.opts.enable_autostart = !self.opts.enable_autostart;
                self.redraw();
            }
            HitTarget::CheckDefaultApp => {
                self.opts.register_default_app = !self.opts.register_default_app;
                self.redraw();
            }
            HitTarget::CheckLaunch => {
                self.opts.launch_after = !self.opts.launch_after;
                self.redraw();
            }
            HitTarget::OpenDefaultAppsBtn => {
                open_default_apps_settings();
            }
            HitTarget::SecondaryBtn => {
                // SAFETY: Closes setup window cleanly on Cancel.
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
            HitTarget::PrimaryBtn => match self.stage {
                SetupStage::ReadyInstall => match install_sniprs(&self.opts) {
                    Ok(_) => {
                        self.stage = SetupStage::Installed;
                        self.status_is_error = false;
                        self.redraw();
                    }
                    Err(e) => {
                        self.status_msg = format!("Install failed: {e}");
                        self.status_is_error = true;
                        self.redraw();
                    }
                },
                SetupStage::ReadyUninstall => match uninstall_sniprs(&self.opts.install_dir) {
                    Ok(()) => {
                        self.stage = SetupStage::Uninstalled;
                        self.status_is_error = false;
                        self.redraw();
                    }
                    Err(e) => {
                        self.status_msg = format!("Uninstall failed: {e}");
                        self.status_is_error = true;
                        self.redraw();
                    }
                },
                SetupStage::Installed | SetupStage::Uninstalled => {
                    // SAFETY: Closes setup window cleanly on Finish / Close.
                    unsafe {
                        let _ = DestroyWindow(self.hwnd);
                    }
                }
            },
        }
    }
}

static REGISTER_CLASS: Once = Once::new();

unsafe extern "system" fn setup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Reads pointer stored via SetWindowLongPtrW during window creation.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut SetupApp;
    if ptr.is_null() {
        // SAFETY: Default handling before state is attached.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: `ptr` points to the live `Box<SetupApp>` owned by `run_gui`.
    let app = unsafe { &mut *ptr };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: Standard Win32 BeginPaint / BitBlt / EndPaint cycle.
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                let _ = BitBlt(hdc, 0, 0, WIN_W, WIN_H, app.surface.hdc, 0, 0, SRCCOPY);
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let hit = app.hit_test(x, y);
            if hit != app.hover {
                app.hover = hit;
                app.redraw();
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let cursor_id = if app.hover != HitTarget::None {
                IDC_HAND
            } else {
                IDC_ARROW
            };
            // SAFETY: Sets standard system cursor.
            unsafe {
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
                    SetCursor(cur);
                }
            }
            LRESULT(1)
        }
        WM_LBUTTONDOWN => LRESULT(0),
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let hit = app.hit_test(x, y);
            app.handle_click(hit);
            LRESULT(0)
        }
        WM_CLOSE => {
            // SAFETY: Destroys main setup window.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: Terminates Win32 message loop.
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => {
            // SAFETY: Standard fallback window procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

fn run_gui(uninstall_mode: bool, dir_override: Option<PathBuf>) -> Result<(), String> {
    let mut app = Box::new(SetupApp::new(uninstall_mode, dir_override)?);
    let class_name = w!("SnipRS_SetupWindow");
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;

    // SAFETY: Standard Win32 window registration, creation, and message loop.
    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
        REGISTER_CLASS.call_once(|| {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(setup_wnd_proc),
                hInstance: HINSTANCE::from(hinst),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        });

        let mut wr = RECT {
            left: 0,
            top: 0,
            right: WIN_W,
            bottom: WIN_H,
        };
        let _ = AdjustWindowRectEx(&mut wr, style, false, WS_EX_APPWINDOW);
        let full_w = wr.right - wr.left;
        let full_h = wr.bottom - wr.top;

        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut wa as *mut RECT).cast()),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let pos_x = wa.left + ((wa.right - wa.left) - full_w) / 2;
        let pos_y = wa.top + ((wa.bottom - wa.top) - full_h) / 2;

        let title = if uninstall_mode {
            w!("Uninstall SnipRS")
        } else {
            w!("SnipRS Setup")
        };

        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name,
            title,
            style,
            pos_x,
            pos_y,
            full_w,
            full_h,
            None,
            None,
            HINSTANCE::from(hinst),
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))?;

        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            size_of::<i32>() as u32,
        );

        app.hwnd = hwnd;
        app.render();

        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut *app as *mut SetupApp) as isize);

        let _ = ShowWindow(hwnd, SW_SHOW);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    }
    Ok(())
}

struct Cli {
    uninstall: bool,
    silent: bool,
    dir: Option<PathBuf>,
    no_launch: bool,
    help: bool,
    version: bool,
}

fn parse_cli(args: impl Iterator<Item = String>) -> Result<Cli, String> {
    let mut cli = Cli {
        uninstall: false,
        silent: false,
        dir: None,
        no_launch: false,
        help: false,
        version: false,
    };
    let mut it = args;
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" | "/?" => cli.help = true,
            "-V" | "--version" => cli.version = true,
            "--uninstall" | "/U" => cli.uninstall = true,
            "--silent" | "/S" | "/silent" => cli.silent = true,
            "--no-launch" => cli.no_launch = true,
            "--dir" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--dir requires an installation folder path".to_owned())?;
                cli.dir = Some(PathBuf::from(val));
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    Ok(cli)
}

fn attach_console() {
    // SAFETY: Attaches to parent console when run from terminal; no-op when double-clicked.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() {
    // SAFETY: Enables sharp Per-Monitor DPI v2 scaling on Windows 10/11.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let cli = match parse_cli(std::env::args().skip(1)) {
        Ok(c) => c,
        Err(e) => {
            attach_console();
            eprintln!("SnipRS Setup error: {e}");
            std::process::exit(1);
        }
    };

    if cli.help {
        attach_console();
        println!(
            "SnipRS Setup v{APP_VERSION}\n\n\
USAGE:\n\
  SnipRS-Setup.exe [OPTIONS]\n\n\
OPTIONS:\n\
  --dir <path>      Custom installation directory (default: %LOCALAPPDATA%\\Programs\\SnipRS)\n\
  --silent, /S      Run unattended install or uninstall without GUI\n\
  --uninstall       Uninstall SnipRS (removes shortcuts, startup, Default Apps, and app files)\n\
  --no-launch       Do not launch SnipRS after silent install\n\
  -h, --help        Show this help message\n\
  -V, --version     Show installer version"
        );
        return;
    }

    if cli.version {
        attach_console();
        println!(
            "sniprs-setup {APP_VERSION} (payload: {} KB)",
            SNIPRS_PAYLOAD.len().div_ceil(1024)
        );
        return;
    }

    if cli.silent {
        attach_console();
        let res = if cli.uninstall {
            let dir = cli
                .dir
                .or_else(detect_installed_dir)
                .unwrap_or_else(ops::default_install_dir);
            uninstall_sniprs(&dir).map(|()| {
                println!("Uninstalled SnipRS from {}", dir.display());
            })
        } else {
            let mut opts = InstallOptions::default();
            if let Some(d) = cli.dir {
                opts.install_dir = d;
            }
            if cli.no_launch {
                opts.launch_after = false;
            }
            install_sniprs(&opts).map(|exe| {
                println!("Installed SnipRS to {}", exe.display());
            })
        };
        if let Err(e) = res {
            eprintln!("SnipRS Setup error: {e}");
            std::process::exit(1);
        }
        return;
    }

    if let Err(e) = run_gui(cli.uninstall, cli.dir) {
        attach_console();
        eprintln!("SnipRS Setup GUI error: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_silent_install_and_uninstall_flags() {
        let c1 = parse_cli(
            ["--silent", "--dir", r"D:\Apps\SnipRS", "--no-launch"]
                .into_iter()
                .map(String::from),
        )
        .expect("valid flags");
        assert!(c1.silent);
        assert!(!c1.uninstall);
        assert!(c1.no_launch);
        assert_eq!(c1.dir, Some(PathBuf::from(r"D:\Apps\SnipRS")));

        let c2 = parse_cli(["--uninstall", "/S"].into_iter().map(String::from))
            .expect("valid uninstall flags");
        assert!(c2.uninstall);
        assert!(c2.silent);
    }
}
