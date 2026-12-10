#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod clipboard;
mod editor;
mod error;
mod image_buf;
mod integration;
mod ocr;
mod overlay;
mod pin;
mod raster;
mod storage;
mod theme;
mod views;
mod win_gdi;

use std::path::PathBuf;
use std::time::Instant;

use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

use crate::editor::{
    EditorLaunch, REMOTE_COLOR_PICK, REMOTE_FREEFORM_SNIP, REMOTE_FULL_INSTANT, REMOTE_RECT_SNIP,
    REMOTE_SHOW_EDITOR, REMOTE_WINDOW_SNIP, is_instance_running, load_cli_image, run_editor,
    try_notify_running_instance, try_open_in_running_instance,
};
use crate::error::{SnipError, SnipResult};
use crate::integration::ProtocolAction;
use crate::overlay::SnipMode;

struct CliArgs {
    snip_mode: Option<SnipMode>,
    uri: Option<String>,
    delay: Option<u8>,
    tray: bool,
    open: Option<PathBuf>,
    headless_fullscreen: Option<PathBuf>,
    headless_monitor: Option<PathBuf>,
    clipboard: bool,
    ocr: bool,
    register_default_app: bool,
    unregister_default_app: bool,
    enable_autostart: bool,
    disable_autostart: bool,
    help: bool,
    version: bool,
}

fn parse_args() -> SnipResult<CliArgs> {
    let mut args = std::env::args().skip(1);
    let mut out = CliArgs {
        snip_mode: None,
        uri: None,
        delay: None,
        tray: false,
        open: None,
        headless_fullscreen: None,
        headless_monitor: None,
        clipboard: false,
        ocr: false,
        register_default_app: false,
        unregister_default_app: false,
        enable_autostart: false,
        disable_autostart: false,
        help: false,
        version: false,
    };

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => out.help = true,
            "-V" | "--version" => out.version = true,
            "--tray" => out.tray = true,
            "--clipboard" => out.clipboard = true,
            "--ocr" => out.ocr = true,
            "--register-default-app" => out.register_default_app = true,
            "--unregister-default-app" => out.unregister_default_app = true,
            "--enable-autostart" => out.enable_autostart = true,
            "--disable-autostart" => out.disable_autostart = true,
            "--uri" => {
                let raw = args.next().ok_or_else(|| {
                    SnipError::InvalidArg("--uri requires a URI value".to_owned())
                })?;
                out.uri = Some(raw);
            }
            "--snip" => {
                let next = args.next();
                if let Some(m) = next.as_deref().and_then(SnipMode::parse_cli) {
                    out.snip_mode = Some(m);
                } else if next.is_none() {
                    out.snip_mode = Some(SnipMode::Rect);
                } else {
                    return Err(SnipError::InvalidArg(format!(
                        "unknown --snip mode '{}' (expected: rect|window|freeform|fullscreen|color)",
                        next.unwrap_or_default()
                    )));
                }
            }
            "--delay" => {
                let raw = args.next().ok_or_else(|| {
                    SnipError::InvalidArg("--delay requires a number (0-10)".to_owned())
                })?;
                let n: u8 = raw
                    .parse()
                    .map_err(|_| SnipError::InvalidArg(format!("invalid --delay value '{raw}'")))?;
                out.delay = Some(n.min(10));
            }
            "--open" => {
                let raw = args.next().ok_or_else(|| {
                    SnipError::InvalidArg("--open requires a file path".to_owned())
                })?;
                out.open = Some(PathBuf::from(raw));
            }
            "--headless-fullscreen" => {
                let raw = args.next().ok_or_else(|| {
                    SnipError::InvalidArg(
                        "--headless-fullscreen requires an output path".to_owned(),
                    )
                })?;
                out.headless_fullscreen = Some(PathBuf::from(raw));
            }
            "--headless-monitor" => {
                let raw = args.next().ok_or_else(|| {
                    SnipError::InvalidArg("--headless-monitor requires an output path".to_owned())
                })?;
                out.headless_monitor = Some(PathBuf::from(raw));
            }
            other if other.starts_with('-') => {
                return Err(SnipError::InvalidArg(format!("unknown flag '{other}'")));
            }
            positional => {
                let lower = positional.to_ascii_lowercase();
                if lower.starts_with("ms-screenclip:") || lower.starts_with("ms-screensketch:") {
                    out.uri = Some(positional.to_owned());
                } else {
                    out.open = Some(PathBuf::from(positional));
                }
            }
        }
    }
    Ok(out)
}

