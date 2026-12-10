# SnipRS v0.2.0 — Design Specification

**Date:** 2026-12-10  
**Author:** Design session with Luther  
**Target Version:** `0.2.0`  
**Status:** Ready for Approval (Builder Check resolved)

---

## 1. Intent & Why

SnipRS is a clean-room, ultra-lightweight, full-native Rust replacement for Windows 11's Snipping Tool (`< 1 MB` binary, `~2–3 MB` idle private RAM in System Tray) built for low-spec PCs ("laptop kentang").

Version `0.2.0` upgrades SnipRS from a basic utility window into a daily-driver screenshot workspace by:
1. **Redesigning the UI** to match the uploaded **Untitled UI Dark Mode** reference — obsidian charcoal sidebar + deep matte content workspace + crisp 1px borders + clean multi-page navigation (`Editor`, `Recent Snips`, `Settings`).
2. **Adding Custom Save Folder configuration** directly inside the app (`Settings`, sidebar bottom card, and System Tray right-click menu) instead of manual `config.ini` editing.
3. **Adding Pin to Screen (`Ctrl+P`)** — Snipaste-style always-on-top floating windows for referencing code/chat/notes without Alt+Tabbing.
4. **Adding Text & Auto-Numbered Step Badge (`1, 2, 3`) annotation tools** for tutorials and bug reports.
5. **Adding smooth Blur Sensor** alongside Mosaic/Pixelate redaction.
6. **Fixing the Close-Window Bug** where clicking `X` on the Editor window terminated the entire process and killed global screenshot shortcuts (`PrtSc`, `Win+PrtSc`, `Ctrl+Shift+S`).

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- Preserve SnipRS's core lightweight footprint: **zero new third-party crates** (pure `windows = "0.58"`, `png`, `jpeg-encoder`), idle `--tray` private memory **< 5 MB**, binary size **< 1.2 MB**, sub-millisecond drag/annotation responsiveness.
- Deliver an unmistakable **Untitled UI Dark** visual identity: neutral obsidian palette, 1px hairline borders, subtle monochrome vector icons, clean spacing, and zero garish gradients.
- Keep all annotation tools (`Pen`, `Highlighter`, `Arrow`, `Rect`, `Ellipse`, `Line`, `Mosaic`, `Blur`, `Text`, `Step`) non-destructive inside `AnnotationStack` with full `Ctrl+Z` / `Ctrl+Y` Undo/Redo.
- Keep both local `stable-x86_64-pc-windows-gnu` and GitHub Actions `msvc` builds passing `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace`.

### Non-Goals
- No cloud sync, user accounts, telemetry, or video/GIF recording.
- No WebView2, WinUI, XAML, Electron, or external UI framework (`egui`/`iced`).
- No full CJK/East-Asian IME composition protocol inside custom canvas text inputs (standard Unicode `WM_CHAR`, Backspace, Enter/Shift+Enter, Ctrl+V paste are sufficient).
- No OCR engine changes (keep existing lazy `Windows.Media.Ocr`).

### Anti-Goals (Failure Conditions)
- Clicking `X` on the Editor window MUST NEVER kill global screenshot shortcuts or the System Tray icon.
- Upgrading/uninstalling via `SnipRS-Setup.exe` MUST STILL be able to shut down a running SnipRS process cleanly even after `WM_CLOSE` becomes hide-to-tray.
- Adding the sidebar/Recent/Settings views MUST NOT break 125 Hz smooth canvas zoom/pan/drawing or bloat idle memory when hidden in Tray.

---

## 3. Architectural Approaches Considered

