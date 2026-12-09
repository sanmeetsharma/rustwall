use crate::config::{AppConfig, FitMode};
use crate::library::WallpaperEntry;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, Shell_NotifyIconW, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreateIconIndirect, CreatePopupMenu, DestroyMenu,
    GetCursorPos, PostMessageW, SetForegroundWindow, TrackPopupMenuEx, HICON, HMENU, ICONINFO,
    LR_DEFAULTCOLOR, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, WM_APP, WM_NULL,
};

pub const WM_TRAY_CALLBACK: u32 = WM_APP + 1;

pub const CMD_WALLPAPER_BASE: u16 = 1000;
pub const CMD_WALLPAPER_MAX: u16 = 1999;
pub const CMD_OPEN_FOLDER: u16 = 2001;
pub const CMD_RELOAD: u16 = 2002;
pub const CMD_DOWNLOAD_UI: u16 = 2005;
pub const CMD_BROWSE_STEAM: u16 = 2006;
pub const CMD_OPEN_DOWNLOADS: u16 = 2007;
pub const CMD_TOGGLE_PAUSE: u16 = 2003;
pub const CMD_TOGGLE_MUTE: u16 = 2004;
pub const CMD_FPS_30: u16 = 2010;
pub const CMD_FPS_60: u16 = 2011;
pub const CMD_FPS_VSYNC: u16 = 2012;
pub const CMD_FIT_COVER: u16 = 2020;
pub const CMD_FIT_CONTAIN: u16 = 2021;
pub const CMD_FIT_STRETCH: u16 = 2022;
pub const CMD_TOGGLE_LOW_MEM: u16 = 2030;
pub const CMD_TOGGLE_PAUSE_FULLSCREEN: u16 = 2031;
pub const CMD_TOGGLE_PAUSE_BATTERY: u16 = 2032;
pub const CMD_TOGGLE_STARTUP: u16 = 2033;
pub const CMD_SHOW_STATS: u16 = 2040;
pub const CMD_CHECK_UPDATE: u16 = 2041;
pub const CMD_EXIT: u16 = 2099;

const TRAY_UID: u32 = 1;

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

const EMBEDDED_ICO: &[u8] = include_bytes!("../assets/rustwall.ico");

pub fn create_app_icon() -> HICON {
    if let Some(ico) = load_icon_from_ico_bytes(EMBEDDED_ICO, 32) {
        return ico;
    }
    create_procedural_icon()
}

fn load_icon_from_ico_bytes(ico: &[u8], desired_px: u8) -> Option<HICON> {
    if ico.len() < 6 {
        return None;
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if ico.len() < 6 + count * 16 {
        return None;
    }
    let mut best: Option<(u32, usize, usize)> = None;
    for i in 0..count {
        let base = 6 + i * 16;
        let w = if ico[base] == 0 { 256u32 } else { ico[base] as u32 };
        let size = u32::from_le_bytes([ico[base + 8], ico[base + 9], ico[base + 10], ico[base + 11]]) as usize;
        let off = u32::from_le_bytes([ico[base + 12], ico[base + 13], ico[base + 14], ico[base + 15]]) as usize;
        if off.checked_add(size).map(|end| end <= ico.len()).unwrap_or(false) {
            let diff = w.abs_diff(desired_px as u32);
            if best.map(|(bd, _, _)| diff < bd).unwrap_or(true) {
                best = Some((diff, off, size));
            }
        }
    }
    let (_, off, size) = best?;
    unsafe {
        CreateIconFromResourceEx(
            &ico[off..off + size],
            true,
            0x0003_0000,
            desired_px as i32,
            desired_px as i32,
            LR_DEFAULTCOLOR,
        )
        .ok()
        .filter(|h| !h.0.is_null())
    }
}

pub fn create_procedural_icon() -> HICON {
    const W: i32 = 32;
    const H: i32 = 32;
    let mut pixels = vec![0u8; (W * H * 4) as usize];
    for y in 0..H {
        for x in 0..W {
            let fx = (x as f32 + 0.5) / W as f32 * 2.0 - 1.0;
            let fy = (y as f32 + 0.5) / H as f32 * 2.0 - 1.0;
            let r = (fx * fx + fy * fy).sqrt();
            let idx = ((y * W + x) * 4) as usize;
            if r <= 0.92 {
                // Dark indigo core with glowing violet-amber ring
                let t = ((fx - fy) * 0.5 + 0.5).clamp(0.0, 1.0);
                let ring = (-((r - 0.62) / 0.16).powi(2)).exp();
                let cr = (30.0 + 185.0 * t * ring + 70.0 * ring).min(255.0) as u8;
                let cg = (18.0 + 95.0 * (1.0 - t * 0.4) * ring + 35.0 * ring).min(255.0) as u8;
                let cb = (56.0 + 170.0 * (1.0 - t) * ring + 140.0 * (1.0 - r)).min(255.0) as u8;
                let alpha = if r > 0.84 {
                    (((0.92 - r) / 0.08).clamp(0.0, 1.0) * 255.0) as u8
                } else {
                    255
                };
                // BGRA
                pixels[idx] = cb;
                pixels[idx + 1] = cg;
                pixels[idx + 2] = cr;
                pixels[idx + 3] = alpha;
            }
        }
    }

    unsafe {
        let color_bmp = CreateBitmap(W, H, 1, 32, Some(pixels.as_ptr() as *const _));
        let mask_bytes = vec![0u8; (W * H / 8) as usize];
        let mask_bmp = CreateBitmap(W, H, 1, 1, Some(mask_bytes.as_ptr() as *const _));
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&ii).unwrap_or_default();
        let hdc = CreateCompatibleDC(None);
        let _ = DeleteDC(hdc);
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
        icon
    }
}

