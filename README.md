<div align="center">

# SnipRS

**Ultra-lightweight, 100% native Rust replacement for Windows 11 Snipping Tool.**  
*Capture, annotate, and search screenshots locally. No WebView2, XAML, WinUI, or .NET required.*

[![Latest Release](https://img.shields.io/github/v/release/Luther-666/SnipRS?style=flat-square&color=22C55E&label=Release)](https://github.com/Luther-666/SnipRS/releases/latest)
[![Build Status](https://img.shields.io/github/actions/workflow/status/Luther-666/SnipRS/release.yml?style=flat-square&label=Windows%20CI)](https://github.com/Luther-666/SnipRS/actions/workflows/release.yml)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20x64-18181C?style=flat-square&logo=windows)](https://github.com/Luther-666/SnipRS/releases/latest)
[![Rust](https://img.shields.io/badge/Built%20with-Native%20Rust%20%2B%20Win32-18181C?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/github/license/Luther-666/SnipRS?style=flat-square&color=3B82F6)](LICENSE)

[Download Latest Release](https://github.com/Luther-666/SnipRS/releases/latest) · [What's new in v0.3.0](https://github.com/Luther-666/SnipRS/blob/v0.3.0/CHANGELOG.md) · [Screenshots](#screenshots) · [Benchmarks](#measured-footprint-vs-windows-11-snipping-tool) · [Features](#features) · [Shortcuts](#keyboard-shortcuts) · [Build from Source](#build-from-source)

<br />

<img src="docs/assets/editor-preview.png" alt="SnipRS screenshot editor in dark mode" width="100%" />

</div>

---

## Why SnipRS?

Windows 11's built-in Snipping Tool (`Microsoft.ScreenSketch`) ships **585+ MB** of XAML Islands, WinUI, ONNX/OneOCR models, and 150+ DLLs, idling at **160–183 MB RAM**.

**SnipRS** is a clean-room native Rust rewrite built directly on pure Win32 (`HWND` + zero-copy GDI DIBSection + custom antialiased Rust 2D rasterizer), a 3-tier capture pipeline (`GDI BitBlt` → `Windows.Graphics.Capture` → `DXGI Desktop Duplication`), and lazy-loaded Windows OS OCR (`Windows.Media.Ocr`). Built to stay snappy even on low-spec laptops.

### Measured Footprint vs. Windows 11 Snipping Tool (`11.2609.15.0`)

These measurements predate v0.3.0. Binary size and memory use may differ in this release.

| Metric | Microsoft Snipping Tool (Idle) | SnipRS (`--tray` Idle) | Savings |
| --- | ---: | ---: | ---: |
| **Disk Size** | 585.85 MB (325+ files) | **0.85 MB (847 KB, 1 file)** | **-99.85%** |
| **Private Memory** | 182.91 MB | **~2.3 MB** | **-98.7%** |
| **Working Set RAM** | 160.09 MB | **~11.7 MB** | **-92.7%** |
| **Threads** | 42 | **5** | **-88.1%** |
| **Handles** | 966 | **154** | **-84.1%** |
| **Loaded DLLs** | 154 | **41** | **-73.4%** |
| **1080p Drag Frame Time** | — | **0.14 ms/frame** (125 Hz) | Sub-millisecond |

---

## Screenshots

<table>
  <tr>
    <td width="63%" valign="top">
      <img src="docs/assets/settings-preview.png" alt="SnipRS Settings & Custom Save Folder" width="100%" />
      <p align="center"><sub><b>Settings & Custom Save Folder</b> — Configure auto-save directory, quiet shortcuts, login autostart, and Windows Default Apps directly in-app.</sub></p>
    </td>
    <td width="37%" valign="top">
      <img src="docs/assets/installer-preview.png" alt="SnipRS Native Rust Setup Installer" width="100%" />
      <p align="center"><sub><b>Native Rust Installer</b> — Per-user install (no admin UAC prompt), Start Menu/Desktop shortcuts, and clean Apps & Features uninstaller.</sub></p>
    </td>
  </tr>
</table>

---

## Features

### 1. Five Instant Capture Modes
- **Rect (`PrtSc`)**: Frozen multi-monitor virtual desktop overlay with bright cutout, live `W × H px` badge, crosshair guides, and an 8× zoomed pixel loupe.
- **Window**: Hover any visible window to snap onto exact `DWMWA_EXTENDED_FRAME_BOUNDS` without invisible shadow borders.
- **Freeform (Lasso)**: Draw any polygon — outside pixels become transparent (preserved in PNG files and PNG clipboard).
- **Fullscreen (`Win+PrtSc`)**: Save and copy the virtual desktop in the background. If a fallback captures only part of the desktop, SnipRS no longer treats it as a full capture.
- **Color Picker**: 8× zoomed pixel magnifier with live `#RRGGBB` / `rgb(...)` / `hsl(...)` (`Space` or right-click cycles format; left-click copies).
- **Delay Timer**: `0s` / `3s` / `5s` / `10s`.

### 2. Full Non-Destructive Annotation Studio
- **Drawing & Shapes**: Antialiased **Pen**, non-compounding translucent **Highlighter**, **Arrow**, **Rectangle**, **Oval**, and **Line**.
- **Privacy Sensors**: Smooth 3-pass Gaussian-like **Blur** sensor and classic **Mosaic / Pixelate** redaction.
- **Text & Step Badges (`1, 2, 3`)**: Inline Unicode canvas **Text** editor (`Shift+Enter` multiline, `Ctrl+V` paste) and auto-incrementing **Step Number** badges (synced automatically with Undo/Redo).
- **Crop & Navigation**: Undo a crop with `Ctrl+Z` and redo it with `Ctrl+Y`, just like an annotation. **Zoom** (`Mouse Wheel`, `Ctrl+0` Fit, `Ctrl+1` 100%), and **Pan** (`Middle-Drag` or `Space+Drag`).

### 3. Pin to Screen (`Ctrl+P`) — *Snipaste-style*
- Pin any screenshot (with annotations) as an **Always-on-Top** borderless floating window — open as many pins as you need.
- **Left-drag** to move, **Mouse Wheel** to zoom (`25%–400%`), **Shift + Wheel** to adjust opacity (`30%–100%`), **Double-click** to reset `100%`, **`Ctrl+C`** to copy, **Right-click or `Esc`** to close.
- Open pins **automatically hide** during new screenshots and reappear silently afterward so references never photobomb captures.

### 4. Dark Multi-Page Workspace, Custom Save Folder & Native JPEG
- **Recent Snips**: Search by filename, then open, copy, or pin a result. To find words inside screenshots, turn on OCR search. It uses Windows OCR locally and keeps recognized text in memory only. Filename search works without OCR.
- Pick any **Custom Save Folder** from **Settings**, the sidebar **Save Folder** card, or **System Tray → Change Save Folder...** (persisted in `%APPDATA%\SnipRS\config.ini`).
- Native Windows OS **JPEG / PNG / BMP** decoding (zero extra crates, 0 MB cold-tray RAM).
- **Zero-Bloat OCR (`Ctrl+Shift+T`)**: Lazy-calls Windows' built-in `Windows.Media.Ocr.OcrEngine` on demand.
- **Dual Clipboard (`Ctrl+C`)**: Copies both `CF_DIB` (universal compatibility) and registered `"PNG"` (preserves alpha transparency).

### 5. Always-Ready Background Tray & Close-to-Tray
- Closing the window (`X`) **hides cleanly to the System Tray** — `PrtSc`, `Win+PrtSc`, and `Ctrl+Shift+S` stay active 24/7.
- Left-click the Tray icon to restore SnipRS; right-click → **Exit** to quit completely.
- **Auto-save**: Rapid captures can share a timestamp. SnipRS creates a new file for each auto-save instead of overwriting an existing screenshot.
- **Quiet Keyboard Shortcuts** (default on): global shortcuts save & copy silently without popping open the Editor (click the tray notification balloon anytime to annotate).
- Strict single-instance IPC: opening images or clicking shortcuts reuses the running instance cleanly with zero duplicate tray icons.

---

## Installation

### Option 1: Windows Installer *(Recommended)*
1. Download **`SnipRS-Setup-vX.Y.Z-x64.exe`** from the [**Latest Release**](https://github.com/Luther-666/SnipRS/releases/latest).
2. Run it — installs per-user into `%LOCALAPPDATA%\Programs\SnipRS` (**no admin rights / UAC prompt required**).
3. Built-in options for Start Menu shortcut, Desktop shortcut, Windows Login Autostart (`--tray`), and Windows Default Apps registration (`ms-screenclip:`, `.png`, `.jpg`, `.jpeg`, `.bmp`).
4. Uninstall anytime from **Windows Settings → Apps → Installed apps → SnipRS → Uninstall** (your saved screenshots are never deleted).

Silent unattended install/uninstall:
```powershell
.\SnipRS-Setup-v0.3.0-x64.exe --silent
.\SnipRS-Setup-v0.3.0-x64.exe --uninstall --silent
```

### Option 2: Portable Single Executable
Download **`SnipRS-Portable-vX.Y.Z-x64.zip`** from [**Releases**](https://github.com/Luther-666/SnipRS/releases/latest), extract `sniprs.exe` anywhere, and run it — zero runtime dependencies.

---

## Keyboard Shortcuts

| Scope | Shortcut | Action |
| --- | --- | --- |
| **Global** | `PrtSc` | Instant **Rect Snip** overlay (quiet auto-save + clipboard) |
| **Global** | `Win+PrtSc` | Instant **Fullscreen** save + copy to clipboard |
| **Global** | `Ctrl+Shift+S` | Snip overlay (last selected mode) |
| **Editor** | `Ctrl+N` / `Ctrl+O` | New Snip / Open `.png`, `.jpg`, `.jpeg`, `.bmp` |
| **Editor** | `Ctrl+P` | **Pin to Screen** (Always-on-Top floating window) |
| **Editor** | `Ctrl+C` / `Ctrl+S` | Copy (`CF_DIB` + `PNG`) / Save As |
| **Editor** | `Ctrl+Z` / `Ctrl+Y` | Undo / redo annotations and crops |
| **Editor** | `Ctrl+Shift+T` | **OCR Copy Text** (built-in Windows OS OCR) |
| **Editor** | `Ctrl+0` / `Ctrl+1` | Zoom Fit / `100%` |
| **Tools** | `1`–`7` | `Pen`, `HiLite`, `Arrow`, `Rect`, `Oval`, `Line`, `Mosaic` |
| **Tools** | `8` / `9` / `0` / `C` | `Blur` / `Text` / `Step (1, 2, 3)` / `Crop` |
| **Pin** | `Drag` / `Wheel` / `Shift+Wheel` | Move / Zoom (`25–400%`) / Opacity (`30–100%`) |
| **Pin** | `Right-Click` / `Esc` / `DblClick` | Close pin / Close pin / Reset `100%` |

---

## CLI & Automation Examples

```powershell
# Launch Editor GUI
.\sniprs.exe

# Start silently in System Tray (keeps PrtSc & Win+PrtSc active)
.\sniprs.exe --tray

# Launch directly into a capture mode (rect|window|freeform|fullscreen|color)
.\sniprs.exe --snip rect
.\sniprs.exe --snip color
.\sniprs.exe --snip window --delay 3

# Headless CLI screenshot (PNG/JPG/BMP) + clipboard + Windows OS OCR
.\sniprs.exe --headless-fullscreen out.png --clipboard --ocr
.\sniprs.exe --headless-monitor monitor.jpg

# Register in Windows Default Apps & enable login autostart
.\sniprs.exe --register-default-app
.\sniprs.exe --enable-autostart
```

---

## Architecture

Only 3 crates (`windows = "0.58"`, `png = "0.18"`, `jpeg-encoder = "0.7"`), cleanly split by responsibility:

```text
SnipRS/
├── src/
│   ├── main.rs         # CLI flags, single-instance IPC (WM_COPYDATA / REMOTE_*)
│   ├── capture.rs      # 3-tier capture (GDI BitBlt -> WGC -> DXGI) & DWM window bounds
│   ├── overlay.rs      # 125 Hz dirty-rect multi-monitor capture overlay & 8x loupe
│   ├── editor.rs       # Main window lifecycle, global PrtSc hook, Tray, input & annotations
│   ├── views.rs        # Untitled UI dark 3-page layout (Editor, Recent Snips, Settings)
│   ├── theme.rs        # Obsidian color tokens, 1px hairline panels & monochrome vector icons
│   ├── pin.rs          # Multi-window borderless Always-on-Top Pin to Screen manager
│   ├── raster.rs       # AA Pen, Highlighter, Shapes, Mosaic, Blur, Text & Step badges
│   ├── image_buf.rs    # Top-down BGRA buffer, 3-pass separable blur, PNG/JPG/BMP I/O
│   ├── win_gdi.rs      # Zero-copy FrameSurface DIBSection & GDI alpha-mask text rasterizer
│   ├── storage.rs      # AppConfig INI, STA folder picker, Recent Snips scanner & dialogs
│   ├── ocr.rs          # Lazy Windows.Media.Ocr.OcrEngine wrapper (0 MB bundled models)
│   ├── clipboard.rs    # Dual CF_DIB + PNG clipboard writer & CF_UNICODETEXT reader/writer
│   └── integration.rs  # Per-user HKCU Default Apps (ms-screenclip:) & login autostart
├── installer/          # Pure-Rust native Win32 Setup & Uninstaller (embeds sniprs.exe)
└── scripts/
    └── build-release.ps1
```

---

## Build from Source

Requires Rust (`stable`, either `x86_64-pc-windows-msvc` or `x86_64-pc-windows-gnu`) on Windows 10/11:

```powershell
# Build portable executable -> target\release\sniprs.exe
cargo build --release

# Build full release bundle (SnipRS-Setup.exe + Portable ZIP + SHA256SUMS) -> dist\
.\scripts\build-release.ps1

# Verify formatting, strict clippy, and workspace unit tests
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --release
```

---

## License

Released under the [MIT License](LICENSE).
