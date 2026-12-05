# SnipRS — Ultra-Lightweight Native Rust Snipping Tool for Windows

Clean-room, full-native Rust replacement for Windows 11's Snipping Tool (`Microsoft.ScreenSketch`), built with pure Win32 (`HWND` + double-buffered GDI DIBSection + custom antialiased Rust 2D rasterizer) and a 3-tier capture engine (`GDI BitBlt` → `Windows.Graphics.Capture` → `DXGI Desktop Duplication`), plus lazy-loaded Windows OS OCR (`Windows.Media.Ocr`).

Zero XAML Islands, zero WinUI, zero .NET runtime, zero WebView2, zero OpenCV, and zero bundled ONNX/OneOCR models.

## Measured Footprint vs. Windows 11 Snipping Tool (`11.2609.15.0`)

| Metric | Microsoft Snipping Tool (Idle) | SnipRS (`--tray` Idle) | SnipRS (Editor Idle) | SnipRS (Editor + 1080p) |
| --- | ---: | ---: | ---: | ---: |
| **Disk Size** | 585.85 MB (325+ files) | **0.558 MB (571 KB)** | 0.558 MB | 0.558 MB |
| **Private Memory** | 182.91 MB | **2.27 MB** (-98.8%) | **10.87 MB** (-94.1%) | **26.71 MB** (-85.4%) |
| **Working Set RAM** | 160.09 MB | **11.65 MB** (-92.7%) | **32.53 MB** (-79.7%) | **48.43 MB** (-69.7%) |
| **Threads** | 42 | **5** | **14** | **14** |
| **Handles** | 966 | **154** | **383** | **382** |
| **Loaded DLLs** | 154 | **41** | **67** | **67** |

## Features

- **5 Capture Modes**:
  - **Rect**: Frozen multi-monitor virtual desktop overlay with bright cutout, live `W × H px` badge, crosshair guides, and 8× zoomed pixel loupe.
  - **Window**: Hover any visible window to highlight exact `DWMWA_EXTENDED_FRAME_BOUNDS` and click to snip.
  - **Freeform (Lasso)**: Draw any polygon; pixels outside become transparent (preserved in PNG and PNG clipboard format).
  - **Fullscreen**: Instant full virtual-screen capture.
  - **Color Picker**: 8× zoomed pixel magnifier with live `#RRGGBB` / `rgb(...)` / `hsl(...)` (`Space` or right-click cycles format; left-click copies to clipboard).
- **Delay Timer**: `0s` / `3s` / `5s` / `10s`.
- **Built-in Native Editor**:
  - Antialiased **Pen**, non-compounding translucent **Highlighter**, **Arrow**, **Rect**, **Oval**, **Line**, **Mosaic/Pixelate Redaction**, and interactive **Crop**.
  - Vector-command **Undo / Redo** (`Ctrl+Z` / `Ctrl+Y`) without duplicating full bitmaps in RAM.
  - Zoom (`Mouse Wheel`, `Ctrl+0` Fit, `Ctrl+1` 100%) and Pan (`Middle-Drag` or `Space+Drag`).
- **Zero-Bloat OCR (`Ctrl+Shift+T`)**: Calls Windows' built-in `Windows.Media.Ocr.OcrEngine` lazily on demand (0 MB extra disk space, 0 MB startup RAM).
- **Dual Clipboard (`Ctrl+C`)**: Copies both `CF_DIB` (universal compatibility) and registered `"PNG"` (preserves alpha transparency).
- **Save / Open / Auto-Save**: Native Win32 file dialogs for `.png`, `.jpg`, `.bmp`, plus Auto-Save to `%USERPROFILE%\Pictures\Screenshots\SnipRS_YYYY-MM-DD_HH-MM-SS.png` (enabled by default).
- **Quiet Keyboard Shortcuts**: `PrtSc`, `Win+PrtSc`, and `Ctrl+Shift+S` automatically save & copy to clipboard silently without popping open the Editor window (click the tray notification balloon to open in Editor anytime, or toggle via tray menu).
- **System Tray + Global Hotkey**: Press `PrtSc`, `Win+PrtSc`, or `Ctrl+Shift+S` from any app or launch with `--tray` (~2.25 MB private RAM idle).

