use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IPersistFile,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::UI::Shell::{
    FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellLinkW,
    SIGDN_FILESYSPATH, ShellExecuteW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, PostMessageW, SW_SHOWNORMAL, WM_APP, WM_CLOSE,
};
use windows::core::{Interface, PCWSTR, w};

pub const APP_NAME: &str = "SnipRS";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const SNIPRS_PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sniprs_payload.bin"));

const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\SnipRS";
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const REG_APPS_KEY: &str = "Software\\RegisteredApplications";
const CAPABILITIES_KEY: &str = "Software\\SnipRS\\Capabilities";
const FILE_ASSOCIATIONS: [&str; 4] = [".png", ".jpg", ".jpeg", ".bmp"];
const EDITOR_CLASS: PCWSTR = w!("SnipRS_EditorWindow");
const WM_REMOTE_ACTION: u32 = WM_APP + 11;
const REMOTE_EXIT: usize = 7;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug)]
pub struct InstallOptions {
    pub install_dir: PathBuf,
    pub start_menu_shortcut: bool,
    pub desktop_shortcut: bool,
    pub enable_autostart: bool,
    pub register_default_app: bool,
    pub launch_after: bool,
}

impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            install_dir: default_install_dir(),
            start_menu_shortcut: true,
            desktop_shortcut: false,
            enable_autostart: true,
            register_default_app: true,
            launch_after: true,
        }
    }
}

pub fn default_install_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA")
        && !local.trim().is_empty()
    {
        return PathBuf::from(local).join("Programs").join(APP_NAME);
    }
    if let Ok(profile) = std::env::var("USERPROFILE")
        && !profile.trim().is_empty()
    {
        return PathBuf::from(profile)
            .join("AppData")
            .join("Local")
            .join("Programs")
            .join(APP_NAME);
    }
    PathBuf::from(r"C:\SnipRS")
}

pub fn start_menu_shortcut_path() -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    if appdata.trim().is_empty() {
        return None;
    }
    Some(
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("SnipRS.lnk"),
    )
}

pub fn desktop_shortcut_path() -> Option<PathBuf> {
    let profile = std::env::var("USERPROFILE").ok()?;
    if profile.trim().is_empty() {
        return None;
    }
    Some(PathBuf::from(profile).join("Desktop").join("SnipRS.lnk"))
}

pub fn detect_installed_dir() -> Option<PathBuf> {
    if let Some(loc) = reg_read_sz(UNINSTALL_KEY, "InstallLocation")
        && !loc.trim().is_empty()
    {
        return Some(PathBuf::from(loc));
    }
    if let Ok(exe) = std::env::current_exe()
        && exe
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("uninstall.exe"))
        && let Some(parent) = exe.parent()
    {
        return Some(parent.to_path_buf());
    }
    let def = default_install_dir();
    if def.join("sniprs.exe").is_file() {
        return Some(def);
    }
    None
}

