use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_OVERWRITEPROMPT,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::core::{PCWSTR, PWSTR};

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

pub fn timestamped_filename(ext: &str) -> String {
    // SAFETY: GetLocalTime writes into a stack-allocated SYSTEMTIME struct.
    let st = unsafe { GetLocalTime() };
    format!(
        "SnipRS_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}.{}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, ext
    )
}

pub fn auto_save_image(cfg: &AppConfig, img: &ImageBuf) -> SnipResult<PathBuf> {
    fs::create_dir_all(&cfg.save_dir)?;
    let path = cfg.save_dir.join(timestamped_filename("png"));
    img.save_to_path(&path)?;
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

/// Show native Win32 Open File dialog for PNG / BMP.
pub fn open_file_dialog(owner: HWND) -> SnipResult<Option<PathBuf>> {
    let mut file_buf = vec![0u16; 1024];
    let filter: Vec<u16> =
        "Images (*.png;*.bmp)\0*.png;*.bmp\0PNG (*.png)\0*.png\0BMP (*.bmp)\0*.bmp\0\0"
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