## Installation

### Option 1: Windows Installer (Recommended)
1. Download **`SnipRS-Setup-vX.Y.Z-x64.exe`** from the [Releases](../../releases) page.
2. Run it — installs per-user into `%LOCALAPPDATA%\Programs\SnipRS` (**no admin rights / UAC prompt required**).
3. Optional checkboxes included: Start Menu shortcut, Desktop shortcut, Windows Login Autostart (`--tray`), and Windows Default Apps registration (`ms-screenclip:`, `.png`, `.bmp`).
4. **Uninstall anytime** via **Windows Settings → Apps → Installed apps → SnipRS → Uninstall** (your saved screenshots in `Pictures\Screenshots` are never deleted).
5. Silent CLI install/uninstall is also supported:
   ```powershell
   .\SnipRS-Setup-v0.1.0-x64.exe --silent
   .\SnipRS-Setup-v0.1.0-x64.exe --uninstall --silent
   ```

### Option 2: Portable Single Executable
Download **`SnipRS-Portable-vX.Y.Z-x64.zip`**, extract `sniprs.exe` anywhere, and run it directly — zero dependencies.

## Build from Source

```powershell
# Build size-optimized portable single executable (target\release\sniprs.exe)
cargo build --release

# Build both SnipRS-Setup installer + Portable ZIP + SHA256SUMS in .\dist\
.\scripts\build-release.ps1

# Run strict clippy check & unit tests across workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

### Usage Examples

```powershell
# Launch Editor GUI
.\target\release\sniprs.exe

# Start silently in System Tray (PrtSc = Rect Snip, Win+PrtSc = Fullscreen Save + Copy)
.\target\release\sniprs.exe --tray

# Register SnipRS in Windows Settings -> Default Apps (ms-screenclip, ms-screensketch, .png, .bmp)
.\target\release\sniprs.exe --register-default-app

# Enable automatic silent startup in Tray at Windows login
.\target\release\sniprs.exe --enable-autostart

# Launch directly into capture overlay (rect|window|freeform|fullscreen|color)
.\target\release\sniprs.exe --snip rect
.\target\release\sniprs.exe --snip color
.\target\release\sniprs.exe --snip window --delay 3

# Headless CLI capture (PNG/JPG/BMP + optional clipboard / Windows OS OCR)
.\target\release\sniprs.exe --headless-fullscreen out.png --clipboard --ocr
.\target\release\sniprs.exe --headless-monitor monitor.jpg
```

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `PrtSc` | Global — instant **Rect Snip** overlay (quiet auto-save + clipboard copy) |
| `Win+PrtSc` | Global — instant **Fullscreen** save (`Pictures\Screenshots`) + copy to clipboard (no Editor popup) |
| `Ctrl+Shift+S` | Global — trigger snip overlay (last selected mode, quiet auto-save + clipboard copy) |
| `Ctrl+N` | New snip |
| `Ctrl+C` | Copy image to clipboard (`CF_DIB` + `PNG`) |
| `Ctrl+S` | Save As (`.png`, `.jpg`, `.bmp`) |
| `Ctrl+O` | Open `.png` or `.bmp` image |
| `Ctrl+Z` / `Ctrl+Y` | Undo / Redo |
| `Ctrl+Shift+T` | OCR Copy Text (Windows OS OCR) |
| `Ctrl+0` / `Ctrl+1` | Zoom Fit / 100% |
| `1`–`8` | Select tool (`Pen`, `HiLite`, `Arrow`, `Rect`, `Oval`, `Line`, `Redact`, `Crop`) |
| `Enter` / `Esc` | Apply / cancel Crop (or cancel overlay) |