### Approach 1 — Pure Win32 + Custom DIBSection Renderer Modular (**Selected**)
Extend the existing zero-copy `FrameSurface` DIBSection architecture with focused, cohesive modules:
- `src/theme.rs` — Untitled UI dark color tokens, 1px hairline card/input/button/toggle primitives, and crisp procedural monochrome line icons (14–16px).
- `src/pin.rs` — Multi-window borderless always-on-top floating Pin to Screen manager (`SnipRS_PinWindow` Win32 class, independent per-window DIBSection surface, drag-move, wheel-zoom, Ctrl+C copy, right-click/Esc close).
- `src/raster.rs` — Extend `ToolKind` and `Annotation` with `Blur`, `Text`, and `Step`; implement fast 3-pass separable box blur (`O(1)` per pixel) and antialiased circle badge + GDI alpha-mask text rasterizer into `ImageBuf`.
- `src/storage.rs` — Add native COM `IFileOpenDialog(FOS_PICKFOLDERS)` folder picker, `open_save_folder_in_explorer()`, and lazy `list_recent_snips()` scanner (sorted newest-first with metadata: filename, byte size, formatted timestamp, path).
- `src/editor.rs` — Refactor into clean 3-page layout (`ActivePage::{Editor, Recent, Settings}`) with collapsible left sidebar (`220px` expanded / `56px` collapsed), close-to-tray `WM_CLOSE`, `REMOTE_EXIT` protocol, inline canvas text editing, and updated Tray menu.
- `installer/src/ops.rs` — Update `stop_running_sniprs()` to send `WM_REMOTE_ACTION(REMOTE_EXIT)` (with `WM_CLOSE` fallback for older binaries) so installer upgrade/uninstall shuts down SnipRS reliably.

**Trade-offs:** Custom text inputs (canvas Text annotation & Recent search bar) don't support complex East-Asian IME windows, in exchange for 0 new dependencies, ~800 KB binary size, ~2–3 MB Tray RAM, and pixel-perfect visual parity with the dark reference.

### Approach 2 — Hybrid Win32 + WebView2 / `egui` (**Rejected**)
Use WebView2 or `egui` for the Untitled UI dashboard while keeping Win32 overlay capture.
**Why rejected:** Adds 5–15+ MB to binary size and spikes RAM to 40–100+ MB, directly violating SnipRS's core mission for low-spec laptops.

---

## 4. Detailed Feature Specifications

### 4.1 Untitled UI Dark Redesign (Option A — Multi-Page Sidebar)

#### Color & Visual Tokens (`src/theme.rs`)
Matches the uploaded Untitled UI dark reference:
- **App Canvas Background:** `#0D0D0F` (`rgb(13, 13, 15)`)
- **Sidebar Background:** `#131316` (`rgb(19, 19, 22)`)
- **Elevated Surface / Card / Input:** `#18181C` (`rgb(24, 24, 28)`)
- **Hover / Active Nav Pill:** `#222227` (`rgb(34, 34, 39)`)
- **Hairline Border (1px):** `#26262B` (`rgb(38, 38, 43)`)
- **Input / Outlined Button Border:** `#2E2E36` (`rgb(46, 46, 54)`)
- **Primary Text:** `#F4F4F5`
- **Secondary Text:** `#A1A1AA`
- **Muted / Label Text:** `#71717A`
- **Subtle Status Accent:** `#22C55E` (Tray active dot / saved confirmation), `#F4F4F5` / `#2A2A32` (outlined primary actions, matching the monochrome high-contrast aesthetic of the reference; minimal blue `#3B82F6` only for active focus ring or toggle ON pill if needed).

#### Left Sidebar (`220px` expanded, `56px` collapsed via `[<<]` button)
1. **Brand Header (`52px` height):** Crisp monochrome SnipRS glyph + `SnipRS` title + collapse toggle `[<<]`.
2. **Section `Navigation`:**
   - `Editor` (active indicator pill `#222227` with 1px `#2E2E36` border)
   - `Recent Snips` (with count badge of screenshots found in `save_dir`)
   - `Settings`
3. **Section `Quick Capture`:**
   - `Rect Snip` (`PrtSc`)
   - `Window Snip`
   - `Freeform`
   - `Fullscreen` (`Win+PrtSc`)
   - `Color Picker`
