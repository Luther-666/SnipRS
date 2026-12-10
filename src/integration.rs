use std::path::PathBuf;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, w};

use crate::error::{SnipError, SnipResult};
use crate::overlay::SnipMode;

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const REG_APPS_KEY: &str = "Software\\RegisteredApplications";
const CAPABILITIES_KEY: &str = "Software\\SnipRS\\Capabilities";
const FILE_ASSOCIATIONS: [&str; 4] = [".png", ".jpg", ".jpeg", ".bmp"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolAction {
    Snip(SnipMode),
    OpenEditor,
}

/// Parse `ms-screenclip:` or `ms-screensketch:` URI passed by Windows Default Apps.
pub fn parse_protocol_uri(uri: &str) -> ProtocolAction {
    let lower = uri.trim().to_ascii_lowercase();
    if lower.starts_with("ms-screenclip:") {
        if lower.contains("mode=window") {
            ProtocolAction::Snip(SnipMode::Window)
        } else if lower.contains("mode=freeform") {
            ProtocolAction::Snip(SnipMode::Freeform)
        } else if lower.contains("mode=full") {
            ProtocolAction::Snip(SnipMode::Fullscreen)
        } else if lower.contains("mode=color") {
            ProtocolAction::Snip(SnipMode::ColorPicker)
        } else {
            ProtocolAction::Snip(SnipMode::Rect)
        }
    } else if lower.starts_with("ms-screensketch:") {
        ProtocolAction::OpenEditor
    } else {
        ProtocolAction::Snip(SnipMode::Rect)
    }
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

struct OwnedRegKey(HKEY);

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Paired with RegCreateKeyExW / RegOpenKeyExW.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn reg_set_sz(subkey: &str, value_name: Option<&str>, data: &str) -> SnipResult<()> {
    let sub_w = to_wide_nul(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: Standard HKCU per-user registry key creation (no elevation required).
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub_w.as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_err() {
        return Err(SnipError::Win32("RegCreateKeyExW", status.0));
    }
    let _guard = OwnedRegKey(hkey);

    let val_w = value_name.map(to_wide_nul);
    let data_w = to_wide_nul(data);
    let bytes: &[u8] =
        // SAFETY: `data_w` is a valid contiguous slice of UTF-16 code units including NUL.
        unsafe { std::slice::from_raw_parts(data_w.as_ptr().cast::<u8>(), data_w.len() * 2) };

    // SAFETY: `hkey` is an open HKCU key with KEY_WRITE access.
    let set_status = unsafe {
        RegSetValueExW(
            hkey,
            val_w
                .as_ref()
                .map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr())),
            0,
            REG_SZ,
            Some(bytes),
        )
    };
    if set_status.is_err() {
        return Err(SnipError::Win32("RegSetValueExW", set_status.0));
    }
    Ok(())
}

fn reg_value_exists(subkey: &str, value_name: &str) -> bool {
    let sub_w = to_wide_nul(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: Read-only HKCU key open.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub_w.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if status.is_err() {
        return false;
    }
    let _guard = OwnedRegKey(hkey);
    let val_w = to_wide_nul(value_name);
    // SAFETY: Query value existence without allocating output buffer.
    unsafe { RegQueryValueExW(hkey, PCWSTR(val_w.as_ptr()), None, None, None, None) }.is_ok()
}

fn reg_delete_value(subkey: &str, value_name: &str) {
    let sub_w = to_wide_nul(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: Opens HKCU key to remove our own per-user registration value.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub_w.as_ptr()),
            0,
            KEY_WRITE,
            &mut hkey,
        )
    };
    if status.is_ok() {
        let _guard = OwnedRegKey(hkey);
        let val_w = to_wide_nul(value_name);
        // SAFETY: Deletes only our own value under HKCU.
        unsafe {
            let _ = RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr()));
        }
    }
}

fn reg_delete_tree(subkey: &str) {
    let sub_w = to_wide_nul(subkey);
    // SAFETY: Removes only our own SnipRS ProgID/Capabilities trees under HKCU.
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(sub_w.as_ptr()));
    }
}

fn current_exe_path() -> SnipResult<PathBuf> {
    std::env::current_exe().map_err(SnipError::Io)
}