pub struct TrayIcon {
    hwnd: HWND,
    icon: HICON,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, icon: HICON) -> Self {
        let mut t = Self {
            hwnd,
            icon,
            added: false,
        };
        t.add("RustWall Live Wallpaper");
        t
    }

    fn make_nid(&self, tip: &str) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_CALLBACK,
            hIcon: self.icon,
            ..Default::default()
        };
        let wide: Vec<u16> = OsStr::new(tip).encode_wide().take(127).collect();
        for (i, ch) in wide.into_iter().enumerate() {
            nid.szTip[i] = ch;
        }
        nid
    }

    pub fn add(&mut self, tip: &str) {
        unsafe {
            let nid = self.make_nid(tip);
            if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                self.added = true;
                return;
            }
            // Clear any stale icon entry with the same HWND/UID and retry once
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                self.added = true;
            }
        }
    }

    pub fn update_tip(&self, tip: &str) {
        if !self.added {
            return;
        }
        unsafe {
            let nid = self.make_nid(tip);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.added {
            unsafe {
                let nid = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: self.hwnd,
                    uID: TRAY_UID,
                    ..Default::default()
                };
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
        }
    }
}

pub fn is_startup_enabled() -> bool {
    unsafe {
        let mut key = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Run"),
            0,
            KEY_READ,
            &mut key,
        )
        .is_ok()
        {
            let ok = RegQueryValueExW(key, w!("RustWall"), None, None, None, None).is_ok();
            let _ = RegCloseKey(key);
            return ok;
        }
    }
    false
}

pub fn set_startup_enabled(enable: bool) {
    unsafe {
        let mut key = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Run"),
            0,
            KEY_WRITE,
            &mut key,
        )
        .is_ok()
        {
            if enable {
                if let Ok(exe) = std::env::current_exe() {
                    let cmd = format!("\"{}\"", exe.display());
                    let wide = to_wide_null(&cmd);
                    let bytes = std::slice::from_raw_parts(
                        wide.as_ptr() as *const u8,
                        wide.len() * 2,
                    );
                    let _ = RegSetValueExW(key, w!("RustWall"), 0, REG_SZ, Some(bytes));
                }
            } else {
                let _ = RegDeleteValueW(key, w!("RustWall"));
            }
            let _ = RegCloseKey(key);
        }
    }
}

pub fn pick_wallpaper_folder(owner: HWND) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;
        dialog
            .SetTitle(w!("Select Wallpaper Folder or Library Directory"))
            .ok()?;
        if dialog.Show(owner).is_err() {
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        path_str.map(PathBuf::from)
    }
}

unsafe fn append_str(menu: HMENU, flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS, id: usize, text: &str) {
    let wide = to_wide_null(text);
    let _ = AppendMenuW(menu, flags, id, PCWSTR(wide.as_ptr()));
}

