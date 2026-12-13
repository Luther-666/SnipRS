use std::fs;
use std::io::{ErrorKind, Write};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use windows::Win32::Foundation::{HANDLE, HWND, SYSTEMTIME, WAIT_FAILED, WAIT_OBJECT_0};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_OVERWRITEPROMPT,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Shell::{
    FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    IsWindowVisible, MSG, MsgWaitForMultipleObjects, PM_NOREMOVE, PeekMessageW, QS_SENDMESSAGE,
    SW_SHOWNORMAL,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::error::{SnipError, SnipResult};
use crate::image_buf::ImageBuf;

#[derive(Clone, Debug)]
pub struct AppConfig {
    pub auto_save: bool,
    pub quiet_shortcut: bool,
    pub delay_secs: u8,
    pub default_mode: u8,
    pub save_dir: PathBuf,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            auto_save: true,
            quiet_shortcut: true,
            delay_secs: 0,
            default_mode: 0,
            save_dir: default_screenshots_dir(),
        }
    }
}

impl AppConfig {
    pub fn load() -> Self {
        let mut cfg = Self::default();
        let path = config_file_path();
        if let Ok(content) = fs::read_to_string(&path) {
            for line in content.lines() {
                if let Some((k, v)) = line.split_once('=') {
                    let key = k.trim();
                    let val = v.trim();
                    match key {
                        "auto_save" => {
                            cfg.auto_save = val == "1" || val.eq_ignore_ascii_case("true")
                        }
                        "quiet_shortcut" => {
                            cfg.quiet_shortcut = val == "1" || val.eq_ignore_ascii_case("true")
                        }
                        "delay_secs" => {
                            if let Ok(n) = val.parse::<u8>() {
                                cfg.delay_secs = n.min(10);
                            }
                        }
                        "default_mode" => {
                            if let Ok(n) = val.parse::<u8>() {
                                cfg.default_mode = n.min(4);
                            }
                        }
                        "save_dir" if !val.is_empty() => cfg.save_dir = PathBuf::from(val),
                        _ => {}
                    }
                }
            }
        }
        cfg
    }

    pub fn save(&self) {
        let path = config_file_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let body = format!(
            "auto_save={}\nquiet_shortcut={}\ndelay_secs={}\ndefault_mode={}\nsave_dir={}\n",
            if self.auto_save { 1 } else { 0 },
            if self.quiet_shortcut { 1 } else { 0 },
            self.delay_secs,
            self.default_mode,
            self.save_dir.display()
        );
        let _ = fs::write(path, body);
    }
}

fn config_file_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("SnipRS").join("config.ini")
}

pub fn default_screenshots_dir() -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        PathBuf::from(profile).join("Pictures").join("Screenshots")
    } else {
        std::env::temp_dir().join("SnipRS")
    }
}

fn timestamped_stem() -> String {
    // SAFETY: GetLocalTime writes into a stack-allocated SYSTEMTIME struct.
    let st = unsafe { GetLocalTime() };
    format!(
        "SnipRS_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

pub fn timestamped_filename(ext: &str) -> String {
    format!("{}.{ext}", timestamped_stem())
}

pub fn auto_save_image(cfg: &AppConfig, img: &ImageBuf) -> SnipResult<PathBuf> {
    auto_save_png(&cfg.save_dir, &timestamped_stem(), img)
}

fn auto_save_png(dir: &Path, stem: &str, img: &ImageBuf) -> SnipResult<PathBuf> {
    let png = img.encode_png()?;
    fs::create_dir_all(dir)?;

    // Reserve each candidate atomically, even if two captures finish together.
    let mut path = dir.join(format!("{stem}.png"));
    let mut sequence = 1_u64;
    let mut file = loop {
        match fs::File::create_new(&path) {
            Ok(file) => break file,
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                sequence += 1;
                path = dir.join(format!("{stem}_{sequence}.png"));
            }
            Err(err) => return Err(err.into()),
        }
    };

    if let Err(err) = file.write_all(&png) {
        // Only the newly created candidate belongs to this autosave. Windows
        // permits deletion while this handle is open (FILE_SHARE_DELETE).
        let _ = fs::remove_file(&path);
        return Err(err.into());
    }
    Ok(path)
}

/// Show native Win32 Save File dialog for PNG / JPEG / BMP.
pub fn save_file_dialog(owner: HWND, default_dir: &Path) -> SnipResult<Option<PathBuf>> {
    let mut file_buf = vec![0u16; 1024];
    let default_name: Vec<u16> = timestamped_filename("png").encode_utf16().collect();
    let copy_len = default_name.len().min(file_buf.len() - 1);
    file_buf[..copy_len].copy_from_slice(&default_name[..copy_len]);

    let filter: Vec<u16> =
        "PNG Image (*.png)\0*.png\0JPEG Image (*.jpg)\0*.jpg;*.jpeg\0BMP Image (*.bmp)\0*.bmp\0\0"
            .encode_utf16()
            .collect();
    let init_dir: Vec<u16> = format!("{}\0", default_dir.display())
        .encode_utf16()
        .collect();
    let def_ext: Vec<u16> = "png\0".encode_utf16().collect();

    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrInitialDir: PCWSTR(init_dir.as_ptr()),
        lpstrDefExt: PCWSTR(def_ext.as_ptr()),
        Flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST,
        ..Default::default()
    };

    // SAFETY: All pointers in `ofn` remain valid for the duration of `GetSaveFileNameW`.
    let ok = unsafe { GetSaveFileNameW(&mut ofn) }.as_bool();
    if !ok {
        return Ok(None);
    }
    let nul = file_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(file_buf.len());
    let mut path = PathBuf::from(String::from_utf16_lossy(&file_buf[..nul]));
    if path.extension().is_none() {
        let ext = match ofn.nFilterIndex {
            2 => "jpg",
            3 => "bmp",
            _ => "png",
        };
        path.set_extension(ext);
    }
    Ok(Some(path))
}