pub fn has_valid_payload() -> bool {
    SNIPRS_PAYLOAD.len() >= 64 * 1024 && SNIPRS_PAYLOAD.starts_with(b"MZ")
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

struct ComGuard(bool);

impl ComGuard {
    fn init() -> Self {
        // SAFETY: Initializes single-threaded COM apartment for ShellLink / FileOpenDialog.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Paired with successful CoInitializeEx on this thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn reg_set_sz(subkey: &str, value_name: Option<&str>, data: &str) -> Result<(), String> {
    let sub_w = to_wide_nul(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: Per-user HKCU key creation (no elevation needed).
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
        return Err(format!("RegCreateKeyExW({subkey}) failed: {:?}", status));
    }
    let _guard = OwnedRegKey(hkey);

    let val_w = value_name.map(to_wide_nul);
    let data_w = to_wide_nul(data);
    // SAFETY: `data_w` is a contiguous NUL-terminated UTF-16 slice.
    let bytes =
        unsafe { std::slice::from_raw_parts(data_w.as_ptr().cast::<u8>(), data_w.len() * 2) };
    // SAFETY: `hkey` is open with KEY_WRITE.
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
        return Err(format!("RegSetValueExW({subkey}) failed: {:?}", set_status));
    }
    Ok(())
}

fn reg_set_dword(subkey: &str, value_name: &str, data: u32) -> Result<(), String> {
    let sub_w = to_wide_nul(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: Per-user HKCU key creation.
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
        return Err(format!("RegCreateKeyExW({subkey}) failed: {:?}", status));
    }
    let _guard = OwnedRegKey(hkey);

    let val_w = to_wide_nul(value_name);
    let bytes = data.to_le_bytes();
    // SAFETY: `hkey` is open with KEY_WRITE and `bytes` is 4-byte REG_DWORD.
    let set_status =
        unsafe { RegSetValueExW(hkey, PCWSTR(val_w.as_ptr()), 0, REG_DWORD, Some(&bytes)) };
    if set_status.is_err() {
        return Err(format!("RegSetValueExW({subkey}) failed: {:?}", set_status));
    }
    Ok(())
}

fn reg_read_sz(subkey: &str, value_name: &str) -> Option<String> {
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
        return None;
    }
    let _guard = OwnedRegKey(hkey);

    let val_w = to_wide_nul(value_name);
    let mut kind = REG_VALUE_TYPE::default();
    let mut byte_len: u32 = 0;
    // SAFETY: Query required buffer size first.
    let q1 = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut byte_len),
        )
    };
    if q1.is_err() || kind != REG_SZ || byte_len < 2 {
        return None;
    }

    let mut buf = vec![0u8; byte_len as usize];
    // SAFETY: Reads UTF-16 registry string into exact-sized buffer.
    let q2 = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr()),
            Some(&mut byte_len),
        )
    };
    if q2.is_err() {
        return None;
    }
    let words: Vec<u16> = buf
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .take_while(|&w| w != 0)
        .collect();
    String::from_utf16(&words).ok()
}

fn reg_delete_value(subkey: &str, value_name: &str) {
    let sub_w = to_wide_nul(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: Opens HKCU key to delete SnipRS value.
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
        // SAFETY: Removes only our SnipRS registry value.
        unsafe {
            let _ = RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr()));
        }
    }
}

fn reg_delete_tree(subkey: &str) {
    let sub_w = to_wide_nul(subkey);
    // SAFETY: Removes only SnipRS-owned subkeys under HKCU.
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(sub_w.as_ptr()));
    }
}

fn find_editor_window() -> Option<HWND> {
    // SAFETY: Queries top-level window handle by static NUL-terminated class name.
    unsafe { FindWindowW(EDITOR_CLASS, None) }
        .ok()
        .filter(|h| !h.is_invalid())
}