4. **Bottom Card (inspired by reference's "Cloud storage" card, shown when expanded):**
   - Header: `Save Folder` + file count pill (e.g. `24 files`)
   - Body: Truncated active `save_dir` path (e.g. `Pictures\Screenshots`)
   - Full-width outlined button: `Change Folder` (opens native folder picker immediately)
5. **Footer Row (`44px` height):**
   - Green status dot + `Tray Active` / subtitle `PrtSc • Win+PrtSc` + quick `Hide to Tray` button.

#### Page 1: `Editor`
- **Default Window Size `[Our call]`:** `1160 × 740` (fits comfortably on `1366 × 768` low-spec laptops); minimum window size `820 × 560`; sidebar automatically collapses to `56px` when client width `< 960px` so controls never overflow.
- **Top Header Bar (`48px`):**
  - Left: Page title `Editor` + muted subtitle (current image dimensions & zoom, e.g. `1920 × 1080 • 68%`, or `Ready — press PrtSc or pick a capture mode`).
  - Right: Clean outlined action buttons: `New Snip`, `Pin` (`Ctrl+P`), `OCR`, `Copy`, `Save`, `Open`.
- **Two-Tier Compact Annotation Bar (`[Our call]` — prevents horizontal overflow on 1080p & 1366×768 screens):**
  - **Row 1 — Tools (`40px`, 1px `#26262B` bottom divider):** 11 compact tool pills (`Pen`, `HiLite`, `Arrow`, `Rect`, `Oval`, `Line`, `Mosaic`, `Blur`, `Text`, `Step`, `Crop`) + right-aligned `Undo` / `Redo` buttons.
  - **Row 2 — Properties & Context (`36px`, 1px `#26262B` bottom divider):** 8 compact color dots + size stepper (`-` `4px` `+`) + `Fit` / `100%` zoom + contextual actions (`Apply Crop` / `Cancel` when Crop is active; `Reset #1` when Step tool is active).
- **Viewport:** Deep matte `#0D0D0F` canvas with centered checkerboard-backed screenshot, smooth zoom/pan, and inline Text editor overlay when typing text.
- **Compact Bottom Status Strip (`24px`, `[Our call]`):** Subtle `#131316` footer with 1px `#26262B` top border displaying transient feedback (`Saved`, `OCR copied`, `Pinned`, `Folder updated`) without overlapping the canvas.
- **Empty State:** When no image is loaded yet, centered calm monochrome empty card showing `Press PrtSc to capture` + shortcut pills (`PrtSc`, `Win+PrtSc`, `Ctrl+Shift+S`, `Ctrl+O`).

#### Page 2: `Recent Snips` (mirrors reference's "Referrals" table)
- **Top Header Bar (`52px`):**
  - Left: `Recent Snips` + subtitle showing current `save_dir`.
  - Right: Custom dark **Search input** (`Search filename...`, click to focus & type to filter live) + `Refresh` + `Open Folder` buttons.
- **Table List:**
  - Scans `save_dir` for `.png`, `.jpg`, `.jpeg`, `.bmp` files sorted newest-first (capped to latest 100 entries for instant load; scrollable via mouse wheel).
  - Each row (`52px` height, separated by 1px `#1F1F24` horizontal divider, subtle `#18181C` hover):
    - Left: Monochrome image badge + filename (`SnipRS_2026-12-10_21-40-12.png`)
    - Middle columns: File size (`184 KB`) + Modified date (`10 Dec 2026 21:40`)
    - Right: Crisp outlined action buttons: `Open` (loads into Editor & switches to Editor page), `Copy` (copies image to clipboard without leaving Recent), `Pin` (immediately opens as Always-on-Top floating window!).
  - Clicking a row's filename also opens it in Editor.

#### Page 3: `Settings` (mirrors reference's "Share your referral link" form layout)
- **Top Header Bar (`52px`):** `Settings` + subtitle `Configure save location, shortcuts, and Windows integration`.
- **Section 1 — `Save Location`:**
  - Row `Screenshots folder`: Flat dark path box (`#18181C`, 1px `#2E2E36`) displaying full `cfg.save_dir` + outlined buttons `Browse...` (native Windows folder picker) and `Open Folder` (opens Explorer) + `Reset Default`.
- **Section 2 — `Capture & Behavior`:**
  - Clean rows with right-aligned toggle pills (`On` / `Off`) and segmented selector:
    - `Auto-save captures` — automatically save every snip into the folder above.
    - `Quiet keyboard shortcuts` — save & copy silently without popping up the Editor window.
    - `Capture delay` — cycle/segmented buttons `0s` | `3s` | `5s` | `10s`.
    - `Start silently at Windows login` — updates `HKCU\...\Run\SnipRS`.
    - `Windows Default Apps` — shows registration status + `Register & Open Settings` button.
- Every toggle immediately saves to `%APPDATA%\SnipRS\config.ini` and shows subtle status confirmation.

---

### 4.2 Custom Save Path & Native JPEG Loading (`src/storage.rs` + `src/image_buf.rs` + Tray + Settings)
- Add `pick_save_folder(owner: HWND) -> Option<PathBuf>` using COM `IFileOpenDialog` (`FOS_PICKFOLDERS | FOS_PATHMUSTEXIST`) executed on a **short-lived dedicated STA thread (`[Our call]`)** (`CoInitializeEx(COINIT_APARTMENTTHREADED)`) so it is 100% immune to `RPC_E_CHANGED_MODE` after WGC's `RoInitialize(RO_INIT_MULTITHREADED)`.
- Add `open_folder_in_explorer(dir: &Path)` via `ShellExecuteW("explore", ...)` (creates folder first if missing so it never errors).
- Add `list_recent_snips(dir: &Path, limit: usize) -> Vec<RecentSnip>` returning `{ path, file_name, size_bytes, modified_secs, modified_label }`.
- **Native OS JPEG Decoding (`[Our call]`):** Extend `ImageBuf::load_from_path`, `open_file_dialog`, and Windows Default Apps `FileAssociations` (`.png`, `.jpg`, `.jpeg`, `.bmp`) with a lazy native Windows OS JPEG decoder (pure-COM WIC `IWICImagingFactory` or WinRT `BitmapDecoder` — zero new crates, zero cold-tray RAM cost) so `Recent Snips` (`Open` / `Copy` / `Pin`), `Open...`, and `--open` seamlessly load user-saved JPEGs.
- **`Save As` Isolation (`[Our call]`):** Using `Save As` (`Ctrl+S`) saves to the chosen path without silently mutating `config.save_dir`; only `Settings → Browse...`, Sidebar `Change Folder`, and Tray `Change Save Folder...` update `config.save_dir`.
- Wire into:
  1. `Settings` page (`Browse...` / `Open Folder` / `Reset Default`)
  2. Sidebar bottom card (`Change Folder`)
  3. System Tray right-click menu (`Change Save Folder...` and `Open Save Folder`)
- Changing `save_dir` persists immediately via `config.save()` and refreshes `Recent Snips`.

---

### 4.3 Pin to Screen (`src/pin.rs`)
- **Triggering:**
  - Editor button `Pin` or keyboard shortcut `Ctrl+P` (pins the current `baked_image`, including all committed annotations!).
  - `Recent Snips` row button `Pin` (loads image and pins directly).
  - System Tray menu item `Pin Last Snip` (pins the latest captured image in memory, or latest file from `save_dir` if none in memory).
- **Window Architecture:**
  - Dedicated Win32 window class `SnipRS_PinWindow` (`WS_POPUP | WS_VISIBLE`, `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED` so it stays above all normal windows, does not clutter the Taskbar, and supports optional opacity).
  - Supports **multiple simultaneous pinned windows** (each window owns its own `Box<PinWindowState>` stored in `GWLP_USERDATA`, cleaned up on `WM_NCDESTROY` — zero leaks, runs on the same UI thread message loop so zero extra threads!).
  - Crisp `1px` dark border `#383842` (brightens slightly to `#60A5FA` / `#E4E4E7` on hover so edge is always distinguishable over dark or bright apps).
- **Interactions (exact user spec + safe ergonomic extras):**
  - **Left-click & drag anywhere** on the pinned window → smooth window move (`SetWindowPos` / `WM_NCHITTEST` or manual drag delta).
  - **Mouse wheel** → smooth zoom (`25%` to `400%`), resizing window around cursor/center with high-quality `blit_scaled_canvas`, clamped to reasonable min (`48px`) and max (`2×` screen size).
  - **`Shift + Mouse wheel`** → adjust opacity (`30%` to `100%`) via `SetLayeredWindowAttributes`.
  - **Double-click left button** → reset zoom to `100%` and opacity to `100%`.
  - **`Ctrl+C`** (when focused) → copy pinned image to clipboard.
  - **Right-click** OR **`Esc` key** → close that pinned window immediately (`DestroyWindow`).
- **Behavior During New Captures (User Decision: Option 1):**
  - Before any new capture (`PrtSc`, `Win+PrtSc`, `Ctrl+Shift+S`, or Sidebar `Quick Capture`), `pin::hide_all()` hides all currently open `SnipRS_PinWindow` windows (triggering the `120–140ms` DWM settle wait whenever any pin or editor was visible) so pinned references never photobomb screenshots.
  - On **every** capture exit path (completed capture, canceled overlay, Color Picker, or error), `pin::restore_all()` restores every previously visible pin via `SW_SHOWNOACTIVATE` without stealing focus.
- All open pinned windows are cleanly destroyed if the user exits SnipRS completely via Tray → `Exit` or `REMOTE_EXIT`.

---

### 4.4 Tool Text & Step Number (`1, 2, 3`) (`src/raster.rs` + `src/win_gdi.rs` + `src/editor.rs`)

#### Text Tool (`ToolKind::Text`, shortcut `9`)
- **Model:**
  ```rust
  Annotation::Text {
      pos: PointF,       // top-left anchor in image coordinates
      text: String,      // supports '\n' multi-line
      color: Color,
      font_size: f32,    // derived from stroke_width (e.g. 14px..64px)
  }
  ```
- **Interaction in Editor:**
  - Left-clicking on the canvas while `ToolKind::Text` is selected begins inline text editing at that image coordinate (`ActiveTextEdit { pos, text, color, font_size }`).
  - While typing:
    - Live text preview + crisp blinking/visible caret and dashed bounding frame drawn over the canvas at exact zoom scale.
    - `WM_CHAR`: appends printable Unicode characters; `Backspace` deletes last char; `Shift+Enter` inserts `\n`; `Enter` commits non-empty text into `AnnotationStack`; `Esc` cancels without committing; `Ctrl+V` pastes clipboard text (`CF_UNICODETEXT`).
    - Clicking anywhere else on the canvas or switching tool/page automatically commits any non-empty active text first (and if clicking canvas while still in `Text` tool, commits previous text and starts a new text anchor cleanly).
    - While active text input is open, single-key tool hotkeys (`1..9`, `0`, `C`) are suppressed so typing digits/letters goes into the text!
- **Rasterization into `ImageBuf`:**
  - Helper `win_gdi::rasterize_text_to_image(img: &mut ImageBuf, pos: PointF, text: &str, font_size: f32, bold: bool, color: Color, shadow: bool)`:
    - Renders text onto a tightly sized temporary 32bpp DIBSection using `Segoe UI` with `ANTIALIASED_QUALITY` (white glyph on black background) -> uses pixel brightness as smooth alpha mask -> composites subtle dark drop shadow (`(0, 0, 0, 140)` offset `(1, 1)`) then foreground `color` directly onto `ImageBuf`!
    - Also exposes `win_gdi::measure_multiline_text(text: &str, font_size: f32, bold: bool) -> (i32, i32)` so `Annotation::Text::bounds()` and live preview box are exact.

#### Step Number Tool (`ToolKind::Step`, shortcut `0`)
- **Model:**
  ```rust
  Annotation::Step {
      pos: PointF,       // circle center in image coordinates
      number: u32,       // 1, 2, 3, ...
      color: Color,
      radius: f32,       // derived from stroke_width (default ~15px, scales 12..28px)
  }
  ```
- **Interaction in Editor:**
  - Left-clicking on the canvas immediately commits an `Annotation::Step` with `next_step_number` (starting at `1`) and increments `next_step_number`.
  - **Auto-sync with Undo / New Image:**
    - Loading a new screenshot or clearing resets `next_step_number = 1`.
    - Undoing a `Step` annotation recomputes `next_step_number` as `(max existing Step number in active stack) + 1` (so Undo after placing `#3` brings next click back to `#3`!).
    - Clicking `Reset #1` in the toolbar (or right-clicking canvas while `Step` tool is active) resets `next_step_number = 1`.
- **Rasterization into `ImageBuf`:**
  - Draws a smooth antialiased filled circle of `radius` with `color`, plus a crisp `1.5px` dark/white contrast outer ring (white ring for colored/dark badges, dark ring for white badge) and centered bold contrasting number (`1`, `2`, `3`...) rendered via the GDI alpha-mask rasterizer!

---

### 4.5 Blur Sensor (`ToolKind::Blur`, shortcut `8`)
- **Model:**
  ```rust
  Annotation::Blur {
      rect: RectI,
      radius: u32,       // derived from stroke_width (e.g. 6..24, default ~12)
  }
  ```
- **Algorithm (`src/image_buf.rs` `ImageBuf::blur_region`):**
  - Fast **3-pass separable box blur** (horizontal pass + vertical pass using sliding prefix/running sum per channel `B, G, R, A`, repeated 3 times) inside the clamped `RectI` region!
  - Runs in `O(W_rect × H_rect)` independent of blur radius (well under 1 ms for typical redaction boxes), produces smooth Gaussian-like blur without hard mosaic blocks, and clamps edge sampling cleanly within the region so surrounding pixels don't bleed weirdly.
- **Interaction:**
  - Drag rectangle on canvas (same smooth incremental sub-rect preview as `Redact`/Mosaic — restores only the previous preview rect before applying live blur!).
  - Lives in `AnnotationStack` with full Undo/Redo.

---

### 4.6 Bug Fix: Close Window Kills Screenshot Shortcuts & Single-Instance Lifecycle
- **Root Cause:** `src/editor.rs` currently handles `WM_CLOSE` by calling `DestroyWindow(hwnd)`, which triggers `WM_DESTROY` → `PostQuitMessage(0)`, terminating the entire `SnipRS` process along with its System Tray icon, `WH_KEYBOARD_LL` (`PrtSc` / `Win+PrtSc`) hook, and `Ctrl+Shift+S` hotkey.
- **Fix:**
  1. In `src/editor.rs`:
     - Change `WM_CLOSE` to call `state.hide_to_tray()` and return `LRESULT(0)` (never destroying the window!).
     - Ensure `add_tray_icon()` is always active whenever SnipRS is running (even if launched directly into Editor GUI without `--tray`, so hiding to tray ALWAYS shows the tray icon!).
     - **Left-clicking System Tray icon (User Decision: Option 1):** Restores & brings SnipRS Editor window to the foreground (`restore_from_tray()`); global shortcuts (`PrtSc`, `Win+PrtSc`, `Ctrl+Shift+S`) and right-click Tray menu remain the fast capture triggers.
     - **Memory Hygiene on Hide (`[Our call]`):** When `hide_to_tray()` runs, release `committed_image` and `baked_image` copies plus transient `Recent` scan data (keeping `base_image` + `annotations` intact so work is never lost and rebaking lazily on restore) to keep background memory low. Note: `< 5 MB` private RAM target applies to cold `--tray` startup; once GUI DLLs load, Windows keeps them mapped (~8–11 MB idle).
     - Show a brief one-time Tray balloon on first close-to-tray: `"SnipRS is still running in the background — PrtSc & Win+PrtSc remain active. Right-click tray icon → Exit to quit."`
     - Add `pub const REMOTE_EXIT: usize = 7;` handled in `WM_REMOTE_ACTION` (destroys all open Pin windows and calls `DestroyWindow(hwnd)` cleanly; also handled safely if posted while a modal overlay is active).
     - Handle `WM_ENDSESSION` (`wparam != 0`) by cleaning up and exiting so Windows shutdown/logoff is never blocked.
     - **Strict Single-Instance IPC (`[Our call]`):** Launching `sniprs.exe` while an instance is already running — whether with no args, `--tray`, `--snip`, `--uri`, or `--open <path>` (e.g. Explorer double-click via Default Apps) — wakes the existing running instance instead of spawning a duplicate tray/hook process. `--open <path>` forwards the UTF-8 canonicalized path over `WM_COPYDATA` (`COPYDATASTRUCT`, magic `dwData`), loading it into Editor and restoring the window.
  2. In `installer/src/ops.rs`:
     - Update `stop_running_sniprs()` to post `WM_REMOTE_ACTION` (`WM_APP + 11`) with `WPARAM(7)` (`REMOTE_EXIT`) first (looping until no `SnipRS_EditorWindow` remains), with a `WM_CLOSE` fallback for older v0.1.0 builds so installer upgrade/uninstall shuts down SnipRS reliably.

---

## 5. Testing & Verification Plan
- **Unit Tests (`cargo test --workspace`):**
  - `image_buf::tests::blur_region_smooths_sharp_edge_and_preserves_outside` (verifies Blur modifies interior smoothly and leaves outside pixels untouched).
  - `raster::tests::step_and_text_annotations_render_and_undo_redo` (verifies `Step`, `Text`, `Blur` bounds, rasterization, and `AnnotationStack` Undo/Redo).
  - `storage::tests::recent_snips_lists_newest_first_and_filters_images` (uses a temp dir to test `list_recent_snips` ordering and extension filtering).
  - `editor` / `theme` pure-logic tests (step counter recomputation after undo, sidebar collapse layout rects, `REMOTE_EXIT` constant parity).
- **Static & Build Checks:**
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace --release`
  - Full release bundle build via `scripts/build-release.ps1` (bumps version to `0.2.0` once ready, builds `SnipRS-Setup-v0.2.0-x64.exe` + `SnipRS-Portable-v0.2.0-x64.zip` + `SHA256SUMS.txt`).
- **Live Verification:**
  - Verify `sniprs.exe --headless-fullscreen` still captures cleanly and `sniprs-setup --version` embeds the new binary.
  - Verify single-instance wake & `REMOTE_EXIT` behavior without leaving stale processes or touching user's real `Pictures\Screenshots` or `D:\Tools\SnipRS` unless requested.

---

## 6. Decisions Left to the Builder
- Exact pixel spacing, padding, and procedural 14–16px monochrome vector icon paths in `src/theme.rs`, as long as they faithfully match the uploaded Untitled UI dark reference aesthetic.
- Exact scroll physics/step size for the `Recent Snips` table and `Pin` zoom factor (recommended `1.10×` per wheel notch).
- Internal helper decomposition inside `src/editor.rs` (e.g., splitting UI view rendering into `src/views.rs` if `editor.rs` becomes unwieldy).