/// Show native Win32 Open File dialog for PNG / JPEG / BMP.
pub fn open_file_dialog(owner: HWND) -> SnipResult<Option<PathBuf>> {
    let mut file_buf = vec![0u16; 1024];
    let filter: Vec<u16> = "Images (*.png;*.jpg;*.jpeg;*.bmp)\0*.png;*.jpg;*.jpeg;*.bmp\0PNG (*.png)\0*.png\0JPEG (*.jpg;*.jpeg)\0*.jpg;*.jpeg\0BMP (*.bmp)\0*.bmp\0\0"
        .encode_utf16()
        .collect();

    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST,
        ..Default::default()
    };

    // SAFETY: All pointers in `ofn` remain valid for the duration of `GetOpenFileNameW`.
    let ok = unsafe { GetOpenFileNameW(&mut ofn) }.as_bool();
    if !ok {
        return Ok(None);
    }
    let nul = file_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(file_buf.len());
    if nul == 0 {
        return Err(SnipError::Cancelled);
    }
    Ok(Some(PathBuf::from(String::from_utf16_lossy(
        &file_buf[..nul],
    ))))
}

#[derive(Clone, Debug)]
pub struct RecentSnip {
    pub path: PathBuf,
    pub file_name: String,
    pub size_bytes: u64,
    pub modified_secs: u64,
    pub modified_label: String,
}

fn is_supported_image_ext(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        e.eq_ignore_ascii_case("png")
            || e.eq_ignore_ascii_case("jpg")
            || e.eq_ignore_ascii_case("jpeg")
            || e.eq_ignore_ascii_case("bmp")
    })
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

fn systemtime_to_unix_secs(st: SYSTEMTIME) -> i64 {
    let days = days_from_civil(
        i64::from(st.wYear),
        u32::from(st.wMonth),
        u32::from(st.wDay),
    );
    days * 86_400 + i64::from(st.wHour) * 3_600 + i64::from(st.wMinute) * 60 + i64::from(st.wSecond)
}

fn local_utc_offset_secs() -> i64 {
    // SAFETY: GetSystemTime and GetLocalTime populate stack-allocated SYSTEMTIME structs.
    let (utc, local) = unsafe { (GetSystemTime(), GetLocalTime()) };
    let diff = systemtime_to_unix_secs(local) - systemtime_to_unix_secs(utc);
    // Round to nearest minute so a 1-second tick between the two calls never skews the offset.
    let rounded_mins = if diff >= 0 {
        (diff + 30) / 60
    } else {
        (diff - 30) / 60
    };
    rounded_mins * 60
}

fn format_timestamp_label(unix_secs: u64, tz_offset_secs: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let local_secs = i64::try_from(unix_secs)
        .unwrap_or(i64::MAX)
        .saturating_add(tz_offset_secs);
    let days = local_secs.div_euclid(86_400);
    let secs_of_day = local_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let (year, month, day) = civil_from_days(days);
    let month_name = MONTHS
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("Jan");
    format!("{day:02} {month_name} {year:04} {hour:02}:{minute:02}")
}