pub fn show_context_menu(
    hwnd: HWND,
    cfg: &AppConfig,
    wallpapers: &[WallpaperEntry],
    active_idx: Option<usize>,
    manual_paused: bool,
    auto_paused_reason: Option<&str>,
    mem_mb: f64,
) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let header = match (active_idx.and_then(|i| wallpapers.get(i)), manual_paused, auto_paused_reason) {
            (Some(wp), true, _) => format!("{} [Paused]", wp.title),
            (Some(wp), false, Some(reason)) => format!("{} [Auto-Paused: {}]", wp.title, reason),
            (Some(wp), false, None) => format!("{} [Playing]", wp.title),
            (None, _, _) => "No Wallpaper Loaded".to_string(),
        };
        append_str(menu, MF_STRING | MF_GRAYED, 0, &header);
        append_str(
            menu,
            MF_STRING | MF_GRAYED,
            0,
            &format!("Memory: {:.1} MB Private", mem_mb),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        // Wallpapers submenu
        if let Ok(wp_sub) = CreatePopupMenu() {
            if wallpapers.is_empty() {
                append_str(wp_sub, MF_STRING | MF_GRAYED, 0, "(No wallpapers found)");
            } else {
                for (i, wp) in wallpapers.iter().take(900).enumerate() {
                    let id = (CMD_WALLPAPER_BASE as usize) + i;
                    let checked = if active_idx == Some(i) {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    };
                    let label = format!("{} [{}]", wp.title, wp.kind.label());
                    append_str(wp_sub, MF_STRING | checked, id, &label);
                }
            }
            append_str(menu, MF_POPUP, wp_sub.0 as usize, "Wallpapers");
        }

        append_str(menu, MF_STRING, CMD_DOWNLOAD_UI as usize, "Download Wallpaper...");
        append_str(menu, MF_STRING, CMD_BROWSE_STEAM as usize, "Browse Steam Workshop...");
        append_str(menu, MF_STRING, CMD_OPEN_DOWNLOADS as usize, "Open Downloads Folder");
        append_str(menu, MF_STRING, CMD_OPEN_FOLDER as usize, "Open Wallpaper Folder...");
        append_str(menu, MF_STRING, CMD_RELOAD as usize, "Reload Wallpapers");
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let pause_label = if manual_paused { "Resume" } else { "Pause" };
        append_str(menu, MF_STRING, CMD_TOGGLE_PAUSE as usize, pause_label);

        let mute_flag = if cfg.muted { MF_CHECKED } else { MF_UNCHECKED };
        append_str(menu, MF_STRING | mute_flag, CMD_TOGGLE_MUTE as usize, "Mute Video Audio");

        // FPS submenu
        if let Ok(fps_sub) = CreatePopupMenu() {
            append_str(
                fps_sub,
                MF_STRING | if cfg.target_fps == 30 { MF_CHECKED } else { MF_UNCHECKED },
                CMD_FPS_30 as usize,
                "30 FPS (Eco)",
            );
            append_str(
                fps_sub,
                MF_STRING | if cfg.target_fps == 60 { MF_CHECKED } else { MF_UNCHECKED },
                CMD_FPS_60 as usize,
                "60 FPS (Smooth)",
            );
            append_str(
                fps_sub,
                MF_STRING | if cfg.target_fps == 0 { MF_CHECKED } else { MF_UNCHECKED },
                CMD_FPS_VSYNC as usize,
                "Monitor VSync",
            );
            append_str(menu, MF_POPUP, fps_sub.0 as usize, "Frame Rate");
        }

        // Fit mode submenu
        if let Ok(fit_sub) = CreatePopupMenu() {
            append_str(
                fit_sub,
                MF_STRING | if cfg.fit_mode == FitMode::Cover { MF_CHECKED } else { MF_UNCHECKED },
                CMD_FIT_COVER as usize,
                "Cover (Fill Screen)",
            );
            append_str(
                fit_sub,
                MF_STRING | if cfg.fit_mode == FitMode::Contain { MF_CHECKED } else { MF_UNCHECKED },
                CMD_FIT_CONTAIN as usize,
                "Contain (Fit Inside)",
            );
            append_str(
                fit_sub,
                MF_STRING | if cfg.fit_mode == FitMode::Stretch { MF_CHECKED } else { MF_UNCHECKED },
                CMD_FIT_STRETCH as usize,
                "Stretch",
            );
            append_str(menu, MF_POPUP, fit_sub.0 as usize, "Fit Mode");
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        append_str(
            menu,
            MF_STRING | if cfg.low_memory_mode { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_LOW_MEM as usize,
            "Low-Memory Mode (Cap to Monitor)",
        );
        append_str(
            menu,
            MF_STRING | if cfg.pause_on_fullscreen { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_PAUSE_FULLSCREEN as usize,
            "Auto-Pause on Fullscreen Apps",
        );
        append_str(
            menu,
            MF_STRING | if cfg.pause_on_battery { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_PAUSE_BATTERY as usize,
            "Auto-Pause on Battery",
        );
        append_str(
            menu,
            MF_STRING | if is_startup_enabled() { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_STARTUP as usize,
            "Start with Windows",
        );

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        append_str(menu, MF_STRING, CMD_CHECK_UPDATE as usize, "Check for Updates...");
        append_str(menu, MF_STRING, CMD_SHOW_STATS as usize, "Status & Memory...");
        append_str(menu, MF_STRING, CMD_EXIT as usize, "Exit");

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenuEx(
            menu,
            (TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON).0,
            pt.x,
            pt.y,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_create_app_icon() {
        let icon = create_app_icon();
        assert!(!icon.0.is_null());
    }
}
