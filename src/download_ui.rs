use crate::downloader::{
    default_download_dir, download_wallpaper, open_in_browser_or_shell, DownloadOutcome,
};
use crate::library::steam_workshop_dirs;
use crate::updater::{
    prompt_update_outcome, spawn_installer_download, spawn_update_check, UpdateCheckOutcome,
    UpdateProgress, CURRENT_VERSION,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Once;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, GetStockObject, HBRUSH, HFONT, COLOR_WINDOW, DEFAULT_CHARSET,
    DEFAULT_GUI_FONT, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY,
    DEFAULT_PITCH, FF_DONTCARE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_PROGRESS_CLASS, INITCOMMONCONTROLSEX, PBM_SETPOS, PBS_SMOOTH,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, GetWindowTextLengthW,
    GetWindowTextW, IsWindow, PostMessageW, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetWindowTextW, ShowWindow, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CBS_DROPDOWNLIST, CB_ADDSTRING,
    CB_GETCURSEL, CB_SETCURSEL, ES_AUTOHSCROLL, HICON, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNORMAL,
    WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_SETFONT, WNDCLASSEXW, WS_BORDER, WS_CAPTION,
    WS_CHILD, WS_EX_CONTROLPARENT, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

pub const WM_APP_APPLY_DOWNLOAD: u32 = WM_APP + 10;
const WM_DL_PROGRESS: u32 = WM_APP + 11;
const WM_DL_COMPLETE: u32 = WM_APP + 12;
const WM_DL_UPDATE_CHECK: u32 = WM_APP + 13;
const WM_DL_UPDATE_PROG: u32 = WM_APP + 14;
const WM_DL_UPDATE_DONE: u32 = WM_APP + 15;

const IDC_URL_EDIT: i32 = 101;
const IDC_QUALITY_COMBO: i32 = 102;
const IDC_BTN_DOWNLOAD: i32 = 1; // IDOK so Enter works in IsDialogMessageW
const IDC_BTN_STEAM: i32 = 104;
const IDC_BTN_FREE: i32 = 105;
const IDC_BTN_FOLDER: i32 = 106;
const IDC_PROGRESS: i32 = 107;
const IDC_STATUS: i32 = 108;
const IDC_BTN_UPDATE: i32 = 109;

static DLG_HWND_RAW: AtomicIsize = AtomicIsize::new(0);
static OWNER_HWND_RAW: AtomicIsize = AtomicIsize::new(0);
static DOWNLOADING: AtomicBool = AtomicBool::new(false);
static DLG_FONT_RAW: AtomicIsize = AtomicIsize::new(0);
static REGISTER_ONCE: Once = Once::new();

pub fn active_dialog_hwnd() -> HWND {
    let raw = DLG_HWND_RAW.load(Ordering::Acquire);
    if raw == 0 {
        return HWND::default();
    }
    let hwnd = HWND(raw as *mut _);
    unsafe {
        if IsWindow(hwnd).as_bool() {
            hwnd
        } else {
            DLG_HWND_RAW.store(0, Ordering::Release);
            HWND::default()
        }
    }
}

pub fn show_download_dialog(owner: HWND, icon: HICON) {
    let existing = active_dialog_hwnd();
    if !existing.0.is_null() {
        unsafe {
            let _ = ShowWindow(existing, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(existing);
        }
        return;
    }

    OWNER_HWND_RAW.store(owner.0 as isize, Ordering::Release);

    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_PROGRESS_CLASS,
        };
        let _ = InitCommonControlsEx(&icc);

        let Ok(hmod) = GetModuleHandleW(None) else {
            return;
        };
        let hinst: HINSTANCE = hmod.into();
        let class_name = w!("RustWallDownloaderDialogClass");

        REGISTER_ONCE.call_once(|| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(dl_wnd_proc),
                hInstance: hinst,
                hIcon: icon,
                hIconSm: icon,
                hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as *mut _),
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);
        });

        let dlg_w = 560;
        let dlg_h = 315;
        let scr_w = GetSystemMetrics(SM_CXSCREEN);
        let scr_h = GetSystemMetrics(SM_CYSCREEN);
        let x = ((scr_w - dlg_w) / 2).max(40);
        let y = ((scr_h - dlg_h) / 2).max(40);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class_name,
            w!("RustWall - Download Wallpapers"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            x,
            y,
            dlg_w,
            dlg_h,
            owner,
            None,
            hinst,
            None,
        ) else {
            return;
        };

        DLG_HWND_RAW.store(hwnd.0 as isize, Ordering::Release);

        let font = CreateFontW(
            -14,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Segoe UI"),
        );
        let use_font = if font.0.is_null() {
            HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
        } else {
            DLG_FONT_RAW.store(font.0 as isize, Ordering::Release);
            font
        };

        let make_ctrl = |cls: PCWSTR, text: PCWSTR, style: u32, cx: i32, cy: i32, cw: i32, ch: i32, id: i32| -> HWND {
            let h = CreateWindowExW(
                Default::default(),
                cls,
                text,
                windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
                cx,
                cy,
                cw,
                ch,
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::HMENU(id as isize as *mut _),
                hinst,
                None,
            )
            .unwrap_or_default();
            if !h.0.is_null() {
                SendMessageW(h, WM_SETFONT, WPARAM(use_font.0 as usize), LPARAM(1));
            }
            h
        };

        make_ctrl(
            w!("STATIC"),
            w!("Paste a YouTube / web video URL, direct .mp4/.webm link, or Steam Workshop URL / ID:"),
            0,
            18,
            16,
            512,
            20,
            0,
        );

        let edit = make_ctrl(
            w!("EDIT"),
            w!(""),
            WS_BORDER.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL as u32,
            18,
            42,
            508,
            26,
            IDC_URL_EDIT,
        );

        make_ctrl(w!("STATIC"), w!("Max Quality:"), 0, 18, 82, 85, 20, 0);
        let combo = make_ctrl(
            w!("COMBOBOX"),
            w!(""),
            WS_TABSTOP.0 | CBS_DROPDOWNLIST as u32,
            106,
            78,
            165,
            120,
            IDC_QUALITY_COMBO,
        );
        if !combo.0.is_null() {
            for label in [w!("1080p (Full HD)"), w!("1440p (QHD)"), w!("2160p (4K)")] {
                SendMessageW(combo, CB_ADDSTRING, WPARAM(0), LPARAM(label.as_ptr() as isize));
            }
            SendMessageW(combo, CB_SETCURSEL, WPARAM(1), LPARAM(0));
        }

        make_ctrl(
            w!("BUTTON"),
            w!("Download & Apply"),
            WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32,
            346,
            76,
            180,
            28,
            IDC_BTN_DOWNLOAD,
        );

        make_ctrl(
            w!("BUTTON"),
            w!("Browse Steam Workshop"),
            WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
            18,
            122,
            165,
            28,
            IDC_BTN_STEAM,
        );
        make_ctrl(
            w!("BUTTON"),
            w!("Free 4K Video Loops"),
            WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
            191,
            122,
            165,
            28,
            IDC_BTN_FREE,
        );
        make_ctrl(
            w!("BUTTON"),
            w!("Open Downloads"),
            WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
            364,
            122,
            162,
            28,
            IDC_BTN_FOLDER,
        );

        make_ctrl(
            w!("msctls_progress32"),
            w!(""),
            PBS_SMOOTH,
            18,
            168,
            508,
            20,
            IDC_PROGRESS,
        );

        make_ctrl(
            w!("STATIC"),
            w!("Ready. Downloads are saved to %LOCALAPPDATA%\\RustWall\\wallpapers."),
            0,
            18,
            198,
            352,
            56,
            IDC_STATUS,
        );

        make_ctrl(
            w!("BUTTON"),
            w!("Check for Updates"),
            WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
            382,
            204,
            144,
            28,
            IDC_BTN_UPDATE,
        );

        if !edit.0.is_null() {
            let _ = SetFocus(edit);
        }
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
    }
}