/// Scan `dir` (non-recursively) for `.png`, `.jpg`, `.jpeg`, `.bmp` files sorted newest-first.
/// Returns an empty list if `dir` is missing or unreadable.
pub fn list_recent_snips(dir: &Path, limit: usize) -> Vec<RecentSnip> {
    if limit == 0 {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let tz_offset_secs = local_utc_offset_secs();
    let mut items = Vec::new();

    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let path = entry.path();
        if !is_supported_image_ext(&path) {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let (modified_secs, modified_label) = match meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        {
            Some(dur) => {
                let secs = dur.as_secs();
                (secs, format_timestamp_label(secs, tz_offset_secs))
            }
            None => (0, "--".to_owned()),
        };

        items.push(RecentSnip {
            path,
            file_name,
            size_bytes: meta.len(),
            modified_secs,
            modified_label,
        });
    }

    items.sort_by(|a, b| {
        b.modified_secs
            .cmp(&a.modified_secs)
            .then_with(|| b.file_name.cmp(&a.file_name))
    });
    items.truncate(limit);
    items
}

struct ComStaGuard(bool);

impl ComStaGuard {
    fn init() -> Option<Self> {
        // SAFETY: Runs on a fresh worker thread with no prior COM/WinRT apartment, so
        // COINIT_APARTMENTTHREADED initializes a clean STA without RPC_E_CHANGED_MODE.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() { Some(Self(true)) } else { None }
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Paired with successful CoInitializeEx on this same STA worker thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn pick_save_folder_sta(owner_raw: isize) -> Option<PathBuf> {
    let _com = ComStaGuard::init()?;
    let owner = HWND(owner_raw as *mut core::ffi::c_void);
    // SAFETY: COM STA is active on this thread; `dlg` and `item` drop at block exit before
    // `_com` calls `CoUninitialize`, and `pwstr` is freed via `CoTaskMemFree`.
    unsafe {
        let dlg: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_PATHMUSTEXIST)
            .ok()?;
        dlg.SetTitle(w!("Select Screenshots Save Folder")).ok()?;
        if dlg.Show(owner).is_err() {
            return None;
        }
        let item = dlg.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        path_str.map(PathBuf::from)
    }
}

/// Show the native Windows folder picker (`IFileOpenDialog` with `FOS_PICKFOLDERS`) on a
/// short-lived dedicated STA thread so it never fails with `RPC_E_CHANGED_MODE` after WGC
/// initializes WinRT MTA on the UI thread.
pub fn pick_save_folder(owner: HWND) -> Option<PathBuf> {
    // Only attach an owner HWND when it is visible; when invoked from the Tray menu while the
    // Editor is hidden, a null owner avoids opening behind other windows.
    let owner_raw = if !owner.is_invalid()
        // SAFETY: Read-only visibility query on the caller-provided window handle.
        && unsafe { IsWindowVisible(owner) }.as_bool()
    {
        owner.0 as isize
    } else {
        0
    };

    let handle = std::thread::spawn(move || pick_save_folder_sta(owner_raw));
    let thread_handle = HANDLE(handle.as_raw_handle());

    // Dispatch inter-thread sent messages (e.g. WM_ENABLE / WM_NCACTIVATE / WM_CANCELMODE)
    // while waiting so modal ownership across threads never deadlocks or triggers ghosting.
    loop {
        // SAFETY: `thread_handle` borrows the valid OS thread handle owned by `handle`.
        let wait = unsafe {
            MsgWaitForMultipleObjects(Some(&[thread_handle]), false, 100, QS_SENDMESSAGE)
        };
        let mut msg = MSG::default();
        // SAFETY: `PM_NOREMOVE` delivers inter-thread sent messages without dequeuing posted input.
        unsafe {
            let _ = PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_NOREMOVE);
        }
        if wait == WAIT_OBJECT_0 || handle.is_finished() {
            break;
        }
        if wait == WAIT_FAILED {
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    handle.join().ok().flatten()
}

/// Ensure `dir` exists and open it in Windows File Explorer.
pub fn open_folder_in_explorer(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    let mut path_w: Vec<u16> = dir.as_os_str().encode_wide().collect();
    path_w.push(0);
    // SAFETY: `path_w` is NUL-terminated UTF-16 and stays alive across `ShellExecuteW`.
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            w!("explore"),
            PCWSTR(path_w.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("{prefix}_{}_{}", std::process::id(), seq));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp test dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_file_with_mtime(path: &Path, bytes: &[u8], unix_secs: u64) {
        let mut file = fs::File::create(path).expect("create test file");
        file.write_all(bytes).expect("write test bytes");
        file.set_modified(UNIX_EPOCH + Duration::from_secs(unix_secs))
            .expect("set test file mtime");
    }

    #[test]
    fn autosaves_in_the_same_second_keep_both_images() {
        let tmp = TempDirGuard::new("sniprs_same_second");
        let dir = tmp.path().join("captures");
        let stem = "SnipRS_2026-12-13_09-25-48";
        let first = ImageBuf::new_filled(3, 2, 255, 0, 0, 255).unwrap();
        let second = ImageBuf::new_filled(3, 2, 0, 0, 255, 255).unwrap();

        let a = auto_save_png(&dir, stem, &first).unwrap();
        let original = fs::read(&a).unwrap();
        let b = auto_save_png(&dir, stem, &second).unwrap();

        assert_eq!(a, dir.join(format!("{stem}.png")));
        assert_eq!(b, dir.join(format!("{stem}_2.png")));
        assert_eq!(fs::read(&a).unwrap(), original);
        assert_eq!(ImageBuf::load_from_path(&a).unwrap(), first);
        assert_eq!(ImageBuf::load_from_path(&b).unwrap(), second);
    }

    #[test]
    fn autosave_skips_existing_files_without_changing_their_contents() {
        let tmp = TempDirGuard::new("sniprs_existing");
        let dir = tmp.path();
        let stem = "SnipRS_2026-12-13_09-25-48";
        let base = dir.join(format!("{stem}.png"));
        let next = dir.join(format!("{stem}_2.png"));
        fs::write(&base, b"existing file").unwrap();
        fs::write(&next, b"existing numbered file").unwrap();
        let img = ImageBuf::new_filled(1, 1, 12, 34, 56, 255).unwrap();

        let saved = auto_save_png(dir, stem, &img).unwrap();

        assert_eq!(saved, dir.join(format!("{stem}_3.png")));
        assert_eq!(ImageBuf::load_from_path(&saved).unwrap(), img);
        assert_eq!(fs::read(base).unwrap(), b"existing file");
        assert_eq!(fs::read(next).unwrap(), b"existing numbered file");
    }

    #[test]
    fn recent_snips_lists_newest_first_and_filters_images() {
        let tmp = TempDirGuard::new("sniprs_recent_snips");
        let dir = tmp.path();

        write_file_with_mtime(&dir.join("alpha.png"), &[1u8; 10], 1_700_000_000);
        write_file_with_mtime(&dir.join("beta.JPG"), &[2u8; 20], 1_700_001_000);
        write_file_with_mtime(&dir.join("gamma.jpeg"), &[3u8; 15], 1_700_001_000);
        write_file_with_mtime(&dir.join("delta.BmP"), &[4u8; 30], 1_700_002_000);
        write_file_with_mtime(&dir.join("notes.txt"), b"ignore me", 1_700_005_000);
        write_file_with_mtime(&dir.join("anim.gif"), b"GIF89a", 1_700_006_000);

        let nested = dir.join("nested");
        fs::create_dir_all(&nested).expect("create nested dir");
        write_file_with_mtime(&nested.join("inside.png"), &[5u8; 12], 1_700_009_000);

        let items = list_recent_snips(dir, 10);
        let names: Vec<&str> = items.iter().map(|s| s.file_name.as_str()).collect();
        assert_eq!(
            names,
            vec!["delta.BmP", "gamma.jpeg", "beta.JPG", "alpha.png"]
        );
        assert_eq!(items[0].size_bytes, 30);
        assert_eq!(items[0].modified_secs, 1_700_002_000);
        assert_eq!(items[0].path, dir.join("delta.BmP"));
        assert!(items[0].modified_label.contains(':'));
        assert!(items[0].modified_label.contains("2023"));

        let limited = list_recent_snips(dir, 2);
        let limited_names: Vec<&str> = limited.iter().map(|s| s.file_name.as_str()).collect();
        assert_eq!(limited_names, vec!["delta.BmP", "gamma.jpeg"]);

        assert!(list_recent_snips(dir, 0).is_empty());
    }

    #[test]
    fn recent_snips_handles_missing_dir_gracefully() {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let missing =
            std::env::temp_dir().join(format!("sniprs_missing_dir_{}_{}", std::process::id(), seq));
        let _ = fs::remove_dir_all(&missing);
        assert!(list_recent_snips(&missing, 50).is_empty());
    }

    #[test]
    fn timestamp_label_formats_utc_and_offset_dates() {
        assert_eq!(format_timestamp_label(0, 0), "01 Jan 1970 00:00");
        // 2024-02-29 14:35:00 UTC (leap day)
        let leap_day_utc = 1_709_217_300;
        assert_eq!(format_timestamp_label(leap_day_utc, 0), "29 Feb 2024 14:35");
        assert_eq!(
            format_timestamp_label(leap_day_utc, 7 * 3_600),
            "29 Feb 2024 21:35"
        );
        assert_eq!(
            format_timestamp_label(leap_day_utc, -5 * 3_600),
            "29 Feb 2024 09:35"
        );
    }
}