fn attach_parent_console_if_available() {
    // SAFETY: Attaches to parent console when invoked from terminal; no-op when double-clicked.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn print_help() {
    println!(
        "SnipRS {} — Ultra-lightweight full-native Rust Snipping Tool for Windows\n\n\
USAGE:\n\
  sniprs [OPTIONS] [IMAGE_PATH | ms-screenclip:...]\n\n\
OPTIONS:\n\
  --snip <mode>                  Start capture immediately (rect|window|freeform|fullscreen|color)\n\
  --delay <0-10>                 Delay in seconds before freezing screen\n\
  --tray                         Start silently in System Tray (PrtSc = Rect, Win+PrtSc = Fullscreen)\n\
  --open <path>                  Open a PNG/JPG/BMP image in the annotation editor\n\
  --uri <uri>                    Handle ms-screenclip: / ms-screensketch: protocol activation\n\
  --register-default-app         Register SnipRS in Windows Default Apps (HKCU) & open Settings\n\
  --unregister-default-app       Remove SnipRS from Windows Default Apps (HKCU)\n\
  --enable-autostart             Auto-start SnipRS silently in Tray at Windows login\n\
  --disable-autostart            Remove SnipRS from Windows login startup\n\
  --headless-fullscreen <path>   Capture full virtual desktop directly to PNG/JPG/BMP without GUI\n\
  --headless-monitor <path>      Capture only the active monitor under the cursor without GUI\n\
  --clipboard                    Copy captured image to clipboard (with --headless-*)\n\
  --ocr                          Run built-in Windows OS OCR on capture (with --headless-*)\n\
  -h, --help                     Print help\n\
  -V, --version                  Print version\n\n\
GLOBAL SHORTCUTS (while running or in --tray):\n\
  PrtSc                          Instant Rectangle Snip overlay\n\
  Win+PrtSc                      Instant Fullscreen Save (Pictures\\Screenshots) + Copy to Clipboard\n\
  Ctrl+Shift+S                   Snip overlay (last selected mode)\n\n\
EDITOR SHORTCUTS:\n\
  Ctrl+N / Ctrl+P                New Snip / Pin to Screen (Always-on-Top)\n\
  Ctrl+C / Ctrl+S / Ctrl+O       Copy / Save As / Open Image\n\
  Ctrl+Z / Ctrl+Y                Undo / Redo\n\
  Ctrl+Shift+T                   OCR Copy Text (built-in Windows OS OCR)\n\
  Ctrl+0 / Ctrl+1                Zoom Fit / 100%\n\
  1..9, 0, C                     Tools (Pen, HiLite, Arrow, Rect, Oval, Line, Mosaic, Blur, Text, Step, Crop)",
        env!("CARGO_PKG_VERSION")
    );
}

fn mode_to_remote(mode: SnipMode) -> usize {
    match mode {
        SnipMode::Rect => REMOTE_RECT_SNIP,
        SnipMode::Window => REMOTE_WINDOW_SNIP,
        SnipMode::Freeform => REMOTE_FREEFORM_SNIP,
        SnipMode::Fullscreen => REMOTE_FULL_INSTANT,
        SnipMode::ColorPicker => REMOTE_COLOR_PICK,
    }
}

