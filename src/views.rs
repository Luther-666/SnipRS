use std::borrow::Cow;
use std::path::Path;

use crate::image_buf::ImageBuf;
use crate::overlay::SnipMode;
use crate::raster::{
    Color, PALETTE, PointF, RectI, ToolKind, blit_scaled_canvas, draw_checkerboard_canvas,
    fill_rect_canvas, fill_rounded_rect_canvas, stroke_rect_1px_canvas,
};
use crate::storage::{AppConfig, RecentSnip};
use crate::theme::{self, IconKind};
use crate::win_gdi::{self, FontKind, FrameSurface, SurfaceCanvas, TextAlign};

#[path = "ocr_history.rs"]
mod ocr_history;
pub use ocr_history::{RecentOcr, WM_RECENT_OCR};

pub const DEFAULT_WINDOW_W: i32 = 1160;
pub const DEFAULT_WINDOW_H: i32 = 740;
pub const MIN_WINDOW_W: i32 = 820;
pub const MIN_WINDOW_H: i32 = 560;

pub const SIDEBAR_EXPANDED_W: i32 = 220;
pub const SIDEBAR_COLLAPSED_W: i32 = 56;
pub const SIDEBAR_AUTO_COLLAPSE_W: i32 = 960;

pub const HEADER_H: i32 = 48;
pub const TOOL_ROW1_H: i32 = 40;
pub const TOOL_ROW2_H: i32 = 36;
pub const EDITOR_TOP_H: i32 = HEADER_H + TOOL_ROW1_H + TOOL_ROW2_H;
pub const STATUS_H: i32 = 24;

pub const RECENT_COL_HEADER_H: i32 = 32;
pub const RECENT_ROW_H: i32 = 52;

const ROW_DIVIDER: Color = Color::rgb(31, 31, 36); // #1F1F24
const ROW_HOVER_BG: Color = Color::rgb(24, 24, 28); // #18181C

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivePage {
    Editor,
    Recent,
    Settings,
}

#[derive(Clone, Debug)]
pub struct ActiveTextEdit {
    pub pos: PointF,
    pub text: String,
    pub color: Color,
    pub font_size: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiAction {
    ToggleSidebar,
    SetPage(ActivePage),
    QuickCapture(SnipMode),
    ChangeSaveFolder,
    HideToTray,

    NewSnip,
    PinImage,
    OcrCopy,
    CopyImage,
    SaveImage,
    OpenImage,

    SetTool(ToolKind),
    Undo,
    Redo,
    SetColor(usize),
    StrokeDec,
    StrokeInc,
    ZoomFit,
    Zoom100,
    ApplyCrop,
    CancelCrop,
    ResetStepCounter,

    FocusRecentSearch,
    ToggleRecentOcr,
    ClearRecentSearch,
    RefreshRecent,
    OpenSaveFolder,
    RecentOpen(usize),
    RecentCopy(usize),
    RecentPin(usize),

    ResetSaveFolder,
    ToggleAutoSave,
    ToggleQuietShortcut,
    SetDelay(u8),
    ToggleAutostart,
    RegisterDefaultApps,
}

#[derive(Clone, Debug)]
pub enum HitStyle {
    NavItem {
        icon: IconKind,
        active: bool,
        badge: Option<String>,
        shortcut: Option<&'static str>,
        collapsed: bool,
    },
    OutlinedBtn {
        icon: Option<IconKind>,
        active: bool,
        emphasized: bool,
        danger: bool,
    },
    ToolPill {
        active: bool,
    },
    Swatch {
        color: Color,
        active: bool,
    },
    TogglePill {
        on: bool,
    },
    SearchInput {
        focused: bool,
        has_text: bool,
    },
    ClearSearchX,
    RecentRow,
    IconOnlyBtn {
        icon: IconKind,
    },
}

#[derive(Clone, Debug)]
pub struct UiHitItem {
    pub rect: RectI,
    pub label: Cow<'static, str>,
    pub action: UiAction,
    pub disabled: bool,
    pub style: HitStyle,
}

pub struct ViewModel<'a> {
    pub win_w: i32,
    pub win_h: i32,
    pub active_page: ActivePage,
    pub sidebar_user_collapsed: bool,
    pub hovered_hit: Option<usize>,

    pub tool: ToolKind,
    pub color_idx: usize,
    pub stroke_width: f32,
    pub next_step_number: u32,
    pub can_undo: bool,
    pub can_redo: bool,

    pub base_dims: Option<(u32, u32)>,
    pub baked_image: Option<&'a ImageBuf>,
    pub img_rect: Option<RectI>,
    pub zoom: f32,
    pub pending_crop: Option<RectI>,
    pub active_text: Option<&'a ActiveTextEdit>,

    pub config: &'a AppConfig,
    pub recent_snips: &'a [RecentSnip],
    pub recent_search: &'a str,
    pub recent_ocr: &'a RecentOcr,
    pub recent_search_focused: bool,
    pub recent_scroll_y: i32,
    pub settings_scroll_y: i32,

    pub autostart_enabled: bool,
    pub default_app_registered: bool,
    pub open_pin_count: usize,
    pub status_text: &'a str,
}

pub struct RenderMetrics {
    pub max_recent_scroll: i32,
    pub max_settings_scroll: i32,
}

/// Compute effective sidebar width: collapses automatically when client width < 960px.
pub fn compute_sidebar_width(client_w: i32, user_collapsed: bool) -> i32 {
    if client_w < SIDEBAR_AUTO_COLLAPSE_W || user_collapsed {
        SIDEBAR_COLLAPSED_W
    } else {
        SIDEBAR_EXPANDED_W
    }
}

pub fn is_sidebar_expanded(client_w: i32, user_collapsed: bool) -> bool {
    compute_sidebar_width(client_w, user_collapsed) == SIDEBAR_EXPANDED_W
}

pub fn editor_viewport_rect(win_w: i32, win_h: i32, sidebar_w: i32) -> RectI {
    RectI {
        left: sidebar_w,
        top: EDITOR_TOP_H,
        right: win_w.max(sidebar_w + 1),
        bottom: (win_h - STATUS_H).max(EDITOR_TOP_H + 1),
    }
}

pub fn recent_list_viewport_rect(win_w: i32, win_h: i32, sidebar_w: i32) -> RectI {
    let top = HEADER_H + RECENT_COL_HEADER_H;
    RectI {
        left: sidebar_w,
        top,
        right: win_w.max(sidebar_w + 1),
        bottom: (win_h - STATUS_H).max(top + 1),
    }
}

pub fn settings_viewport_rect(win_w: i32, win_h: i32, sidebar_w: i32) -> RectI {
    RectI {
        left: sidebar_w,
        top: HEADER_H,
        right: win_w.max(sidebar_w + 1),
        bottom: (win_h - STATUS_H).max(HEADER_H + 1),
    }
}

/// Filter `snips` indices by case-insensitive substring match against `file_name`.
pub fn filter_recent_indices(snips: &[RecentSnip], query: &str) -> Vec<usize> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return (0..snips.len()).collect();
    }
    let needle = trimmed.to_ascii_lowercase();
    snips
        .iter()
        .enumerate()
        .filter(|(_, s)| s.file_name.to_ascii_lowercase().contains(&needle))
        .map(|(i, _)| i)
        .collect()
}

/// Truncate a path from the front so the trailing folder segments stay readable in tight spaces.
pub fn truncate_path_tail(path: &Path, max_chars: usize) -> String {
    let full = path.to_string_lossy();
    let chars: Vec<char> = full.chars().collect();
    if chars.len() <= max_chars || max_chars <= 4 {
        return full.into_owned();
    }
    let keep = max_chars.saturating_sub(3);
    let tail: String = chars[chars.len() - keep..].iter().collect();
    format!("...{tail}")
}