/// Register SnipRS in Windows "Default Apps" (`HKCU\Software\RegisteredApplications`)
/// for `ms-screenclip:`, `ms-screensketch:`, `.png`, `.jpg`, `.jpeg`, and `.bmp`.
/// Uses only documented per-user HKCU keys — zero admin rights and zero system modification.
pub fn register_default_app() -> SnipResult<PathBuf> {
    let exe = current_exe_path()?;
    let exe_str = exe.display().to_string();
    let icon_val = format!("\"{exe_str}\",0");
    let uri_cmd = format!("\"{exe_str}\" --uri \"%1\"");
    let open_cmd = format!("\"{exe_str}\" --open \"%1\"");

    // 1. Capabilities metadata
    reg_set_sz(CAPABILITIES_KEY, Some("ApplicationName"), "SnipRS")?;
    reg_set_sz(
        CAPABILITIES_KEY,
        Some("ApplicationDescription"),
        "Ultra-lightweight native Rust Snipping Tool (replaces Snipping Tool with <3 MB idle RAM)",
    )?;
    reg_set_sz(
        &format!("{CAPABILITIES_KEY}\\URLAssociations"),
        Some("ms-screenclip"),
        "SnipRS.ScreenClip",
    )?;
    reg_set_sz(
        &format!("{CAPABILITIES_KEY}\\URLAssociations"),
        Some("ms-screensketch"),
        "SnipRS.ScreenSketch",
    )?;
    for ext in FILE_ASSOCIATIONS {
        reg_set_sz(
            &format!("{CAPABILITIES_KEY}\\FileAssociations"),
            Some(ext),
            "SnipRS.Image",
        )?;
    }

    // 2. Register ProgIDs under HKCU\Software\Classes
    for (prog_id, friendly, cmd, is_url) in [
        (
            "SnipRS.ScreenClip",
            "URL:SnipRS ScreenClip Protocol",
            &uri_cmd,
            true,
        ),
        (
            "SnipRS.ScreenSketch",
            "URL:SnipRS ScreenSketch Protocol",
            &uri_cmd,
            true,
        ),
        ("SnipRS.Image", "SnipRS Image", &open_cmd, false),
    ] {
        let base = format!("Software\\Classes\\{prog_id}");
        reg_set_sz(&base, None, friendly)?;
        if is_url {
            reg_set_sz(&base, Some("URL Protocol"), "")?;
        }
        reg_set_sz(&format!("{base}\\DefaultIcon"), None, &icon_val)?;
        reg_set_sz(&format!("{base}\\shell\\open\\command"), None, cmd)?;
    }

    // 3. Register under HKCU\Software\RegisteredApplications so Windows Settings -> Default Apps lists SnipRS
    reg_set_sz(REG_APPS_KEY, Some("SnipRS"), CAPABILITIES_KEY)?;

    Ok(exe)
}

/// Remove SnipRS from Windows Default Apps per-user registry entries.
pub fn unregister_default_app() {
    reg_delete_value(REG_APPS_KEY, "SnipRS");
    reg_delete_tree("Software\\SnipRS");
    reg_delete_tree("Software\\Classes\\SnipRS.ScreenClip");
    reg_delete_tree("Software\\Classes\\SnipRS.ScreenSketch");
    reg_delete_tree("Software\\Classes\\SnipRS.Image");
}

pub fn is_registered_default_app() -> bool {
    reg_value_exists(REG_APPS_KEY, "SnipRS")
}

/// Enable or disable starting `SnipRS --tray` automatically at Windows login (per-user HKCU Run key).
pub fn set_autostart(enable: bool) -> SnipResult<()> {
    if enable {
        let exe = current_exe_path()?;
        let cmd = format!("\"{}\" --tray", exe.display());
        reg_set_sz(RUN_KEY, Some("SnipRS"), &cmd)?;
    } else {
        reg_delete_value(RUN_KEY, "SnipRS");
    }
    Ok(())
}

pub fn is_autostart_enabled() -> bool {
    reg_value_exists(RUN_KEY, "SnipRS")
}

/// Open Windows Settings -> Apps -> Default Apps directly.
pub fn open_default_apps_settings() {
    // SAFETY: Standard ShellExecuteW opening Windows Settings URI.
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            w!("open"),
            w!("ms-settings:defaultapps"),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ms_screenclip_and_screensketch_uris() {
        assert_eq!(
            parse_protocol_uri("ms-screenclip:capture?mode=default"),
            ProtocolAction::Snip(SnipMode::Rect)
        );
        assert_eq!(
            parse_protocol_uri("ms-screenclip:capture?mode=window"),
            ProtocolAction::Snip(SnipMode::Window)
        );
        assert_eq!(
            parse_protocol_uri("ms-screenclip:capture?mode=freeform"),
            ProtocolAction::Snip(SnipMode::Freeform)
        );
        assert_eq!(
            parse_protocol_uri("ms-screenclip:capture?mode=fullscreen"),
            ProtocolAction::Snip(SnipMode::Fullscreen)
        );
        assert_eq!(
            parse_protocol_uri("ms-screensketch:edit?isTemporary=true"),
            ProtocolAction::OpenEditor
        );
    }

    #[test]
    fn default_app_file_associations_include_png_jpeg_and_bmp() {
        assert_eq!(FILE_ASSOCIATIONS, [".png", ".jpg", ".jpeg", ".bmp"]);
    }
}