/// Gracefully closes any running SnipRS instance so its binary is not file-locked.
/// Sends `WM_REMOTE_ACTION(REMOTE_EXIT)` first for v0.2.0+ (where `WM_CLOSE` hides to tray),
/// falling back to `WM_CLOSE` after ~1s for older v0.1.0 builds.
pub fn stop_running_sniprs() {
    let Some(mut target_hwnd) = find_editor_window() else {
        return;
    };

    let mut target_since = Instant::now();
    let deadline = target_since + Duration::from_secs(3);
    let mut sent_close_fallback = false;

    // SAFETY: Posts SnipRS exit command to the discovered SnipRS window.
    unsafe {
        let _ = PostMessageW(
            target_hwnd,
            WM_REMOTE_ACTION,
            WPARAM(REMOTE_EXIT),
            LPARAM(0),
        );
    }

    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(80));
        let Some(current) = find_editor_window() else {
            std::thread::sleep(Duration::from_millis(120));
            break;
        };

        if current != target_hwnd {
            target_hwnd = current;
            target_since = Instant::now();
            sent_close_fallback = false;
            // SAFETY: Posts SnipRS exit command to the next remaining SnipRS window.
            unsafe {
                let _ = PostMessageW(
                    target_hwnd,
                    WM_REMOTE_ACTION,
                    WPARAM(REMOTE_EXIT),
                    LPARAM(0),
                );
            }
        } else if !sent_close_fallback && target_since.elapsed() >= Duration::from_secs(1) {
            sent_close_fallback = true;
            // SAFETY: Falls back to standard WM_CLOSE for older v0.1.0 SnipRS builds.
            unsafe {
                let _ = PostMessageW(target_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn create_shortcut(
    lnk_path: &Path,
    target_exe: &Path,
    work_dir: &Path,
    description: &str,
) -> Result<(), String> {
    let _com = ComGuard::init();
    if let Some(parent) = lnk_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create shortcut folder: {e}"))?;
    }

    let target_w = to_wide_nul(&target_exe.display().to_string());
    let dir_w = to_wide_nul(&work_dir.display().to_string());
    let desc_w = to_wide_nul(description);
    let lnk_w = to_wide_nul(&lnk_path.display().to_string());

    // SAFETY: Standard Windows COM IShellLinkW + IPersistFile shortcut creation.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("CoCreateInstance(ShellLink) failed: {e}"))?;
        link.SetPath(PCWSTR(target_w.as_ptr()))
            .map_err(|e| format!("IShellLinkW::SetPath failed: {e}"))?;
        link.SetWorkingDirectory(PCWSTR(dir_w.as_ptr()))
            .map_err(|e| format!("IShellLinkW::SetWorkingDirectory failed: {e}"))?;
        link.SetDescription(PCWSTR(desc_w.as_ptr()))
            .map_err(|e| format!("IShellLinkW::SetDescription failed: {e}"))?;
        link.SetIconLocation(PCWSTR(target_w.as_ptr()), 0)
            .map_err(|e| format!("IShellLinkW::SetIconLocation failed: {e}"))?;

        let persist: IPersistFile = link
            .cast()
            .map_err(|e| format!("QueryInterface(IPersistFile) failed: {e}"))?;
        persist
            .Save(PCWSTR(lnk_w.as_ptr()), true)
            .map_err(|e| format!("IPersistFile::Save failed: {e}"))?;
    }
    Ok(())
}

fn register_default_app_for(exe_path: &Path) -> Result<(), String> {
    let exe_str = exe_path.display().to_string();
    let icon_val = format!("\"{exe_str}\",0");
    let uri_cmd = format!("\"{exe_str}\" --uri \"%1\"");
    let open_cmd = format!("\"{exe_str}\" --open \"%1\"");

    reg_set_sz(CAPABILITIES_KEY, Some("ApplicationName"), APP_NAME)?;
    reg_set_sz(
        CAPABILITIES_KEY,
        Some("ApplicationDescription"),
        "Ultra-lightweight native Rust Snipping Tool (<3 MB idle RAM)",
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

    reg_set_sz(REG_APPS_KEY, Some(APP_NAME), CAPABILITIES_KEY)?;
    Ok(())
}

fn unregister_default_app() {
    reg_delete_value(REG_APPS_KEY, APP_NAME);
    reg_delete_tree("Software\\SnipRS");
    reg_delete_tree("Software\\Classes\\SnipRS.ScreenClip");
    reg_delete_tree("Software\\Classes\\SnipRS.ScreenSketch");
    reg_delete_tree("Software\\Classes\\SnipRS.Image");
}

fn write_file_with_retry(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut last_err = None;
    for attempt in 0..8 {
        match std::fs::write(path, bytes) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < 7 {
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
        }
    }
    Err(format!(
        "failed to write {}: {}",
        path.display(),
        last_err.map_or_else(|| "unknown error".to_owned(), |e| e.to_string())
    ))
}

/// Returns true only if `dir` looks like a safe application folder (never a drive root or profile root).
pub fn is_safe_install_dir(dir: &Path) -> bool {
    let s = dir.to_string_lossy();
    let trimmed = s.trim().trim_end_matches(['\\', '/']);
    if trimmed.len() <= 3 {
        return false;
    }
    if dir.parent().is_none() {
        return false;
    }
    if let Ok(profile) = std::env::var("USERPROFILE")
        && trimmed.eq_ignore_ascii_case(profile.trim_end_matches(['\\', '/']))
    {
        return false;
    }
    if let Ok(windir) = std::env::var("SystemRoot")
        && trimmed.eq_ignore_ascii_case(windir.trim_end_matches(['\\', '/']))
    {
        return false;
    }
    true
}

pub fn install_sniprs(opts: &InstallOptions) -> Result<PathBuf, String> {
    if !has_valid_payload() {
        return Err(
            "Installer was built without an embedded sniprs.exe payload. Run `cargo build --release -p sniprs` first, then rebuild `sniprs-setup`."
                .to_owned(),
        );
    }
    if !is_safe_install_dir(&opts.install_dir) {
        return Err(format!(
            "Invalid installation folder: {}",
            opts.install_dir.display()
        ));
    }

    stop_running_sniprs();

    std::fs::create_dir_all(&opts.install_dir)
        .map_err(|e| format!("failed to create {}: {e}", opts.install_dir.display()))?;

    let target_exe = opts.install_dir.join("sniprs.exe");
    write_file_with_retry(&target_exe, SNIPRS_PAYLOAD)?;

    let uninstaller_exe = opts.install_dir.join("uninstall.exe");
    if let Ok(self_exe) = std::env::current_exe()
        && !paths_equal_ci(&self_exe, &uninstaller_exe)
    {
        let _ = std::fs::copy(&self_exe, &uninstaller_exe);
    }

    // Register in Windows Apps & Features / Add or Remove Programs (per-user HKCU)
    let install_loc = opts.install_dir.display().to_string();
    let exe_str = target_exe.display().to_string();
    let uninst_str = uninstaller_exe.display().to_string();
    let total_kb = ((SNIPRS_PAYLOAD.len() as u64)
        + std::fs::metadata(&uninstaller_exe)
            .map(|m| m.len())
            .unwrap_or(0))
    .div_ceil(1024) as u32;

    reg_set_sz(UNINSTALL_KEY, Some("DisplayName"), APP_NAME)?;
    reg_set_sz(UNINSTALL_KEY, Some("DisplayVersion"), APP_VERSION)?;
    reg_set_sz(UNINSTALL_KEY, Some("Publisher"), APP_NAME)?;
    reg_set_sz(UNINSTALL_KEY, Some("InstallLocation"), &install_loc)?;
    reg_set_sz(
        UNINSTALL_KEY,
        Some("DisplayIcon"),
        &format!("\"{exe_str}\",0"),
    )?;
    reg_set_sz(
        UNINSTALL_KEY,
        Some("UninstallString"),
        &format!("\"{uninst_str}\" --uninstall"),
    )?;
    reg_set_sz(
        UNINSTALL_KEY,
        Some("QuietUninstallString"),
        &format!("\"{uninst_str}\" --uninstall --silent"),
    )?;
    reg_set_dword(UNINSTALL_KEY, "EstimatedSize", total_kb.max(700))?;
    reg_set_dword(UNINSTALL_KEY, "NoModify", 1)?;
    reg_set_dword(UNINSTALL_KEY, "NoRepair", 1)?;

    if opts.start_menu_shortcut
        && let Some(lnk) = start_menu_shortcut_path()
    {
        create_shortcut(
            &lnk,
            &target_exe,
            &opts.install_dir,
            "SnipRS — Ultra-Lightweight Native Rust Snipping Tool",
        )?;
    }

    if opts.desktop_shortcut
        && let Some(lnk) = desktop_shortcut_path()
    {
        create_shortcut(
            &lnk,
            &target_exe,
            &opts.install_dir,
            "SnipRS — Ultra-Lightweight Native Rust Snipping Tool",
        )?;
    }

    if opts.register_default_app {
        register_default_app_for(&target_exe)?;
    }

    if opts.enable_autostart {
        let cmd = format!("\"{exe_str}\" --tray");
        reg_set_sz(RUN_KEY, Some(APP_NAME), &cmd)?;
    }

    if opts.launch_after {
        let _ = Command::new(&target_exe).arg("--tray").spawn();
    }

    Ok(target_exe)
}

pub fn uninstall_sniprs(install_dir: &Path) -> Result<(), String> {
    stop_running_sniprs();

    reg_delete_tree(UNINSTALL_KEY);
    reg_delete_value(RUN_KEY, APP_NAME);
    unregister_default_app();

    if let Some(lnk) = start_menu_shortcut_path() {
        let _ = std::fs::remove_file(lnk);
    }
    if let Some(lnk) = desktop_shortcut_path() {
        let _ = std::fs::remove_file(lnk);
    }

    let sniprs_exe = install_dir.join("sniprs.exe");
    if sniprs_exe.is_file() {
        let _ = std::fs::remove_file(&sniprs_exe);
    }

    let uninst_exe = install_dir.join("uninstall.exe");
    let self_exe = std::env::current_exe().ok();
    let running_from_self = self_exe
        .as_deref()
        .is_some_and(|s| paths_equal_ci(s, &uninst_exe));

    if running_from_self && is_safe_install_dir(install_dir) {
        // Schedule self-delete of uninstall.exe and empty install_dir right after exit.
        let uninst_str = uninst_exe.display().to_string();
        let dir_str = install_dir.display().to_string();
        let script = format!(
            "ping 127.0.0.1 -n 2 >NUL & del /F /Q \"{uninst_str}\" >NUL 2>&1 & rmdir \"{dir_str}\" >NUL 2>&1"
        );
        let _ = Command::new("cmd.exe")
            .args(["/C", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    } else {
        if uninst_exe.is_file() {
            let _ = std::fs::remove_file(&uninst_exe);
        }
        if is_safe_install_dir(install_dir) {
            let _ = std::fs::remove_dir(install_dir);
        }
    }

    Ok(())
}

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

pub fn pick_install_folder(owner: HWND) -> Option<PathBuf> {
    let _com = ComGuard::init();
    // SAFETY: Standard COM IFileOpenDialog with FOS_PICKFOLDERS.
    unsafe {
        let dlg: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_PATHMUSTEXIST)
            .ok()?;
        dlg.SetTitle(w!("Select SnipRS Installation Folder")).ok()?;
        if dlg.Show(owner).is_err() {
            return None;
        }
        let item = dlg.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        let chosen = PathBuf::from(path_str?);
        let tail_is_sniprs = chosen
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(APP_NAME));
        Some(if tail_is_sniprs {
            chosen
        } else {
            chosen.join(APP_NAME)
        })
    }
}

fn paths_equal_ci(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsafe_root_install_dirs() {
        assert!(!is_safe_install_dir(Path::new(r"C:\")));
        assert!(!is_safe_install_dir(Path::new(r"D:")));
        assert!(is_safe_install_dir(Path::new(
            r"C:\Users\Test\AppData\Local\Programs\SnipRS"
        )));
    }

    #[test]
    fn default_install_dir_ends_with_sniprs() {
        let d = default_install_dir();
        assert_eq!(d.file_name().and_then(|n| n.to_str()), Some(APP_NAME));
    }

    #[test]
    fn remote_exit_protocol_and_file_associations_match_v020_spec() {
        assert_eq!(REMOTE_EXIT, 7);
        assert_eq!(WM_REMOTE_ACTION, WM_APP + 11);
        assert_eq!(FILE_ASSOCIATIONS, [".png", ".jpg", ".jpeg", ".bmp"]);
        assert!(!is_safe_install_dir(Path::new("")));
        assert!(!is_safe_install_dir(Path::new(r"C:\")));
    }
}