fn intersect_rect(a: RectI, b: RectI) -> RectI {
    RectI {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

fn is_error_status(status: &str) -> bool {
    let lower = status.to_ascii_lowercase();
    lower.contains("failed") || lower.contains("error")
}

fn draw_vline(canvas: &mut SurfaceCanvas<'_>, x: i32, y0: i32, y1: i32, color: Color) {
    fill_rect_canvas(
        canvas,
        RectI {
            left: x,
            top: y0,
            right: x + 1,
            bottom: y1,
        },
        color,
    );
}

fn draw_hline(canvas: &mut SurfaceCanvas<'_>, x0: i32, x1: i32, y: i32, color: Color) {
    fill_rect_canvas(
        canvas,
        RectI {
            left: x0,
            top: y,
            right: x1,
            bottom: y + 1,
        },
        color,
    );
}

fn draw_dashed_rect_clipped(
    canvas: &mut SurfaceCanvas<'_>,
    rect: RectI,
    clip: RectI,
    dash: i32,
    gap: i32,
    color: Color,
) {
    let stride = (dash + gap).max(2);
    // Top & bottom horizontal edges
    let mut x = rect.left;
    while x < rect.right {
        let seg_r = (x + dash).min(rect.right);
        let top_seg = intersect_rect(
            RectI {
                left: x,
                top: rect.top,
                right: seg_r,
                bottom: rect.top + 1,
            },
            clip,
        );
        if !top_seg.is_empty() {
            fill_rect_canvas(canvas, top_seg, color);
        }
        let bot_seg = intersect_rect(
            RectI {
                left: x,
                top: rect.bottom - 1,
                right: seg_r,
                bottom: rect.bottom,
            },
            clip,
        );
        if !bot_seg.is_empty() {
            fill_rect_canvas(canvas, bot_seg, color);
        }
        x += stride;
    }
    // Left & right vertical edges
    let mut y = rect.top;
    while y < rect.bottom {
        let seg_b = (y + dash).min(rect.bottom);
        let left_seg = intersect_rect(
            RectI {
                left: rect.left,
                top: y,
                right: rect.left + 1,
                bottom: seg_b,
            },
            clip,
        );
        if !left_seg.is_empty() {
            fill_rect_canvas(canvas, left_seg, color);
        }
        let right_seg = intersect_rect(
            RectI {
                left: rect.right - 1,
                top: y,
                right: rect.right,
                bottom: seg_b,
            },
            clip,
        );
        if !right_seg.is_empty() {
            fill_rect_canvas(canvas, right_seg, color);
        }
        y += stride;
    }
}

/// Build the full list of interactive hit items for the current page & window size.
pub fn build_layout(vm: &ViewModel<'_>, hits: &mut Vec<UiHitItem>) -> RenderMetrics {
    hits.clear();
    let sidebar_w = compute_sidebar_width(vm.win_w, vm.sidebar_user_collapsed);
    let expanded = is_sidebar_expanded(vm.win_w, vm.sidebar_user_collapsed);

    build_sidebar_hits(vm, sidebar_w, expanded, hits);

    match vm.active_page {
        ActivePage::Editor => {
            build_editor_hits(vm, sidebar_w, hits);
            RenderMetrics {
                max_recent_scroll: 0,
                max_settings_scroll: 0,
            }
        }
        ActivePage::Recent => {
            let max_recent_scroll = build_recent_hits(vm, sidebar_w, hits);
            RenderMetrics {
                max_recent_scroll,
                max_settings_scroll: 0,
            }
        }
        ActivePage::Settings => {
            let max_settings_scroll = build_settings_hits(vm, sidebar_w, hits);
            RenderMetrics {
                max_recent_scroll: 0,
                max_settings_scroll,
            }
        }
    }
}

fn build_sidebar_hits(
    vm: &ViewModel<'_>,
    sidebar_w: i32,
    expanded: bool,
    hits: &mut Vec<UiHitItem>,
) {
    // Collapse / Expand button in 48px brand header
    let toggle_rc = if expanded {
        RectI {
            left: sidebar_w - 38,
            top: 10,
            right: sidebar_w - 10,
            bottom: 38,
        }
    } else {
        RectI {
            left: 10,
            top: 9,
            right: sidebar_w - 10,
            bottom: 39,
        }
    };
    hits.push(UiHitItem {
        rect: toggle_rc,
        label: Cow::Borrowed(""),
        action: UiAction::ToggleSidebar,
        disabled: vm.win_w < SIDEBAR_AUTO_COLLAPSE_W,
        style: HitStyle::IconOnlyBtn {
            icon: if expanded {
                IconKind::CollapseLeft
            } else {
                IconKind::ExpandRight
            },
        },
    });

    // Navigation section
    let mut y = if expanded {
        HEADER_H + 26
    } else {
        HEADER_H + 10
    };
    let nav_pad = if expanded { 10 } else { 8 };
    let nav_h = 32;
    let recent_badge = if expanded && !vm.recent_snips.is_empty() {
        Some(vm.recent_snips.len().to_string())
    } else {
        None
    };

    let nav_items: [(&'static str, IconKind, ActivePage, Option<String>); 3] = [
        ("Editor", IconKind::Editor, ActivePage::Editor, None),
        (
            "Recent Snips",
            IconKind::Recent,
            ActivePage::Recent,
            recent_badge,
        ),
        ("Settings", IconKind::Settings, ActivePage::Settings, None),
    ];
    for (label, icon, page, badge) in nav_items {
        hits.push(UiHitItem {
            rect: RectI {
                left: nav_pad,
                top: y,
                right: sidebar_w - nav_pad,
                bottom: y + nav_h,
            },
            label: Cow::Borrowed(label),
            action: UiAction::SetPage(page),
            disabled: false,
            style: HitStyle::NavItem {
                icon,
                active: vm.active_page == page,
                badge,
                shortcut: None,
                collapsed: !expanded,
            },
        });
        y += nav_h + 2;
    }

    // Quick Capture section
    y += if expanded { 30 } else { 14 };
    let qc_h = 30;
    let captures: [(&'static str, IconKind, SnipMode, Option<&'static str>); 5] = [
        (
            "Rect Snip",
            IconKind::RectSnip,
            SnipMode::Rect,
            Some("PrtSc"),
        ),
        ("Window Snip", IconKind::WindowSnip, SnipMode::Window, None),
        ("Freeform", IconKind::Freeform, SnipMode::Freeform, None),
        (
            "Fullscreen",
            IconKind::Fullscreen,
            SnipMode::Fullscreen,
            None,
        ),
        (
            "Color Picker",
            IconKind::ColorPicker,
            SnipMode::ColorPicker,
            None,
        ),
    ];
    for (label, icon, mode, shortcut) in captures {
        hits.push(UiHitItem {
            rect: RectI {
                left: nav_pad,
                top: y,
                right: sidebar_w - nav_pad,
                bottom: y + qc_h,
            },
            label: Cow::Borrowed(label),
            action: UiAction::QuickCapture(mode),
            disabled: false,
            style: HitStyle::NavItem {
                icon,
                active: false,
                badge: None,
                shortcut: if expanded { shortcut } else { None },
                collapsed: !expanded,
            },
        });
        y += qc_h + 2;
    }

    // Save Folder bottom card button (expanded & enough height)
    let footer_top = (vm.win_h - 44).max(HEADER_H + 1);
    let card_h = 88;
    let card_top = footer_top - card_h - 10;
    if expanded && card_top >= y + 6 {
        hits.push(UiHitItem {
            rect: RectI {
                left: 18,
                top: card_top + card_h - 34,
                right: sidebar_w - 18,
                bottom: card_top + card_h - 8,
            },
            label: Cow::Borrowed("Change Folder"),
            action: UiAction::ChangeSaveFolder,
            disabled: false,
            style: HitStyle::OutlinedBtn {
                icon: None,
                active: false,
                emphasized: false,
                danger: false,
            },
        });
    }

    // Footer Hide button
    if expanded {
        hits.push(UiHitItem {
            rect: RectI {
                left: sidebar_w - 56,
                top: footer_top + 10,
                right: sidebar_w - 10,
                bottom: footer_top + 34,
            },
            label: Cow::Borrowed("Hide"),
            action: UiAction::HideToTray,
            disabled: false,
            style: HitStyle::OutlinedBtn {
                icon: None,
                active: false,
                emphasized: false,
                danger: false,
            },
        });
    } else {
        hits.push(UiHitItem {
            rect: RectI {
                left: 10,
                top: footer_top + 8,
                right: sidebar_w - 10,
                bottom: footer_top + 36,
            },
            label: Cow::Borrowed(""),
            action: UiAction::HideToTray,
            disabled: false,
            style: HitStyle::IconOnlyBtn {
                icon: IconKind::Tray,
            },
        });
    }
}

fn build_editor_hits(vm: &ViewModel<'_>, sidebar_w: i32, hits: &mut Vec<UiHitItem>) {
    let has_img = vm.base_dims.is_some();
    let content_left = sidebar_w;
    let content_right = vm.win_w;

    // === Header right-aligned actions (48px) ===
    let pin_label: Cow<'static, str> = if vm.open_pin_count > 0 {
        Cow::Owned(format!("Pin ({})", vm.open_pin_count))
    } else {
        Cow::Borrowed("Pin")
    };
    let pin_w = if vm.open_pin_count > 0 { 80 } else { 60 };
    let header_btns: [(Cow<'static, str>, i32, IconKind, UiAction, bool, bool); 6] = [
        (
            Cow::Borrowed("Open"),
            66,
            IconKind::Open,
            UiAction::OpenImage,
            false,
            false,
        ),
        (
            Cow::Borrowed("Save"),
            64,
            IconKind::Save,
            UiAction::SaveImage,
            !has_img,
            false,
        ),
        (
            Cow::Borrowed("Copy"),
            66,
            IconKind::Copy,
            UiAction::CopyImage,
            !has_img,
            false,
        ),
        (
            Cow::Borrowed("OCR"),
            60,
            IconKind::Ocr,
            UiAction::OcrCopy,
            !has_img,
            false,
        ),
        (
            pin_label,
            pin_w,
            IconKind::Pin,
            UiAction::PinImage,
            !has_img,
            false,
        ),
        (
            Cow::Borrowed("New Snip"),
            102,
            IconKind::RectSnip,
            UiAction::NewSnip,
            false,
            true,
        ),
    ];

    let mut rx = content_right - 14;
    let hy = 9;
    let hh = 30;
    for (label, bw, icon, action, disabled, emphasized) in header_btns {
        let left = rx - bw;
        if left > content_left + 110 {
            hits.push(UiHitItem {
                rect: RectI {
                    left,
                    top: hy,
                    right: rx,
                    bottom: hy + hh,
                },
                label,
                action,
                disabled,
                style: HitStyle::OutlinedBtn {
                    icon: Some(icon),
                    active: false,
                    emphasized,
                    danger: false,
                },
            });
            rx = left - 6;
        }
    }

    // === Row 1: 11 Compact Tool Pills + Right-aligned Undo / Redo (40px) ===
    let row1_top = HEADER_H;
    let ty = row1_top + 6;
    let th = 28;
    let mut tx = content_left + 14;

    let tools: [(&'static str, i32, ToolKind); 11] = [
        ("Pen", 42, ToolKind::Pen),
        ("HiLite", 48, ToolKind::Highlighter),
        ("Arrow", 50, ToolKind::Arrow),
        ("Rect", 42, ToolKind::Rect),
        ("Oval", 42, ToolKind::Ellipse),
        ("Line", 40, ToolKind::Line),
        ("Mosaic", 54, ToolKind::Redact),
        ("Blur", 40, ToolKind::Blur),
        ("Text", 42, ToolKind::Text),
        ("Step", 42, ToolKind::Step),
        ("Crop", 44, ToolKind::Crop),
    ];

    // Reserve space for Undo + Redo on the right
    let redo_w = 48;
    let undo_w = 48;
    let redo_left = content_right - 14 - redo_w;
    let undo_left = redo_left - 5 - undo_w;
    let tools_max_x = undo_left - 8;

    for (label, bw, kind) in tools {
        if tx + bw <= tools_max_x {
            hits.push(UiHitItem {
                rect: RectI {
                    left: tx,
                    top: ty,
                    right: tx + bw,
                    bottom: ty + th,
                },
                label: Cow::Borrowed(label),
                action: UiAction::SetTool(kind),
                disabled: !has_img,
                style: HitStyle::ToolPill {
                    active: vm.tool == kind,
                },
            });
            tx += bw + 4;
        }
    }

    hits.push(UiHitItem {
        rect: RectI {
            left: undo_left,
            top: ty,
            right: undo_left + undo_w,
            bottom: ty + th,
        },
        label: Cow::Borrowed("Undo"),
        action: UiAction::Undo,
        disabled: !vm.can_undo,
        style: HitStyle::OutlinedBtn {
            icon: None,
            active: false,
            emphasized: false,
            danger: false,
        },
    });
    hits.push(UiHitItem {
        rect: RectI {
            left: redo_left,
            top: ty,
            right: redo_left + redo_w,
            bottom: ty + th,
        },
        label: Cow::Borrowed("Redo"),
        action: UiAction::Redo,
        disabled: !vm.can_redo,
        style: HitStyle::OutlinedBtn {
            icon: None,
            active: false,
            emphasized: false,
            danger: false,
        },
    });

    // === Row 2: 8 Color Dots + Size Stepper + Fit/100% + Contextual Actions (36px) ===
    let row2_top = HEADER_H + TOOL_ROW1_H;
    let py = row2_top + 6;
    let ph = 24;
    let mut px = content_left + 14;

    for (i, &col) in PALETTE.iter().enumerate() {
        hits.push(UiHitItem {
            rect: RectI {
                left: px,
                top: row2_top + 7,
                right: px + 22,
                bottom: row2_top + 29,
            },
            label: Cow::Borrowed(""),
            action: UiAction::SetColor(i),
            disabled: !has_img,
            style: HitStyle::Swatch {
                color: col,
                active: vm.color_idx == i,
            },
        });
        px += 26;
    }

    // Gap for vertical divider + size stepper: `- <size>px +`
    px += 16;
    hits.push(UiHitItem {
        rect: RectI {
            left: px,
            top: py,
            right: px + 24,
            bottom: py + ph,
        },
        label: Cow::Borrowed("-"),
        action: UiAction::StrokeDec,
        disabled: !has_img,
        style: HitStyle::OutlinedBtn {
            icon: None,
            active: false,
            emphasized: false,
            danger: false,
        },
    });
    // Leave 42px center readout for `<size>px`
    px += 24 + 42;
    hits.push(UiHitItem {
        rect: RectI {
            left: px,
            top: py,
            right: px + 24,
            bottom: py + ph,
        },
        label: Cow::Borrowed("+"),
        action: UiAction::StrokeInc,
        disabled: !has_img,
        style: HitStyle::OutlinedBtn {
            icon: None,
            active: false,
            emphasized: false,
            danger: false,
        },
    });

    // Gap for vertical divider + zoom controls
    px += 24 + 18;
    hits.push(UiHitItem {
        rect: RectI {
            left: px,
            top: py,
            right: px + 38,
            bottom: py + ph,
        },
        label: Cow::Borrowed("Fit"),
        action: UiAction::ZoomFit,
        disabled: !has_img,
        style: HitStyle::OutlinedBtn {
            icon: None,
            active: false,
            emphasized: false,
            danger: false,
        },
    });
    px += 38 + 4;
    hits.push(UiHitItem {
        rect: RectI {
            left: px,
            top: py,
            right: px + 46,
            bottom: py + ph,
        },
        label: Cow::Borrowed("100%"),
        action: UiAction::Zoom100,
        disabled: !has_img,
        style: HitStyle::OutlinedBtn {
            icon: None,
            active: false,
            emphasized: false,
            danger: false,
        },
    });
    px += 46 + 14;

    // Contextual actions on Row 2
    if let Some(crop) = vm.pending_crop
        && crop.width() >= 4
        && crop.height() >= 4
    {
        let apply_w = 78;
        let cancel_w = 64;
        if px + apply_w + 6 + cancel_w <= content_right - 14 {
            hits.push(UiHitItem {
                rect: RectI {
                    left: px,
                    top: py,
                    right: px + apply_w,
                    bottom: py + ph,
                },
                label: Cow::Borrowed("Apply"),
                action: UiAction::ApplyCrop,
                disabled: false,
                style: HitStyle::OutlinedBtn {
                    icon: Some(IconKind::Check),
                    active: true,
                    emphasized: true,
                    danger: false,
                },
            });
            hits.push(UiHitItem {
                rect: RectI {
                    left: px + apply_w + 6,
                    top: py,
                    right: px + apply_w + 6 + cancel_w,
                    bottom: py + ph,
                },
                label: Cow::Borrowed("Cancel"),
                action: UiAction::CancelCrop,
                disabled: false,
                style: HitStyle::OutlinedBtn {
                    icon: None,
                    active: false,
                    emphasized: false,
                    danger: true,
                },
            });
        }
    } else if has_img && vm.tool == ToolKind::Step {
        let reset_w = 72;
        if px + reset_w <= content_right - 14 {
            hits.push(UiHitItem {
                rect: RectI {
                    left: px,
                    top: py,
                    right: px + reset_w,
                    bottom: py + ph,
                },
                label: Cow::Borrowed("Reset #1"),
                action: UiAction::ResetStepCounter,
                disabled: false,
                style: HitStyle::OutlinedBtn {
                    icon: None,
                    active: false,
                    emphasized: false,
                    danger: false,
                },
            });
        }
    }
}

const OPEN_FOLDER_W: i32 = 112;
const REFRESH_W: i32 = 84;
const OCR_SEARCH_W: i32 = 154;

fn recent_search_bounds(win_w: i32, sidebar_w: i32) -> (i32, i32) {
    let width = (win_w - sidebar_w - 564).clamp(156, 290);
    let right = win_w - 14 - OPEN_FOLDER_W - 6 - REFRESH_W - 8 - OCR_SEARCH_W - 6;
    (right - width, width)
}

fn build_recent_hits(vm: &ViewModel<'_>, sidebar_w: i32, hits: &mut Vec<UiHitItem>) -> i32 {
    let content_left = sidebar_w;
    let content_right = vm.win_w;
    let hy = 9;
    let hh = 30;

    // Title, input and toggle share one geometry calculation at every sidebar width.
    let open_w = OPEN_FOLDER_W;
    let refresh_w = REFRESH_W;
    let open_left = content_right - 14 - open_w;
    let refresh_left = open_left - 6 - refresh_w;
    let (search_left, search_w) = recent_search_bounds(content_right, content_left);

    if search_left > content_left + 130 {
        hits.push(UiHitItem {
            rect: RectI {
                left: search_left + search_w + 6,
                top: hy,
                right: refresh_left - 8,
                bottom: hy + hh,
            },
            label: Cow::Borrowed("Search text (OCR)"),
            action: UiAction::ToggleRecentOcr,
            disabled: false,
            style: HitStyle::OutlinedBtn {
                icon: Some(IconKind::Ocr),
                active: vm.recent_ocr.enabled(),
                emphasized: vm.recent_ocr.enabled(),
                danger: false,
            },
        });
        hits.push(UiHitItem {
            rect: RectI {
                left: search_left,
                top: hy,
                right: search_left + search_w,
                bottom: hy + hh,
            },
            label: Cow::Owned(vm.recent_search.to_owned()),
            action: UiAction::FocusRecentSearch,
            disabled: false,
            style: HitStyle::SearchInput {
                focused: vm.recent_search_focused,
                has_text: !vm.recent_search.is_empty(),
            },
        });
        if !vm.recent_search.is_empty() {
            hits.push(UiHitItem {
                rect: RectI {
                    left: search_left + search_w - 24,
                    top: hy + 4,
                    right: search_left + search_w - 4,
                    bottom: hy + hh - 4,
                },
                label: Cow::Borrowed("×"),
                action: UiAction::ClearRecentSearch,
                disabled: false,
                style: HitStyle::ClearSearchX,
            });
        }
    }

    hits.push(UiHitItem {
        rect: RectI {
            left: refresh_left,
            top: hy,
            right: refresh_left + refresh_w,
            bottom: hy + hh,
        },
        label: Cow::Borrowed("Refresh"),
        action: UiAction::RefreshRecent,
        disabled: false,
        style: HitStyle::OutlinedBtn {
            icon: Some(IconKind::Refresh),
            active: false,
            emphasized: false,
            danger: false,
        },
    });
    hits.push(UiHitItem {
        rect: RectI {
            left: open_left,
            top: hy,
            right: open_left + open_w,
            bottom: hy + hh,
        },
        label: Cow::Borrowed("Open Folder"),
        action: UiAction::OpenSaveFolder,
        disabled: false,
        style: HitStyle::OutlinedBtn {
            icon: Some(IconKind::Folder),
            active: false,
            emphasized: false,
            danger: false,
        },
    });

    // Scrollable rows
    let list_vp = recent_list_viewport_rect(vm.win_w, vm.win_h, sidebar_w);
    let filtered = vm.recent_ocr.indices(vm.recent_snips, vm.recent_search);
    let total_h = (filtered.len() as i32).saturating_mul(RECENT_ROW_H);
    let max_scroll = (total_h - list_vp.height()).max(0);
    let scroll_y = vm.recent_scroll_y.clamp(0, max_scroll);

    let pin_w = 56;
    let copy_w = 60;
    let row_open_w = 58;
    let pin_left = content_right - 16 - pin_w;
    let copy_left = pin_left - 6 - copy_w;
    let row_open_left = copy_left - 6 - row_open_w;

    for (vis_idx, &snip_idx) in filtered.iter().enumerate() {
        let row_top = list_vp.top + (vis_idx as i32) * RECENT_ROW_H - scroll_y;
        let row_bottom = row_top + RECENT_ROW_H;
        if row_bottom <= list_vp.top || row_top >= list_vp.bottom {
            continue;
        }
        let clipped_row = intersect_rect(
            RectI {
                left: list_vp.left,
                top: row_top,
                right: list_vp.right,
                bottom: row_bottom,
            },
            list_vp,
        );
        if clipped_row.is_empty() {
            continue;
        }

        // Row background click opens in Editor (pushed before row buttons so buttons win hit-test)
        hits.push(UiHitItem {
            rect: clipped_row,
            label: Cow::Borrowed(""),
            action: UiAction::RecentOpen(snip_idx),
            disabled: false,
            style: HitStyle::RecentRow,
        });

        let btn_top = row_top + (RECENT_ROW_H - 28) / 2;
        let btn_bottom = btn_top + 28;
        if btn_top >= list_vp.top && btn_bottom <= list_vp.bottom {
            for (left, bw, label, icon, action) in [
                (
                    row_open_left,
                    row_open_w,
                    "Open",
                    None,
                    UiAction::RecentOpen(snip_idx),
                ),
                (
                    copy_left,
                    copy_w,
                    "Copy",
                    None,
                    UiAction::RecentCopy(snip_idx),
                ),
                (
                    pin_left,
                    pin_w,
                    "Pin",
                    Some(IconKind::Pin),
                    UiAction::RecentPin(snip_idx),
                ),
            ] {
                hits.push(UiHitItem {
                    rect: RectI {
                        left,
                        top: btn_top,
                        right: left + bw,
                        bottom: btn_bottom,
                    },
                    label: Cow::Borrowed(label),
                    action,
                    disabled: false,
                    style: HitStyle::OutlinedBtn {
                        icon,
                        active: false,
                        emphasized: false,
                        danger: false,
                    },
                });
            }
        }
    }

    max_scroll
}

fn build_settings_hits(vm: &ViewModel<'_>, sidebar_w: i32, hits: &mut Vec<UiHitItem>) -> i32 {
    let vp = settings_viewport_rect(vm.win_w, vm.win_h, sidebar_w);
    let pad_x = 24;
    let card_w = (vp.width() - pad_x * 2).clamp(320, 780);
    let card_left = vp.left + pad_x;
    let card_right = card_left + card_w;

    // Total content height: Save Location section (24 + 34 + 132 = 190) + Capture section (24 + 34 + 5*56 = 338) + 28 pad = 556
    let content_total_h = 548;
    let max_scroll = (content_total_h - vp.height()).max(0);
    let scroll_y = vm.settings_scroll_y.clamp(0, max_scroll);

    // Section 1: Save Location card buttons
    let sec1_card_top = vp.top + 52 - scroll_y;
    let btn_y = sec1_card_top + 86;
    let btn_h = 30;
    let mut bx = card_left + 16;

    for (label, bw, icon, action) in [
        (
            "Browse...",
            102,
            Some(IconKind::Folder),
            UiAction::ChangeSaveFolder,
        ),
        (
            "Open Folder",
            112,
            Some(IconKind::Open),
            UiAction::OpenSaveFolder,
        ),
        ("Reset Default", 112, None, UiAction::ResetSaveFolder),
    ] {
        let rc = RectI {
            left: bx,
            top: btn_y,
            right: bx + bw,
            bottom: btn_y + btn_h,
        };
        if rc.top >= vp.top && rc.bottom <= vp.bottom {
            hits.push(UiHitItem {
                rect: rc,
                label: Cow::Borrowed(label),
                action,
                disabled: false,
                style: HitStyle::OutlinedBtn {
                    icon,
                    active: false,
                    emphasized: false,
                    danger: false,
                },
            });
        }
        bx += bw + 8;
    }

    // Section 2: Capture & Behavior card rows
    let sec2_card_top = sec1_card_top + 132 + 46;
    let row_h = 56;

    // Row 0: Auto-save toggle
    let toggle_w = 42;
    let toggle_h = 22;
    let toggle_left = card_right - 16 - toggle_w;

    for (row_idx, on, action) in [
        (0, vm.config.auto_save, UiAction::ToggleAutoSave),
        (1, vm.config.quiet_shortcut, UiAction::ToggleQuietShortcut),
        (3, vm.autostart_enabled, UiAction::ToggleAutostart),
    ] {
        let ry = sec2_card_top + row_idx * row_h + (row_h - toggle_h) / 2;
        let rc = intersect_rect(
            RectI {
                left: toggle_left,
                top: ry,
                right: toggle_left + toggle_w,
                bottom: ry + toggle_h,
            },
            vp,
        );
        if rc.height() >= 10 {
            hits.push(UiHitItem {
                rect: rc,
                label: Cow::Borrowed(""),
                action,
                disabled: false,
                style: HitStyle::TogglePill { on },
            });
        }
    }

    // Row 2: Capture delay segmented buttons (0s | 3s | 5s | 10s)
    let delay_y = sec2_card_top + 2 * row_h + (row_h - 28) / 2;
    let delays: [(u8, &'static str); 4] = [(0, "0s"), (3, "3s"), (5, "5s"), (10, "10s")];
    let seg_w = 42;
    let total_seg_w = seg_w * 4 + 4 * 3;
    let mut sx = card_right - 16 - total_seg_w;
    for (secs, lbl) in delays {
        let rc = intersect_rect(
            RectI {
                left: sx,
                top: delay_y,
                right: sx + seg_w,
                bottom: delay_y + 28,
            },
            vp,
        );
        if rc.height() >= 12 {
            hits.push(UiHitItem {
                rect: rc,
                label: Cow::Borrowed(lbl),
                action: UiAction::SetDelay(secs),
                disabled: false,
                style: HitStyle::OutlinedBtn {
                    icon: None,
                    active: vm.config.delay_secs == secs,
                    emphasized: false,
                    danger: false,
                },
            });
        }
        sx += seg_w + 4;
    }

    // Row 4: Windows Default Apps button
    let reg_y = sec2_card_top + 4 * row_h + (row_h - 30) / 2;
    let reg_w = 192;
    let reg_rc = RectI {
        left: card_right - 16 - reg_w,
        top: reg_y,
        right: card_right - 16,
        bottom: reg_y + 30,
    };
    if reg_rc.top >= vp.top && reg_rc.bottom <= vp.bottom {
        hits.push(UiHitItem {
            rect: reg_rc,
            label: Cow::Borrowed("Register & Open Settings"),
            action: UiAction::RegisterDefaultApps,
            disabled: false,
            style: HitStyle::OutlinedBtn {
                icon: if vm.default_app_registered {
                    Some(IconKind::Check)
                } else {
                    None
                },
                active: false,
                emphasized: false,
                danger: false,
            },
        });
    }

    max_scroll
}

/// Render the entire Untitled UI Dark window into `surface`.
pub fn render_ui(surface: &mut FrameSurface, vm: &ViewModel<'_>, hits: &[UiHitItem]) {
    let sidebar_w = compute_sidebar_width(vm.win_w, vm.sidebar_user_collapsed);
    let expanded = is_sidebar_expanded(vm.win_w, vm.sidebar_user_collapsed);

    // =========================================================================
    // Pass 1: Direct CPU Pixel Painting (Backgrounds, Images, Panels, Icons)
    // =========================================================================
    if let Some(mut canvas) = surface.canvas_mut() {
        // Fill full app background
        fill_rect_canvas(
            &mut canvas,
            RectI {
                left: 0,
                top: 0,
                right: vm.win_w,
                bottom: vm.win_h,
            },
            theme::BG_APP,
        );

        // 1. Page-specific main content (drawn before chrome headers for clean clipping)
        match vm.active_page {
            ActivePage::Editor => render_editor_content_pixels(&mut canvas, vm, sidebar_w),
            ActivePage::Recent => render_recent_rows_pixels(&mut canvas, vm, sidebar_w, hits),
            ActivePage::Settings => render_settings_pixels(&mut canvas, vm, sidebar_w),
        }

        // 2. Page chrome headers & dividers
        render_page_chrome_pixels(&mut canvas, vm, sidebar_w);

        // 3. Left Sidebar (#131316 + 1px #26262B right divider)
        render_sidebar_pixels(&mut canvas, vm, sidebar_w, expanded);

        // 4. Bottom Status Strip (24px, #131316 + 1px #26262B top border)
        let status_top = (vm.win_h - STATUS_H).max(0);
        fill_rect_canvas(
            &mut canvas,
            RectI {
                left: sidebar_w,
                top: status_top,
                right: vm.win_w,
                bottom: vm.win_h,
            },
            theme::BG_SIDEBAR,
        );
        draw_hline(
            &mut canvas,
            sidebar_w,
            vm.win_w,
            status_top,
            theme::BORDER_SUBTLE,
        );
        let status_dot_col = if is_error_status(vm.status_text) {
            theme::DANGER
        } else {
            theme::STATUS_GREEN
        };
        theme::draw_status_dot(
            &mut canvas,
            sidebar_w + 14,
            status_top + STATUS_H / 2,
            3,
            status_dot_col,
        );

        // 5. Interactive hit controls (buttons, nav pills, swatches, toggles, search box)
        render_hit_controls_pixels(&mut canvas, vm, hits);
    }

    // =========================================================================
    // Pass 2: Crisp ClearType Text Layer on Top of DIBSection
    // =========================================================================
    render_sidebar_text(surface, vm, sidebar_w, expanded);

    match vm.active_page {
        ActivePage::Editor => render_editor_text(surface, vm, sidebar_w),
        ActivePage::Recent => render_recent_text(surface, vm, sidebar_w),
        ActivePage::Settings => render_settings_text(surface, vm, sidebar_w),
    }

    render_hit_controls_text(surface, vm, hits);
    render_status_strip_text(surface, vm, sidebar_w);
}

fn render_sidebar_pixels(
    canvas: &mut SurfaceCanvas<'_>,
    vm: &ViewModel<'_>,
    sidebar_w: i32,
    expanded: bool,
) {
    fill_rect_canvas(
        canvas,
        RectI {
            left: 0,
            top: 0,
            right: sidebar_w,
            bottom: vm.win_h,
        },
        theme::BG_SIDEBAR,
    );
    draw_vline(canvas, sidebar_w - 1, 0, vm.win_h, theme::BORDER_SUBTLE);
    draw_hline(canvas, 0, sidebar_w - 1, HEADER_H - 1, theme::BORDER_SUBTLE);

    if expanded {
        theme::draw_icon(
            canvas,
            IconKind::Brand,
            24,
            HEADER_H / 2,
            theme::TEXT_PRIMARY,
        );
    } else {
        // Subtle separator between Navigation and Quick Capture in collapsed mode
        let sep_y = HEADER_H + 10 + 3 * 34 + 6;
        draw_hline(canvas, 12, sidebar_w - 12, sep_y, theme::BORDER_SUBTLE);
    }

    // Bottom Save Folder card (expanded only)
    let footer_top = (vm.win_h - 44).max(HEADER_H + 1);
    let card_h = 88;
    let card_top = footer_top - card_h - 10;
    let min_card_top = HEADER_H + 26 + 3 * 34 + 30 + 5 * 32 + 6;
    if expanded && card_top >= min_card_top {
        let card_rc = RectI {
            left: 10,
            top: card_top,
            right: sidebar_w - 10,
            bottom: card_top + card_h,
        };
        theme::draw_panel(canvas, card_rc, 8, theme::BG_SURFACE, theme::BORDER_SUBTLE);
        theme::draw_icon(
            canvas,
            IconKind::Folder,
            card_rc.left + 16,
            card_rc.top + 18,
            theme::TEXT_SECONDARY,
        );
    }

    // Footer top divider + green status dot
    draw_hline(canvas, 0, sidebar_w - 1, footer_top, theme::BORDER_SUBTLE);
    if expanded {
        theme::draw_status_dot(canvas, 20, footer_top + 16, 4, theme::STATUS_GREEN);
    } else {
        theme::draw_status_dot(
            canvas,
            sidebar_w - 10,
            footer_top + 10,
            3,
            theme::STATUS_GREEN,
        );
    }
}

fn render_page_chrome_pixels(canvas: &mut SurfaceCanvas<'_>, vm: &ViewModel<'_>, sidebar_w: i32) {
    // 48px Header bar background + divider
    fill_rect_canvas(
        canvas,
        RectI {
            left: sidebar_w,
            top: 0,
            right: vm.win_w,
            bottom: HEADER_H,
        },
        theme::BG_SIDEBAR,
    );
    draw_hline(
        canvas,
        sidebar_w,
        vm.win_w,
        HEADER_H - 1,
        theme::BORDER_SUBTLE,
    );

    match vm.active_page {
        ActivePage::Editor => {
            // Row 1 (Tools, 40px)
            fill_rect_canvas(
                canvas,
                RectI {
                    left: sidebar_w,
                    top: HEADER_H,
                    right: vm.win_w,
                    bottom: HEADER_H + TOOL_ROW1_H,
                },
                theme::BG_APP,
            );
            draw_hline(
                canvas,
                sidebar_w,
                vm.win_w,
                HEADER_H + TOOL_ROW1_H - 1,
                theme::BORDER_SUBTLE,
            );

            // Row 2 (Properties, 36px)
            let row2_top = HEADER_H + TOOL_ROW1_H;
            fill_rect_canvas(
                canvas,
                RectI {
                    left: sidebar_w,
                    top: row2_top,
                    right: vm.win_w,
                    bottom: EDITOR_TOP_H,
                },
                theme::BG_SIDEBAR,
            );
            draw_hline(
                canvas,
                sidebar_w,
                vm.win_w,
                EDITOR_TOP_H - 1,
                theme::BORDER_SUBTLE,
            );

            // Subtle vertical separators between Swatches | Size | Zoom
            let div1_x = sidebar_w + 14 + 8 * 26 + 6;
            let div2_x = div1_x + 10 + 24 + 42 + 24 + 9;
            draw_vline(
                canvas,
                div1_x,
                row2_top + 9,
                row2_top + 27,
                theme::BORDER_SUBTLE,
            );
            draw_vline(
                canvas,
                div2_x,
                row2_top + 9,
                row2_top + 27,
                theme::BORDER_SUBTLE,
            );
        }
        ActivePage::Recent => {
            // Column header band (32px)
            let col_top = HEADER_H;
            fill_rect_canvas(
                canvas,
                RectI {
                    left: sidebar_w,
                    top: col_top,
                    right: vm.win_w,
                    bottom: col_top + RECENT_COL_HEADER_H,
                },
                theme::BG_ELEVATED,
            );
            draw_hline(
                canvas,
                sidebar_w,
                vm.win_w,
                col_top + RECENT_COL_HEADER_H - 1,
                theme::BORDER_SUBTLE,
            );
        }
        ActivePage::Settings => {}
    }
}

fn render_editor_content_pixels(
    canvas: &mut SurfaceCanvas<'_>,
    vm: &ViewModel<'_>,
    sidebar_w: i32,
) {
    let vp = editor_viewport_rect(vm.win_w, vm.win_h, sidebar_w);
    fill_rect_canvas(canvas, vp, theme::BG_APP);

    if let (Some(rc), Some(baked)) = (vm.img_rect, vm.baked_image) {
        let shadow_rc = intersect_rect(
            RectI {
                left: rc.left + 4,
                top: rc.top + 4,
                right: rc.right + 4,
                bottom: rc.bottom + 4,
            },
            vp,
        );
        if !shadow_rc.is_empty() {
            fill_rect_canvas(canvas, shadow_rc, Color::rgba(0, 0, 0, 120));
        }

        let visible_img_rc = intersect_rect(rc, vp);
        if !visible_img_rc.is_empty() {
            draw_checkerboard_canvas(canvas, visible_img_rc, 10);
        }
        blit_scaled_canvas(canvas, baked, rc, vp);

        let border_rc = intersect_rect(rc, vp);
        if !border_rc.is_empty() {
            stroke_rect_1px_canvas(canvas, border_rc, Color::rgba(255, 255, 255, 36));
        }

        // Crop dim & outline overlay
        if let Some(crop) = vm.pending_crop {
            let cr = RectI {
                left: rc.left + (crop.left as f32 * vm.zoom).round() as i32,
                top: rc.top + (crop.top as f32 * vm.zoom).round() as i32,
                right: rc.left + (crop.right as f32 * vm.zoom).round() as i32,
                bottom: rc.top + (crop.bottom as f32 * vm.zoom).round() as i32,
            };
            let dim = Color::rgba(0, 0, 0, 145);
            for strip in [
                RectI {
                    left: rc.left,
                    top: rc.top,
                    right: rc.right,
                    bottom: cr.top,
                },
                RectI {
                    left: rc.left,
                    top: cr.bottom,
                    right: rc.right,
                    bottom: rc.bottom,
                },
                RectI {
                    left: rc.left,
                    top: cr.top,
                    right: cr.left,
                    bottom: cr.bottom,
                },
                RectI {
                    left: cr.right,
                    top: cr.top,
                    right: rc.right,
                    bottom: cr.bottom,
                },
            ] {
                let clipped = intersect_rect(strip, vp);
                if !clipped.is_empty() {
                    fill_rect_canvas(canvas, clipped, dim);
                }
            }
            let clipped_cr = intersect_rect(cr, vp);
            if !clipped_cr.is_empty() {
                stroke_rect_1px_canvas(canvas, clipped_cr, theme::ACCENT_FOCUS);
            }
        }

        // Inline ActiveTextEdit dashed border + crisp caret
        if let Some(te) = vm.active_text {
            let (_, line_h_img) = win_gdi::measure_multiline_text("Ag", te.font_size, false);
            let line_h_img = line_h_img.max(14);
            let (tw_img, th_img) = if te.text.is_empty() {
                (76, line_h_img)
            } else {
                let (w, h) = win_gdi::measure_multiline_text(&te.text, te.font_size, false);
                (w.max(24), h.max(line_h_img))
            };

            let box_rc = RectI {
                left: rc.left + ((te.pos.x - 5.0) * vm.zoom).floor() as i32,
                top: rc.top + ((te.pos.y - 4.0) * vm.zoom).floor() as i32,
                right: rc.left + ((te.pos.x + tw_img as f32 + 10.0) * vm.zoom).ceil() as i32,
                bottom: rc.top + ((te.pos.y + th_img as f32 + 4.0) * vm.zoom).ceil() as i32,
            };
            let bg_hint = intersect_rect(box_rc, vp);
            if !bg_hint.is_empty() {
                fill_rect_canvas(canvas, bg_hint, Color::rgba(13, 13, 15, 72));
            }
            draw_dashed_rect_clipped(canvas, box_rc, vp, 5, 4, theme::ACCENT_FOCUS);

            // Caret at end of last line
            let lines: Vec<&str> = te.text.split('\n').collect();
            let line_idx = lines.len().saturating_sub(1) as i32;
            let last_line = lines.last().copied().unwrap_or("");
            let last_w_img = if last_line.is_empty() {
                0
            } else {
                win_gdi::measure_multiline_text(last_line, te.font_size, false).0
            };
            let caret_x = rc.left + ((te.pos.x + last_w_img as f32 + 1.0) * vm.zoom).round() as i32;
            let caret_top =
                rc.top + ((te.pos.y + (line_idx * line_h_img) as f32) * vm.zoom).round() as i32;
            let caret_bot = rc.top
                + ((te.pos.y + ((line_idx + 1) * line_h_img) as f32) * vm.zoom).round() as i32;

            let caret_shadow = intersect_rect(
                RectI {
                    left: caret_x - 1,
                    top: caret_top,
                    right: caret_x + 3,
                    bottom: caret_bot.max(caret_top + 12),
                },
                vp,
            );
            if !caret_shadow.is_empty() {
                fill_rect_canvas(canvas, caret_shadow, Color::rgba(0, 0, 0, 160));
            }
            let caret_core = intersect_rect(
                RectI {
                    left: caret_x,
                    top: caret_top,
                    right: caret_x + 2,
                    bottom: caret_bot.max(caret_top + 12),
                },
                vp,
            );
            if !caret_core.is_empty() {
                fill_rect_canvas(canvas, caret_core, theme::TEXT_PRIMARY);
            }
        }
    } else {
        // Calm monochrome Untitled UI Empty State card
        let cw = 480.min(vp.width() - 32).max(260);
        let ch = 196;
        let card = RectI {
            left: vp.left + (vp.width() - cw) / 2,
            top: vp.top + (vp.height() - ch) / 2,
            right: vp.left + (vp.width() + cw) / 2,
            bottom: vp.top + (vp.height() + ch) / 2,
        };
        theme::draw_panel(canvas, card, 10, theme::BG_SURFACE, theme::BORDER_SUBTLE);

        // Centered monochrome icon badge
        let badge = RectI {
            left: card.left + cw / 2 - 20,
            top: card.top + 22,
            right: card.left + cw / 2 + 20,
            bottom: card.top + 62,
        };
        theme::draw_panel(canvas, badge, 8, theme::BG_ELEVATED, theme::BORDER_STRONG);
        theme::draw_icon(
            canvas,
            IconKind::RectSnip,
            badge.left + 20,
            badge.top + 20,
            theme::TEXT_PRIMARY,
        );

        // 4 shortcut pills at bottom of empty card
        let pill_w = ((cw - 32 - 24) / 4).clamp(64, 108);
        let total_w = pill_w * 4 + 24;
        let mut px = card.left + (cw - total_w) / 2;
        let py = card.bottom - 52;
        for _ in 0..4 {
            theme::draw_panel(
                canvas,
                RectI {
                    left: px,
                    top: py,
                    right: px + pill_w,
                    bottom: py + 30,
                },
                6,
                theme::BG_ELEVATED,
                theme::BORDER_STRONG,
            );
            px += pill_w + 8;
        }
    }
}

fn render_recent_rows_pixels(
    canvas: &mut SurfaceCanvas<'_>,
    vm: &ViewModel<'_>,
    sidebar_w: i32,
    hits: &[UiHitItem],
) {
    let list_vp = recent_list_viewport_rect(vm.win_w, vm.win_h, sidebar_w);
    let filtered = vm.recent_ocr.indices(vm.recent_snips, vm.recent_search);

    if filtered.is_empty() {
        let cw = 360.min(list_vp.width() - 32).max(200);
        let ch = 128;
        let card = RectI {
            left: list_vp.left + (list_vp.width() - cw) / 2,
            top: list_vp.top + (list_vp.height() - ch) / 2,
            right: list_vp.left + (list_vp.width() + cw) / 2,
            bottom: list_vp.top + (list_vp.height() + ch) / 2,
        };
        theme::draw_panel(canvas, card, 10, theme::BG_SURFACE, theme::BORDER_SUBTLE);
        theme::draw_icon(
            canvas,
            IconKind::Recent,
            card.left + cw / 2,
            card.top + 34,
            theme::TEXT_MUTED,
        );
        return;
    }

    let total_h = (filtered.len() as i32).saturating_mul(RECENT_ROW_H);
    let max_scroll = (total_h - list_vp.height()).max(0);
    let scroll_y = vm.recent_scroll_y.clamp(0, max_scroll);

    // Determine which snip index is currently hovered (via row or any action button on that row)
    let hovered_snip = vm
        .hovered_hit
        .and_then(|idx| hits.get(idx))
        .and_then(|h| match h.action {
            UiAction::RecentOpen(i) | UiAction::RecentCopy(i) | UiAction::RecentPin(i) => Some(i),
            _ => None,
        });

    for (vis_idx, &snip_idx) in filtered.iter().enumerate() {
        let row_top = list_vp.top + (vis_idx as i32) * RECENT_ROW_H - scroll_y;
        let row_bottom = row_top + RECENT_ROW_H;
        if row_bottom <= list_vp.top || row_top >= list_vp.bottom {
            continue;
        }
        let clipped_row = intersect_rect(
            RectI {
                left: list_vp.left,
                top: row_top,
                right: list_vp.right,
                bottom: row_bottom,
            },
            list_vp,
        );
        if hovered_snip == Some(snip_idx) {
            fill_rect_canvas(canvas, clipped_row, ROW_HOVER_BG);
        }
        // Bottom row divider
        if row_bottom > list_vp.top && row_bottom <= list_vp.bottom {
            draw_hline(
                canvas,
                list_vp.left,
                list_vp.right,
                row_bottom - 1,
                ROW_DIVIDER,
            );
        }

        // Monochrome image badge on left
        let badge_top = row_top + (RECENT_ROW_H - 30) / 2;
        let badge_rc = RectI {
            left: list_vp.left + 16,
            top: badge_top,
            right: list_vp.left + 46,
            bottom: badge_top + 30,
        };
        if badge_rc.top >= list_vp.top && badge_rc.bottom <= list_vp.bottom {
            theme::draw_panel(canvas, badge_rc, 6, theme::BG_SURFACE, theme::BORDER_SUBTLE);
            theme::draw_icon(
                canvas,
                IconKind::Editor,
                badge_rc.left + 15,
                badge_rc.top + 15,
                theme::TEXT_SECONDARY,
            );
        }
    }

    // Subtle right scrollbar thumb when scrollable
    if max_scroll > 0 && list_vp.height() > 24 {
        let track_h = list_vp.height() - 8;
        let thumb_h = ((list_vp.height() as f32 / total_h as f32) * track_h as f32)
            .round()
            .clamp(24.0, track_h as f32) as i32;
        let ratio = scroll_y as f32 / max_scroll as f32;
        let thumb_y = list_vp.top + 4 + ((track_h - thumb_h) as f32 * ratio).round() as i32;
        fill_rounded_rect_canvas(
            canvas,
            RectI {
                left: list_vp.right - 6,
                top: thumb_y,
                right: list_vp.right - 2,
                bottom: thumb_y + thumb_h,
            },
            2.0,
            theme::BORDER_STRONG,
            None,
        );
    }
}

fn render_settings_pixels(canvas: &mut SurfaceCanvas<'_>, vm: &ViewModel<'_>, sidebar_w: i32) {
    let vp = settings_viewport_rect(vm.win_w, vm.win_h, sidebar_w);
    let pad_x = 24;
    let card_w = (vp.width() - pad_x * 2).clamp(320, 780);
    let card_left = vp.left + pad_x;
    let card_right = card_left + card_w;

    let content_total_h = 548;
    let max_scroll = (content_total_h - vp.height()).max(0);
    let scroll_y = vm.settings_scroll_y.clamp(0, max_scroll);

    // Section 1 card: Save Location
    let sec1_card_top = vp.top + 52 - scroll_y;
    let sec1_card = RectI {
        left: card_left,
        top: sec1_card_top,
        right: card_right,
        bottom: sec1_card_top + 132,
    };
    theme::draw_panel(
        canvas,
        sec1_card,
        8,
        theme::BG_SURFACE,
        theme::BORDER_SUBTLE,
    );

    // Path display input box inside Save Location card
    let path_box = RectI {
        left: card_left + 16,
        top: sec1_card_top + 40,
        right: card_right - 16,
        bottom: sec1_card_top + 74,
    };
    theme::draw_panel(canvas, path_box, 6, theme::BG_APP, theme::BORDER_STRONG);

    // Section 2 card: Capture & Behavior (5 rows x 56px = 280px)
    let sec2_card_top = sec1_card_top + 132 + 46;
    let row_h = 56;
    let sec2_card = RectI {
        left: card_left,
        top: sec2_card_top,
        right: card_right,
        bottom: sec2_card_top + row_h * 5,
    };
    theme::draw_panel(
        canvas,
        sec2_card,
        8,
        theme::BG_SURFACE,
        theme::BORDER_SUBTLE,
    );

    for i in 1..5 {
        let dy = sec2_card_top + i * row_h;
        if dy >= vp.top && dy < vp.bottom {
            draw_hline(canvas, card_left + 1, card_right - 1, dy, ROW_DIVIDER);
        }
    }

    // Status dot on Windows Default Apps row
    let reg_dot_y = sec2_card_top + 4 * row_h + 38;
    if reg_dot_y >= vp.top + 4 && reg_dot_y < vp.bottom - 4 {
        theme::draw_status_dot(
            canvas,
            card_left + 21,
            reg_dot_y,
            3,
            if vm.default_app_registered {
                theme::STATUS_GREEN
            } else {
                theme::TEXT_MUTED
            },
        );
    }
}

fn render_hit_controls_pixels(
    canvas: &mut SurfaceCanvas<'_>,
    vm: &ViewModel<'_>,
    hits: &[UiHitItem],
) {
    for (idx, item) in hits.iter().enumerate() {
        let hovered = !item.disabled && vm.hovered_hit == Some(idx);
        match &item.style {
            HitStyle::NavItem {
                icon,
                active,
                badge,
                collapsed,
                ..
            } => {
                theme::draw_nav_item_bg(canvas, item.rect, *active, hovered);
                let icon_col = if *active || hovered {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_SECONDARY
                };
                let icx = if *collapsed {
                    (item.rect.left + item.rect.right) / 2
                } else {
                    item.rect.left + 16
                };
                let icy = (item.rect.top + item.rect.bottom) / 2;
                theme::draw_icon(canvas, *icon, icx, icy, icon_col);

                if let Some(b) = badge
                    && !*collapsed
                {
                    let bw = ((b.len() as i32) * 7 + 12).max(22);
                    let badge_rc = RectI {
                        left: item.rect.right - bw - 6,
                        top: item.rect.top + 6,
                        right: item.rect.right - 6,
                        bottom: item.rect.bottom - 6,
                    };
                    theme::draw_panel(
                        canvas,
                        badge_rc,
                        6,
                        theme::BG_ELEVATED,
                        theme::BORDER_STRONG,
                    );
                }
            }
            HitStyle::OutlinedBtn {
                icon,
                active,
                emphasized,
                danger,
            } => {
                if *danger && hovered && !item.disabled {
                    theme::draw_panel(canvas, item.rect, 6, Color::rgb(46, 22, 26), theme::DANGER);
                } else if *emphasized && !item.disabled {
                    let bg = if hovered {
                        theme::BG_ACTIVE
                    } else {
                        theme::BG_ELEVATED
                    };
                    let border = if *active {
                        theme::ACCENT_FOCUS
                    } else {
                        theme::BORDER_STRONG
                    };
                    theme::draw_panel(canvas, item.rect, 6, bg, border);
                } else {
                    theme::draw_outlined_button(canvas, item.rect, hovered, *active, item.disabled);
                }

                if let Some(ic) = icon {
                    let icon_col = if item.disabled {
                        theme::TEXT_MUTED
                    } else if *active || hovered {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    };
                    let icx = item.rect.left + 14;
                    let icy = (item.rect.top + item.rect.bottom) / 2;
                    theme::draw_icon(canvas, *ic, icx, icy, icon_col);
                }
            }
            HitStyle::ToolPill { active } => {
                if *active && !item.disabled {
                    theme::draw_panel(canvas, item.rect, 6, theme::BG_ACTIVE, theme::BORDER_STRONG);
                } else if hovered {
                    theme::draw_panel(canvas, item.rect, 6, theme::BG_HOVER, theme::BORDER_SUBTLE);
                } else {
                    theme::draw_panel(
                        canvas,
                        item.rect,
                        6,
                        theme::BG_SURFACE,
                        theme::BORDER_SUBTLE,
                    );
                }
            }
            HitStyle::Swatch { color, active } => {
                let outer = item.rect;
                let border = if *active {
                    Some(theme::TEXT_PRIMARY)
                } else if hovered {
                    Some(theme::TEXT_SECONDARY)
                } else {
                    Some(theme::BORDER_STRONG)
                };
                if *active {
                    fill_rounded_rect_canvas(canvas, outer, 11.0, theme::BG_SIDEBAR, border);
                    let inner = RectI {
                        left: outer.left + 3,
                        top: outer.top + 3,
                        right: outer.right - 3,
                        bottom: outer.bottom - 3,
                    };
                    fill_rounded_rect_canvas(canvas, inner, 8.0, *color, None);
                } else {
                    let inner = RectI {
                        left: outer.left + 2,
                        top: outer.top + 2,
                        right: outer.right - 2,
                        bottom: outer.bottom - 2,
                    };
                    fill_rounded_rect_canvas(canvas, inner, 9.0, *color, border);
                }
            }
            HitStyle::TogglePill { on } => {
                theme::draw_toggle_pill(canvas, item.rect, *on, hovered);
            }
            HitStyle::SearchInput { focused, .. } => {
                let border = if *focused {
                    theme::ACCENT_FOCUS
                } else if hovered {
                    theme::TEXT_MUTED
                } else {
                    theme::BORDER_STRONG
                };
                theme::draw_panel(canvas, item.rect, 6, theme::BG_SURFACE, border);
                theme::draw_icon(
                    canvas,
                    IconKind::Search,
                    item.rect.left + 14,
                    (item.rect.top + item.rect.bottom) / 2,
                    if *focused {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_MUTED
                    },
                );
            }
            HitStyle::ClearSearchX => {
                if hovered {
                    fill_rounded_rect_canvas(canvas, item.rect, 4.0, theme::BG_HOVER, None);
                }
            }
            HitStyle::IconOnlyBtn { icon } => {
                if hovered && !item.disabled {
                    theme::draw_panel(canvas, item.rect, 6, theme::BG_HOVER, theme::BORDER_SUBTLE);
                }
                let col = if item.disabled {
                    theme::TEXT_MUTED
                } else if hovered {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_SECONDARY
                };
                theme::draw_icon(
                    canvas,
                    *icon,
                    (item.rect.left + item.rect.right) / 2,
                    (item.rect.top + item.rect.bottom) / 2,
                    col,
                );
            }
            HitStyle::RecentRow => {}
        }
    }
}

fn render_sidebar_text(surface: &FrameSurface, vm: &ViewModel<'_>, sidebar_w: i32, expanded: bool) {
    if !expanded {
        return;
    }

    // Brand name
    surface.draw_text(
        "SnipRS",
        RectI {
            left: 40,
            top: 0,
            right: sidebar_w - 42,
            bottom: HEADER_H,
        },
        theme::TEXT_PRIMARY,
        FontKind::Bold,
        TextAlign::Left,
    );

    // Section labels
    surface.draw_text(
        "Navigation",
        RectI {
            left: 16,
            top: HEADER_H + 6,
            right: sidebar_w - 12,
            bottom: HEADER_H + 24,
        },
        theme::TEXT_MUTED,
        FontKind::Small,
        TextAlign::Left,
    );

    let qc_label_top = HEADER_H + 26 + 3 * 34 + 8;
    surface.draw_text(
        "Quick Capture",
        RectI {
            left: 16,
            top: qc_label_top,
            right: sidebar_w - 12,
            bottom: qc_label_top + 18,
        },
        theme::TEXT_MUTED,
        FontKind::Small,
        TextAlign::Left,
    );

    // Bottom Save Folder card text
    let footer_top = (vm.win_h - 44).max(HEADER_H + 1);
    let card_h = 88;
    let card_top = footer_top - card_h - 10;
    let min_card_top = HEADER_H + 26 + 3 * 34 + 30 + 5 * 32 + 6;
    if card_top >= min_card_top {
        surface.draw_text(
            "Save Folder",
            RectI {
                left: 38,
                top: card_top + 8,
                right: sidebar_w - 64,
                bottom: card_top + 28,
            },
            theme::TEXT_PRIMARY,
            FontKind::Bold,
            TextAlign::Left,
        );
        let count = vm.recent_snips.len();
        let count_lbl = if count == 1 {
            "1 file".to_owned()
        } else {
            format!("{count} files")
        };
        surface.draw_text(
            &count_lbl,
            RectI {
                left: sidebar_w - 72,
                top: card_top + 8,
                right: sidebar_w - 18,
                bottom: card_top + 28,
            },
            theme::TEXT_MUTED,
            FontKind::Small,
            TextAlign::Right,
        );
        let truncated = truncate_path_tail(&vm.config.save_dir, 26);
        surface.draw_text(
            &truncated,
            RectI {
                left: 18,
                top: card_top + 30,
                right: sidebar_w - 18,
                bottom: card_top + 48,
            },
            theme::TEXT_SECONDARY,
            FontKind::Small,
            TextAlign::Left,
        );
    }

    // Footer text
    surface.draw_text(
        "Tray Active",
        RectI {
            left: 32,
            top: footer_top + 6,
            right: sidebar_w - 60,
            bottom: footer_top + 24,
        },
        theme::TEXT_PRIMARY,
        FontKind::Small,
        TextAlign::Left,
    );
    surface.draw_text(
        "PrtSc • Win+PrtSc",
        RectI {
            left: 32,
            top: footer_top + 22,
            right: sidebar_w - 60,
            bottom: footer_top + 38,
        },
        theme::TEXT_MUTED,
        FontKind::Small,
        TextAlign::Left,
    );
}

fn render_editor_text(surface: &FrameSurface, vm: &ViewModel<'_>, sidebar_w: i32) {
    let right_reserve = if vm.open_pin_count > 0 { 488 } else { 468 };
    let header_text_right = (vm.win_w - right_reserve).max(sidebar_w + 110);
    surface.draw_text(
        "Editor",
        RectI {
            left: sidebar_w + 16,
            top: 4,
            right: header_text_right,
            bottom: 24,
        },
        theme::TEXT_PRIMARY,
        FontKind::Bold,
        TextAlign::Left,
    );
    let subtitle = if let Some((iw, ih)) = vm.base_dims {
        format!("{iw} × {ih} • {}%", (vm.zoom * 100.0).round() as i32)
    } else {
        "Ready — press PrtSc or pick a capture mode".to_owned()
    };
    surface.draw_text(
        &subtitle,
        RectI {
            left: sidebar_w + 16,
            top: 23,
            right: header_text_right,
            bottom: 42,
        },
        theme::TEXT_MUTED,
        FontKind::Small,
        TextAlign::Left,
    );

    // Row 2 size readout (`<size>px`)
    let row2_top = HEADER_H + TOOL_ROW1_H;
    let size_left = sidebar_w + 14 + 8 * 26 + 16 + 24;
    let size_lbl = format!("{}px", vm.stroke_width.round() as i32);
    surface.draw_text(
        &size_lbl,
        RectI {
            left: size_left,
            top: row2_top + 6,
            right: size_left + 42,
            bottom: row2_top + 30,
        },
        if vm.base_dims.is_some() {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_MUTED
        },
        FontKind::Small,
        TextAlign::Center,
    );

    // Contextual hint text on Row 2 (Step counter or Text editing hint)
    let ctx_left = size_left + 42 + 24 + 18 + 38 + 4 + 46 + 14;
    if vm.active_text.is_some() && ctx_left + 80 < vm.win_w - 14 {
        surface.draw_text(
            "Enter: commit • Shift+Enter: newline • Esc: cancel",
            RectI {
                left: ctx_left,
                top: row2_top + 6,
                right: vm.win_w - 14,
                bottom: row2_top + 30,
            },
            theme::TEXT_SECONDARY,
            FontKind::Small,
            TextAlign::Left,
        );
    } else if vm.base_dims.is_some() && vm.tool == ToolKind::Step {
        let next_left = ctx_left + 80;
        if next_left + 50 < vm.win_w - 14 {
            let next_lbl = format!("Next: #{}", vm.next_step_number);
            surface.draw_text(
                &next_lbl,
                RectI {
                    left: next_left,
                    top: row2_top + 6,
                    right: vm.win_w - 14,
                    bottom: row2_top + 30,
                },
                theme::TEXT_MUTED,
                FontKind::Small,
                TextAlign::Left,
            );
        }
    }

    // Empty state text when no image loaded
    if vm.base_dims.is_none() {
        let vp = editor_viewport_rect(vm.win_w, vm.win_h, sidebar_w);
        let cw = 480.min(vp.width() - 32).max(260);
        let ch = 196;
        let card = RectI {
            left: vp.left + (vp.width() - cw) / 2,
            top: vp.top + (vp.height() - ch) / 2,
            right: vp.left + (vp.width() + cw) / 2,
            bottom: vp.top + (vp.height() + ch) / 2,
        };
        surface.draw_text(
            "Press PrtSc to capture",
            RectI {
                left: card.left + 16,
                top: card.top + 74,
                right: card.right - 16,
                bottom: card.top + 104,
            },
            theme::TEXT_PRIMARY,
            FontKind::LargeBold,
            TextAlign::Center,
        );
        surface.draw_text(
            "Pick a mode from Quick Capture or open an existing screenshot",
            RectI {
                left: card.left + 16,
                top: card.top + 108,
                right: card.right - 16,
                bottom: card.top + 130,
            },
            theme::TEXT_SECONDARY,
            FontKind::Small,
            TextAlign::Center,
        );

        let pill_w = ((cw - 32 - 24) / 4).clamp(64, 108);
        let total_w = pill_w * 4 + 24;
        let mut px = card.left + (cw - total_w) / 2;
        let py = card.bottom - 52;
        for label in ["PrtSc", "Win+PrtSc", "Ctrl+Shift+S", "Ctrl+O"] {
            surface.draw_text(
                label,
                RectI {
                    left: px + 4,
                    top: py,
                    right: px + pill_w - 4,
                    bottom: py + 30,
                },
                theme::TEXT_PRIMARY,
                FontKind::Small,
                TextAlign::Center,
            );
            px += pill_w + 8;
        }
    }
}

fn render_recent_text(surface: &FrameSurface, vm: &ViewModel<'_>, sidebar_w: i32) {
    let (search_left, _) = recent_search_bounds(vm.win_w, sidebar_w);
    let title_right = (search_left - 12).max(sidebar_w + 110);
    surface.draw_text(
        "Recent Snips",
        RectI {
            left: sidebar_w + 16,
            top: 4,
            right: title_right,
            bottom: 24,
        },
        theme::TEXT_PRIMARY,
        FontKind::Bold,
        TextAlign::Left,
    );
    let sub = vm.config.save_dir.to_string_lossy();
    surface.draw_text(
        &sub,
        RectI {
            left: sidebar_w + 16,
            top: 23,
            right: title_right,
            bottom: 42,
        },
        theme::TEXT_MUTED,
        FontKind::Small,
        TextAlign::Left,
    );

    // Table column headers
    let col_top = HEADER_H;
    let col_bot = HEADER_H + RECENT_COL_HEADER_H;
    let actions_left = vm.win_w - 208;
    let mod_left = (actions_left - 134).max(sidebar_w + 260);
    let size_left = (mod_left - 74).max(sidebar_w + 190);

    surface.draw_text(
        "NAME",
        RectI {
            left: sidebar_w + 16,
            top: col_top,
            right: size_left - 8,
            bottom: col_bot,
        },
        theme::TEXT_MUTED,
        FontKind::Small,
        TextAlign::Left,
    );
    surface.draw_text(
        "SIZE",
        RectI {
            left: size_left,
            top: col_top,
            right: mod_left - 8,
            bottom: col_bot,
        },
        theme::TEXT_MUTED,
        FontKind::Small,
        TextAlign::Left,
    );
    surface.draw_text(
        "MODIFIED",
        RectI {
            left: mod_left,
            top: col_top,
            right: actions_left - 8,
            bottom: col_bot,
        },
        theme::TEXT_MUTED,
        FontKind::Small,
        TextAlign::Left,
    );
    surface.draw_text(
        "ACTIONS",
        RectI {
            left: actions_left,
            top: col_top,
            right: vm.win_w - 16,
            bottom: col_bot,
        },
        theme::TEXT_MUTED,
        FontKind::Small,
        TextAlign::Right,
    );

    let list_vp = recent_list_viewport_rect(vm.win_w, vm.win_h, sidebar_w);
    let filtered = vm.recent_ocr.indices(vm.recent_snips, vm.recent_search);

    if filtered.is_empty() {
        let cw = 360.min(list_vp.width() - 32).max(200);
        let ch = 128;
        let card = RectI {
            left: list_vp.left + (list_vp.width() - cw) / 2,
            top: list_vp.top + (list_vp.height() - ch) / 2,
            right: list_vp.left + (list_vp.width() + cw) / 2,
            bottom: list_vp.top + (list_vp.height() + ch) / 2,
        };
        let (empty_title, empty_sub) = if vm.recent_snips.is_empty() {
            (
                "No screenshots yet",
                "Press PrtSc or change your save folder",
            )
        } else if vm.recent_ocr.searching() {
            (
                "Searching screenshots...",
                "Windows OCR runs locally on this PC",
            )
        } else if vm.recent_ocr.all_failed() {
            (
                "OCR could not read these snips",
                "Check your files and Windows OCR language pack",
            )
        } else if vm.recent_ocr.enabled() {
            (
                "No matching text",
                "Try different words or switch to filenames",
            )
        } else {
            (
                "No matching screenshots",
                "Try a different filename or press Esc to clear",
            )
        };
        surface.draw_text(
            empty_title,
            RectI {
                left: card.left + 16,
                top: card.top + 54,
                right: card.right - 16,
                bottom: card.top + 78,
            },
            theme::TEXT_PRIMARY,
            FontKind::Bold,
            TextAlign::Center,
        );
        surface.draw_text(
            empty_sub,
            RectI {
                left: card.left + 16,
                top: card.top + 80,
                right: card.right - 16,
                bottom: card.top + 104,
            },
            theme::TEXT_MUTED,
            FontKind::Small,
            TextAlign::Center,
        );
        return;
    }

    let total_h = (filtered.len() as i32).saturating_mul(RECENT_ROW_H);
    let max_scroll = (total_h - list_vp.height()).max(0);
    let scroll_y = vm.recent_scroll_y.clamp(0, max_scroll);

    for (vis_idx, &snip_idx) in filtered.iter().enumerate() {
        let row_top = list_vp.top + (vis_idx as i32) * RECENT_ROW_H - scroll_y;
        let row_bottom = row_top + RECENT_ROW_H;
        // Skip rows whose centered text band would clip against header/status
        if row_top + 12 < list_vp.top || row_bottom - 12 > list_vp.bottom {
            continue;
        }
        let Some(snip) = vm.recent_snips.get(snip_idx) else {
            continue;
        };
        surface.draw_text(
            &snip.file_name,
            RectI {
                left: list_vp.left + 56,
                top: row_top,
                right: size_left - 10,
                bottom: row_bottom,
            },
            theme::TEXT_PRIMARY,
            FontKind::Normal,
            TextAlign::Left,
        );
        let size_str = theme::format_file_size(snip.size_bytes);
        surface.draw_text(
            &size_str,
            RectI {
                left: size_left,
                top: row_top,
                right: mod_left - 8,
                bottom: row_bottom,
            },
            theme::TEXT_SECONDARY,
            FontKind::Small,
            TextAlign::Left,
        );
        surface.draw_text(
            &snip.modified_label,
            RectI {
                left: mod_left,
                top: row_top,
                right: actions_left - 8,
                bottom: row_bottom,
            },
            theme::TEXT_MUTED,
            FontKind::Small,
            TextAlign::Left,
        );
    }
}

fn render_settings_text(surface: &FrameSurface, vm: &ViewModel<'_>, sidebar_w: i32) {
    surface.draw_text(
        "Settings",
        RectI {
            left: sidebar_w + 16,
            top: 4,
            right: vm.win_w - 16,
            bottom: 24,
        },
        theme::TEXT_PRIMARY,
        FontKind::Bold,
        TextAlign::Left,
    );
    surface.draw_text(
        "Configure save location, shortcuts, and Windows integration",
        RectI {
            left: sidebar_w + 16,
            top: 23,
            right: vm.win_w - 16,
            bottom: 42,
        },
        theme::TEXT_MUTED,
        FontKind::Small,
        TextAlign::Left,
    );

    let vp = settings_viewport_rect(vm.win_w, vm.win_h, sidebar_w);
    let pad_x = 24;
    let card_w = (vp.width() - pad_x * 2).clamp(320, 780);
    let card_left = vp.left + pad_x;
    let card_right = card_left + card_w;

    let content_total_h = 548;
    let max_scroll = (content_total_h - vp.height()).max(0);
    let scroll_y = vm.settings_scroll_y.clamp(0, max_scroll);

    let draw_clipped = |text: &str, rect: RectI, col: Color, font: FontKind| {
        if rect.top >= vp.top && rect.bottom <= vp.bottom {
            surface.draw_text(text, rect, col, font, TextAlign::Left);
        }
    };

    // Section 1: Save Location
    let sec1_title_y = vp.top + 16 - scroll_y;
    draw_clipped(
        "Save Location",
        RectI {
            left: card_left,
            top: sec1_title_y,
            right: card_right,
            bottom: sec1_title_y + 24,
        },
        theme::TEXT_PRIMARY,
        FontKind::Bold,
    );

    let sec1_card_top = vp.top + 52 - scroll_y;
    draw_clipped(
        "Screenshots folder",
        RectI {
            left: card_left + 16,
            top: sec1_card_top + 14,
            right: card_right - 16,
            bottom: sec1_card_top + 34,
        },
        theme::TEXT_SECONDARY,
        FontKind::Small,
    );
    let dir_str = vm.config.save_dir.to_string_lossy();
    draw_clipped(
        &dir_str,
        RectI {
            left: card_left + 26,
            top: sec1_card_top + 40,
            right: card_right - 26,
            bottom: sec1_card_top + 74,
        },
        theme::TEXT_PRIMARY,
        FontKind::Normal,
    );

    // Section 2: Capture & Behavior
    let sec2_title_y = sec1_card_top + 132 + 16;
    draw_clipped(
        "Capture & Behavior",
        RectI {
            left: card_left,
            top: sec2_title_y,
            right: card_right,
            bottom: sec2_title_y + 24,
        },
        theme::TEXT_PRIMARY,
        FontKind::Bold,
    );

    let sec2_card_top = sec1_card_top + 132 + 46;
    let row_h = 56;
    let rows: [(&str, &str, i32); 5] = [
        (
            "Auto-save captures",
            "Automatically save every capture into the folder above",
            74,
        ),
        (
            "Quiet keyboard shortcuts",
            "Save & copy silently without popping up the Editor window",
            74,
        ),
        (
            "Capture delay",
            "Countdown seconds before freezing the screen",
            204,
        ),
        (
            "Start silently at Windows login",
            "Launch in System Tray automatically at login (HKCU Run)",
            74,
        ),
        (
            "Windows Default Apps",
            if vm.default_app_registered {
                "Registered for ms-screenclip, .png, .jpg, .bmp"
            } else {
                "Not registered yet — click to register & open Settings"
            },
            204,
        ),
    ];

    for (idx, (title, desc, right_reserve)) in rows.into_iter().enumerate() {
        let rtop = sec2_card_top + (idx as i32) * row_h;
        draw_clipped(
            title,
            RectI {
                left: card_left + 16,
                top: rtop + 8,
                right: card_right - right_reserve,
                bottom: rtop + 28,
            },
            theme::TEXT_PRIMARY,
            FontKind::Bold,
        );
        let desc_left = if idx == 4 {
            card_left + 32
        } else {
            card_left + 16
        };
        draw_clipped(
            desc,
            RectI {
                left: desc_left,
                top: rtop + 28,
                right: card_right - right_reserve,
                bottom: rtop + 48,
            },
            theme::TEXT_MUTED,
            FontKind::Small,
        );
    }
}

fn render_hit_controls_text(surface: &FrameSurface, vm: &ViewModel<'_>, hits: &[UiHitItem]) {
    for (idx, item) in hits.iter().enumerate() {
        let hovered = !item.disabled && vm.hovered_hit == Some(idx);
        match &item.style {
            HitStyle::NavItem {
                active,
                badge,
                shortcut,
                collapsed,
                ..
            } => {
                if *collapsed {
                    continue;
                }
                let text_col = if *active || hovered {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_SECONDARY
                };
                let right_pad = if badge.is_some() {
                    38
                } else if shortcut.is_some() {
                    44
                } else {
                    10
                };
                surface.draw_text(
                    &item.label,
                    RectI {
                        left: item.rect.left + 32,
                        top: item.rect.top,
                        right: item.rect.right - right_pad,
                        bottom: item.rect.bottom,
                    },
                    text_col,
                    if *active {
                        FontKind::Bold
                    } else {
                        FontKind::Normal
                    },
                    TextAlign::Left,
                );
                if let Some(b) = badge {
                    let bw = ((b.len() as i32) * 7 + 12).max(22);
                    surface.draw_text(
                        b,
                        RectI {
                            left: item.rect.right - bw - 6,
                            top: item.rect.top + 6,
                            right: item.rect.right - 6,
                            bottom: item.rect.bottom - 6,
                        },
                        theme::TEXT_SECONDARY,
                        FontKind::Small,
                        TextAlign::Center,
                    );
                } else if let Some(sc) = shortcut {
                    surface.draw_text(
                        sc,
                        RectI {
                            left: item.rect.right - 44,
                            top: item.rect.top,
                            right: item.rect.right - 8,
                            bottom: item.rect.bottom,
                        },
                        theme::TEXT_MUTED,
                        FontKind::Small,
                        TextAlign::Right,
                    );
                }
            }
            HitStyle::OutlinedBtn {
                icon,
                active,
                emphasized,
                danger,
            } => {
                if item.label.is_empty() {
                    continue;
                }
                let fg = if item.disabled {
                    theme::TEXT_MUTED
                } else if *danger && hovered {
                    theme::DANGER
                } else if *active || *emphasized || hovered {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_SECONDARY
                };
                let text_rc = if icon.is_some() {
                    RectI {
                        left: item.rect.left + 24,
                        top: item.rect.top,
                        right: item.rect.right - 6,
                        bottom: item.rect.bottom,
                    }
                } else {
                    item.rect
                };
                surface.draw_text(
                    &item.label,
                    text_rc,
                    fg,
                    if *active || *emphasized {
                        FontKind::Bold
                    } else {
                        FontKind::Small
                    },
                    if icon.is_some() {
                        TextAlign::Left
                    } else {
                        TextAlign::Center
                    },
                );
            }
            HitStyle::ToolPill { active } => {
                let fg = if item.disabled {
                    theme::TEXT_MUTED
                } else if *active || hovered {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_SECONDARY
                };
                surface.draw_text(
                    &item.label,
                    item.rect,
                    fg,
                    if *active {
                        FontKind::Bold
                    } else {
                        FontKind::Small
                    },
                    TextAlign::Center,
                );
            }
            HitStyle::SearchInput { focused, has_text } => {
                let text_rc = RectI {
                    left: item.rect.left + 26,
                    top: item.rect.top,
                    right: item.rect.right - if *has_text { 26 } else { 8 },
                    bottom: item.rect.bottom,
                };
                if *has_text {
                    let display = if *focused {
                        format!("{}|", item.label)
                    } else {
                        item.label.to_string()
                    };
                    surface.draw_text(
                        &display,
                        text_rc,
                        theme::TEXT_PRIMARY,
                        FontKind::Small,
                        TextAlign::Left,
                    );
                } else {
                    let ph = match (vm.recent_ocr.enabled(), *focused) {
                        (true, true) => "| Search text...",
                        (true, false) => "Search text...",
                        (false, true) => "| Search filename...",
                        (false, false) => "Search filename...",
                    };
                    surface.draw_text(
                        ph,
                        text_rc,
                        theme::TEXT_MUTED,
                        FontKind::Small,
                        TextAlign::Left,
                    );
                }
            }
            HitStyle::ClearSearchX => {
                surface.draw_text(
                    &item.label,
                    item.rect,
                    if hovered {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_MUTED
                    },
                    FontKind::Bold,
                    TextAlign::Center,
                );
            }
            HitStyle::Swatch { .. }
            | HitStyle::TogglePill { .. }
            | HitStyle::RecentRow
            | HitStyle::IconOnlyBtn { .. } => {}
        }
    }
}

fn render_status_strip_text(surface: &FrameSurface, vm: &ViewModel<'_>, sidebar_w: i32) {
    let status_top = (vm.win_h - STATUS_H).max(0);
    let right_hint = match vm.active_page {
        ActivePage::Editor => {
            if let Some((iw, ih)) = vm.base_dims {
                let pin_suffix = if vm.open_pin_count > 0 {
                    format!("  •  {} pinned", vm.open_pin_count)
                } else {
                    String::new()
                };
                format!(
                    "{iw} × {ih}  •  {}%  •  {:?}{pin_suffix}",
                    (vm.zoom * 100.0).round() as i32,
                    vm.tool
                )
            } else {
                "Ctrl+N: New  •  Ctrl+O: Open  •  Ctrl+P: Pin".to_owned()
            }
        }
        ActivePage::Recent if vm.recent_ocr.enabled() => vm.recent_ocr.status(),
        ActivePage::Recent => format!(
            "{} snips · Ctrl+F: Find · Ctrl+Shift+F: OCR",
            vm.recent_snips.len()
        ),
        ActivePage::Settings => "Changes save automatically".to_owned(),
    };
    let rw = surface.measure_text_width(&right_hint, FontKind::Small) + 20;
    surface.draw_text(
        vm.status_text,
        RectI {
            left: sidebar_w + 24,
            top: status_top,
            right: (vm.win_w - rw - 12).max(sidebar_w + 48),
            bottom: vm.win_h,
        },
        theme::TEXT_SECONDARY,
        FontKind::Small,
        TextAlign::Left,
    );
    surface.draw_text(
        &right_hint,
        RectI {
            left: (vm.win_w - rw - 8).max(sidebar_w + 48),
            top: status_top,
            right: vm.win_w - 14,
            bottom: vm.win_h,
        },
        theme::TEXT_MUTED,
        FontKind::Small,
        TextAlign::Right,
    );
}