fn run() -> SnipResult<()> {
    capture::enable_per_monitor_dpi();
    let cli = parse_args()?;

    if cli.help {
        attach_parent_console_if_available();
        print_help();
        return Ok(());
    }
    if cli.version {
        attach_parent_console_if_available();
        println!("sniprs {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    if cli.register_default_app {
        attach_parent_console_if_available();
        let exe = integration::register_default_app()?;
        println!(
            "Registered SnipRS ({}) in HKCU Default Apps (ms-screenclip, ms-screensketch, .png, .jpg, .jpeg, .bmp).",
            exe.display()
        );
        integration::open_default_apps_settings();
        return Ok(());
    }
    if cli.unregister_default_app {
        attach_parent_console_if_available();
        integration::unregister_default_app();
        println!("Removed SnipRS from Windows Default Apps (HKCU).");
        return Ok(());
    }
    if cli.enable_autostart {
        attach_parent_console_if_available();
        integration::set_autostart(true)?;
        println!("Enabled SnipRS autostart (Tray mode at login).");
        return Ok(());
    }
    if cli.disable_autostart {
        attach_parent_console_if_available();
        integration::set_autostart(false)?;
        println!("Disabled SnipRS autostart.");
        return Ok(());
    }

    if let Some(out_path) = cli.headless_fullscreen.or(cli.headless_monitor.clone()) {
        attach_parent_console_if_available();
        if let Some(d) = cli.delay
            && d > 0
        {
            std::thread::sleep(std::time::Duration::from_secs(u64::from(d)));
        }
        let t0 = Instant::now();
        let img = if cli.headless_monitor.is_some() {
            capture::capture_active_monitor()?
        } else {
            capture::capture_virtual_screen()?.1
        };
        let cap_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = Instant::now();
        img.save_to_path(&out_path)?;
        let save_ms = t1.elapsed().as_secs_f64() * 1000.0;

        if cli.clipboard {
            clipboard::copy_image(&img)?;
        }
        println!(
            "Captured {}x{} in {:.1} ms, saved '{}' in {:.1} ms",
            img.width,
            img.height,
            cap_ms,
            out_path.display(),
            save_ms
        );
        if cli.ocr {
            let t2 = Instant::now();
            match ocr::recognize_text(&img) {
                Ok(text) => {
                    println!(
                        "OCR extracted {} chars in {:.1} ms",
                        text.chars().count(),
                        t2.elapsed().as_secs_f64() * 1000.0
                    );
                }
                Err(e) => eprintln!("OCR skipped/error: {e}"),
            }
        }
        return Ok(());
    }

    // Strict single-instance IPC: forward to any already-running SnipRS instance cleanly.
    let mut start_with_snip = cli.snip_mode;
    if let Some(ref uri) = cli.uri {
        match integration::parse_protocol_uri(uri) {
            ProtocolAction::Snip(mode) => {
                if is_instance_running() {
                    if let Some(d) = cli.delay
                        && d > 0
                    {
                        std::thread::sleep(std::time::Duration::from_secs(u64::from(d)));
                    }
                    if try_notify_running_instance(mode_to_remote(mode)) {
                        return Ok(());
                    }
                }
                start_with_snip = Some(mode);
            }
            ProtocolAction::OpenEditor => {
                if try_notify_running_instance(REMOTE_SHOW_EDITOR) {
                    return Ok(());
                }
            }
        }
    } else if let Some(ref p) = cli.open {
        if try_open_in_running_instance(p) {
            return Ok(());
        }
    } else if let Some(mode) = start_with_snip {
        if is_instance_running() {
            if let Some(d) = cli.delay
                && d > 0
            {
                std::thread::sleep(std::time::Duration::from_secs(u64::from(d)));
            }
            if try_notify_running_instance(mode_to_remote(mode)) {
                return Ok(());
            }
        }
    } else if cli.tray {
        if is_instance_running() {
            return Ok(());
        }
    } else if try_notify_running_instance(REMOTE_SHOW_EDITOR) {
        return Ok(());
    }

    let mut initial_image = None;
    let mut initial_status = None;
    if let Some(ref p) = cli.open {
        match load_cli_image(p) {
            Ok(img) => {
                initial_status = Some(format!("Opened {}", p.display()));
                initial_image = Some(img);
            }
            Err(e) => {
                initial_status = Some(format!("Failed to open {}: {e}", p.display()));
            }
        }
    }

    run_editor(EditorLaunch {
        initial_image,
        start_in_tray: cli.tray,
        start_with_snip,
        delay_override: cli.delay,
        initial_status,
    })
}

fn main() {
    if let Err(e) = run() {
        attach_parent_console_if_available();
        eprintln!("SnipRS error: {e}");
        std::process::exit(1);
    }
}