struct ProgressPayload {
    pct: Option<u32>,
    msg: String,
}

unsafe fn set_ctrl_text(dlg: HWND, id: i32, text: &str) {
    if let Ok(ctrl) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(dlg, id) {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let _ = SetWindowTextW(ctrl, PCWSTR(wide.as_ptr()));
    }
}

unsafe fn get_ctrl_text(dlg: HWND, id: i32) -> String {
    let Ok(ctrl) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(dlg, id) else {
        return String::new();
    };
    let len = GetWindowTextLengthW(ctrl);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let copied = GetWindowTextW(ctrl, &mut buf);
    String::from_utf16_lossy(&buf[..copied as usize])
}

unsafe fn start_download(dlg: HWND) {
    if DOWNLOADING.load(Ordering::Acquire) {
        return;
    }
    let url = get_ctrl_text(dlg, IDC_URL_EDIT);
    let url_trimmed = url.trim().to_string();
    if url_trimmed.is_empty() {
        set_ctrl_text(dlg, IDC_STATUS, "Please paste a video URL or Steam Workshop URL/ID first.");
        return;
    }

    let max_h = match windows::Win32::UI::WindowsAndMessaging::GetDlgItem(dlg, IDC_QUALITY_COMBO) {
        Ok(cb) => match SendMessageW(cb, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 {
            0 => 1080,
            2 => 2160,
            _ => 1440,
        },
        Err(_) => 1440,
    };

    DOWNLOADING.store(true, Ordering::Release);
    if let Ok(btn) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(dlg, IDC_BTN_DOWNLOAD) {
        let _ = EnableWindow(btn, false);
    }
    if let Ok(pb) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(dlg, IDC_PROGRESS) {
        SendMessageW(pb, PBM_SETPOS, WPARAM(0), LPARAM(0));
    }
    set_ctrl_text(dlg, IDC_STATUS, "Starting download...");

    let dlg_raw = dlg.0 as isize;
    let steam_dirs = steam_workshop_dirs();

    std::thread::spawn(move || {
        let target_hwnd = HWND(dlg_raw as *mut _);
        let res = download_wallpaper(&url_trimmed, max_h, &steam_dirs, |pct, msg| {
            if unsafe { IsWindow(target_hwnd).as_bool() } {
                let boxed = Box::new(ProgressPayload {
                    pct,
                    msg: msg.to_string(),
                });
                let ptr = Box::into_raw(boxed);
                unsafe {
                    if PostMessageW(target_hwnd, WM_DL_PROGRESS, WPARAM(0), LPARAM(ptr as isize))
                        .is_err()
                    {
                        drop(Box::from_raw(ptr));
                    }
                }
            }
        });

        let done_ptr = Box::into_raw(Box::new(res));
        unsafe {
            if !IsWindow(target_hwnd).as_bool()
                || PostMessageW(target_hwnd, WM_DL_COMPLETE, WPARAM(0), LPARAM(done_ptr as isize))
                    .is_err()
            {
                let res_box = Box::from_raw(done_ptr);
                // Even if user closed the dialog while downloading, still apply downloaded wallpaper!
                if let Ok(DownloadOutcome::Ready(path)) = *res_box {
                    let owner = HWND(OWNER_HWND_RAW.load(Ordering::Acquire) as *mut _);
                    if !owner.0.is_null() && IsWindow(owner).as_bool() {
                        let p_ptr = Box::into_raw(Box::new(path));
                        if PostMessageW(
                            owner,
                            WM_APP_APPLY_DOWNLOAD,
                            WPARAM(0),
                            LPARAM(p_ptr as isize),
                        )
                        .is_err()
                        {
                            drop(Box::from_raw(p_ptr));
                        }
                    }
                }
                DOWNLOADING.store(false, Ordering::Release);
            }
        }
    });
}

unsafe extern "system" fn dl_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as i32;
            match id {
                IDC_BTN_DOWNLOAD => start_download(hwnd),
                IDC_BTN_STEAM => {
                    open_in_browser_or_shell("https://steamcommunity.com/workshop/browse/?appid=431960");
                }
                IDC_BTN_FREE => {
                    open_in_browser_or_shell("https://www.pexels.com/search/videos/abstract%20loop/");
                }
                IDC_BTN_FOLDER => {
                    let dir = default_download_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    open_in_browser_or_shell(&dir.to_string_lossy());
                }
                IDC_BTN_UPDATE => {
                    if let Ok(btn) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, IDC_BTN_UPDATE) {
                        let _ = EnableWindow(btn, false);
                    }
                    set_ctrl_text(
                        hwnd,
                        IDC_STATUS,
                        &format!("Checking GitHub for updates (current: v{})...", CURRENT_VERSION),
                    );
                    spawn_update_check(hwnd, WM_DL_UPDATE_CHECK);
                }
                2 => {
                    // IDCANCEL (Esc key in IsDialogMessageW)
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DL_PROGRESS => {
            if lparam.0 != 0 {
                let payload = Box::from_raw(lparam.0 as *mut ProgressPayload);
                if let Some(pct) = payload.pct {
                    if let Ok(pb) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, IDC_PROGRESS) {
                        SendMessageW(pb, PBM_SETPOS, WPARAM(pct as usize), LPARAM(0));
                    }
                }
                set_ctrl_text(hwnd, IDC_STATUS, &payload.msg);
            }
            LRESULT(0)
        }
        WM_DL_COMPLETE => {
            DOWNLOADING.store(false, Ordering::Release);
            if let Ok(btn) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, IDC_BTN_DOWNLOAD) {
                let _ = EnableWindow(btn, true);
            }
            if lparam.0 != 0 {
                let outcome = *Box::from_raw(lparam.0 as *mut Result<DownloadOutcome, String>);
                match outcome {
                    Ok(DownloadOutcome::Ready(path)) => {
                        if let Ok(pb) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, IDC_PROGRESS) {
                            SendMessageW(pb, PBM_SETPOS, WPARAM(100), LPARAM(0));
                        }
                        set_ctrl_text(
                            hwnd,
                            IDC_STATUS,
                            &format!("Ready & applied: {}", path.display()),
                        );
                        let owner = HWND(OWNER_HWND_RAW.load(Ordering::Acquire) as *mut _);
                        if !owner.0.is_null() && IsWindow(owner).as_bool() {
                            let p_ptr = Box::into_raw(Box::new(path));
                            if PostMessageW(
                                owner,
                                WM_APP_APPLY_DOWNLOAD,
                                WPARAM(0),
                                LPARAM(p_ptr as isize),
                            )
                            .is_err()
                            {
                                drop(Box::from_raw(p_ptr));
                            }
                        }
                    }
                    Ok(DownloadOutcome::SteamActionOpened { message }) => {
                        if let Ok(pb) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, IDC_PROGRESS) {
                            SendMessageW(pb, PBM_SETPOS, WPARAM(100), LPARAM(0));
                        }
                        set_ctrl_text(hwnd, IDC_STATUS, &message);
                    }
                    Err(e) => {
                        if let Ok(pb) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, IDC_PROGRESS) {
                            SendMessageW(pb, PBM_SETPOS, WPARAM(0), LPARAM(0));
                        }
                        set_ctrl_text(hwnd, IDC_STATUS, &format!("Error: {}", e));
                    }
                }
            }
            LRESULT(0)
        }
        WM_DL_UPDATE_CHECK => {
            if lparam.0 != 0 {
                let outcome = *Box::from_raw(lparam.0 as *mut Result<UpdateCheckOutcome, String>);
                match &outcome {
                    Ok(UpdateCheckOutcome::UpToDate { latest }) => {
                        set_ctrl_text(
                            hwnd,
                            IDC_STATUS,
                            &format!("RustWall v{} is up to date (latest: v{}).", CURRENT_VERSION, latest),
                        );
                    }
                    Ok(UpdateCheckOutcome::NoPublishedReleases) => {
                        set_ctrl_text(
                            hwnd,
                            IDC_STATUS,
                            &format!("RustWall v{} is up to date.", CURRENT_VERSION),
                        );
                    }
                    Ok(UpdateCheckOutcome::UpdateAvailable(info)) => {
                        set_ctrl_text(
                            hwnd,
                            IDC_STATUS,
                            &format!("Update available: v{} (current: v{})", info.version, CURRENT_VERSION),
                        );
                    }
                    Err(e) => {
                        set_ctrl_text(hwnd, IDC_STATUS, &format!("Update check failed: {}", e));
                    }
                }
                if let Some((url, name)) = prompt_update_outcome(hwnd, &outcome) {
                    set_ctrl_text(hwnd, IDC_STATUS, &format!("Downloading {}...", name));
                    spawn_installer_download(
                        url,
                        name,
                        hwnd,
                        WM_DL_UPDATE_PROG,
                        WM_DL_UPDATE_DONE,
                    );
                    return LRESULT(0);
                }
            }
            if let Ok(btn) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, IDC_BTN_UPDATE) {
                let _ = EnableWindow(btn, true);
            }
            LRESULT(0)
        }
        WM_DL_UPDATE_PROG => {
            if lparam.0 != 0 {
                let p = Box::from_raw(lparam.0 as *mut UpdateProgress);
                if let Some(pct) = p.pct {
                    if let Ok(pb) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, IDC_PROGRESS) {
                        SendMessageW(pb, PBM_SETPOS, WPARAM(pct as usize), LPARAM(0));
                    }
                }
                set_ctrl_text(hwnd, IDC_STATUS, &p.msg);
            }
            LRESULT(0)
        }
        WM_DL_UPDATE_DONE => {
            if let Ok(btn) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, IDC_BTN_UPDATE) {
                let _ = EnableWindow(btn, true);
            }
            if lparam.0 != 0 {
                let res = *Box::from_raw(lparam.0 as *mut Result<PathBuf, String>);
                match res {
                    Ok(_) => {
                        set_ctrl_text(hwnd, IDC_STATUS, "Installer launched. Closing RustWall...");
                        let owner = HWND(OWNER_HWND_RAW.load(Ordering::Acquire) as *mut _);
                        if !owner.0.is_null() && IsWindow(owner).as_bool() {
                            let _ = PostMessageW(owner, WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                    }
                    Err(e) => {
                        set_ctrl_text(hwnd, IDC_STATUS, &format!("Update download error: {}", e));
                    }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            DLG_HWND_RAW.store(0, Ordering::Release);
            let f_raw = DLG_FONT_RAW.swap(0, Ordering::AcqRel);
            if f_raw != 0 {
                let _ = DeleteObject(HFONT(f_raw as *mut _));
            }
            let _unused: RECT = RECT::default();
            let _ = _unused;
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
