use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, ScreenToClient, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{
    RegisterPowerSettingNotification, HPOWERNOTIFY,
};
use windows::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, EnumWindows, FindWindowExW, FindWindowW, GetWindowLongW,
    IsWindowVisible, RegisterClassExW, RegisterWindowMessageW, SendMessageTimeoutW, SetParent,
    SetWindowLongW, SetWindowPos, ShowWindow, DEVICE_NOTIFY_WINDOW_HANDLE, GWL_STYLE, HICON,
    HTTRANSPARENT, HWND_BOTTOM, MA_NOACTIVATE, SMTO_NORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_SHOWNOACTIVATE, WINDOW_EX_STYLE,
    WM_DISPLAYCHANGE, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_POWERBROADCAST, WM_WTSSESSION_CHANGE,
    WNDCLASSEXW, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

pub fn register_taskbar_created_msg() -> u32 {
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
}

// GUID_CONSOLE_DISPLAY_STATE = {6FE69556-704A-47A0-8F24-C28D936FDA47}
pub const GUID_CONSOLE_DISPLAY_STATE: GUID =
    GUID::from_u128(0x6FE69556_704A_47A0_8F24_C28D936FDA47);

pub fn enable_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn primary_monitor_rect() -> RECT {
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            return mi.rcMonitor;
        }
    }
    RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    }
}

#[derive(Default)]
struct WorkerSearch {
    defview_host: HWND,
    defview: HWND,
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = &mut *(lparam.0 as *mut WorkerSearch);
    if let Ok(dv) = FindWindowExW(hwnd, HWND::default(), w!("SHELLDLL_DefView"), PCWSTR::null()) {
        if !dv.0.is_null() {
            search.defview_host = hwnd;
            search.defview = dv;
            return BOOL(0);
        }
    }
    BOOL(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachResult {
    AttachedClassicWorkerW,
    AttachedWin11Progman,
    NoDesktopShell,
}

/// Attaches `hwnd` behind the Windows desktop icons (`Progman` / `WorkerW`),
/// supporting both Windows 10/11 classic `WorkerW` and Windows 11 24H2/25H2 raised desktop.
pub fn attach_to_desktop(hwnd: HWND, rect: RECT) -> AttachResult {
    unsafe {
        let Ok(progman) = FindWindowW(w!("Progman"), PCWSTR::null()) else {
            return AttachResult::NoDesktopShell;
        };
        if progman.0.is_null() {
            return AttachResult::NoDesktopShell;
        }

        let mut res: usize = 0;
        let _ = SendMessageTimeoutW(
            progman,
            0x052C,
            WPARAM(0x0000_000D),
            LPARAM(0x0000_0001),
            SMTO_NORMAL,
            1000,
            Some(&mut res),
        );

        let mut search = WorkerSearch::default();
        let _ = EnumWindows(
            Some(enum_windows_cb),
            LPARAM(&mut search as *mut _ as isize),
        );

        if search.defview_host.0.is_null() {
            // Retry with classic (0, 0) message
            let _ = SendMessageTimeoutW(
                progman,
                0x052C,
                WPARAM(0),
                LPARAM(0),
                SMTO_NORMAL,
                1000,
                Some(&mut res),
            );
            let _ = EnumWindows(
                Some(enum_windows_cb),
                LPARAM(&mut search as *mut _ as isize),
            );
        }

        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;

        // 1. Classic top-level sibling WorkerW behind defview_host
        if !search.defview_host.0.is_null() {
            if let Ok(sibling_worker) = FindWindowExW(
                HWND::default(),
                search.defview_host,
                w!("WorkerW"),
                PCWSTR::null(),
            ) {
                if !sibling_worker.0.is_null() && IsWindowVisible(sibling_worker).as_bool() {
                    let mut pt = POINT {
                        x: rect.left,
                        y: rect.top,
                    };
                    let _ = ScreenToClient(sibling_worker, &mut pt);
                    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
                    let new_style = (style & !WS_POPUP.0) | WS_CHILD.0 | WS_VISIBLE.0;
                    SetWindowLongW(hwnd, GWL_STYLE, new_style as i32);
                    let _ = SetParent(hwnd, sibling_worker);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_BOTTOM,
                        pt.x,
                        pt.y,
                        w,
                        h,
                        SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                    );
                    return AttachResult::AttachedClassicWorkerW;
                }
            }
        }

        // 2. Windows 11 24H2 / 25H2 (Build 26100/26200) Raised Desktop:
        //    SHELLDLL_DefView is a layered child of Progman, and WorkerW is a child of Progman below it.
        if search.defview_host == progman && !search.defview.0.is_null() {
            let mut pt = POINT {
                x: rect.left,
                y: rect.top,
            };
            let _ = ScreenToClient(progman, &mut pt);
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            let new_style = (style & !WS_POPUP.0) | WS_CHILD.0 | WS_CLIPSIBLINGS.0 | WS_VISIBLE.0;
            SetWindowLongW(hwnd, GWL_STYLE, new_style as i32);
            let _ = SetParent(hwnd, progman);
            // Insert immediately after SHELLDLL_DefView in Z-order (above child WorkerW, below icons)
            let _ = SetWindowPos(
                hwnd,
                search.defview,
                pt.x,
                pt.y,
                w,
                h,
                SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            );
            return AttachResult::AttachedWin11Progman;
        }

        // 3. Fallback: try child WorkerW inside Progman directly
        if let Ok(child_worker) =
            FindWindowExW(progman, HWND::default(), w!("WorkerW"), PCWSTR::null())
        {
            if !child_worker.0.is_null() {
                let mut pt = POINT {
                    x: rect.left,
                    y: rect.top,
                };
                let _ = ScreenToClient(child_worker, &mut pt);
                let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
                let new_style = (style & !WS_POPUP.0) | WS_CHILD.0 | WS_VISIBLE.0;
                SetWindowLongW(hwnd, GWL_STYLE, new_style as i32);
                let _ = SetParent(hwnd, child_worker);
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    pt.x,
                    pt.y,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                );
                return AttachResult::AttachedWin11Progman;
            }
        }

        AttachResult::NoDesktopShell
    }
}

/// Creates an unparented, hidden top-level controller window for the system tray,
/// IPC (`FindWindowW` / `WM_COPYDATA`), power/session notifications, and `TaskbarCreated` broadcasts.
pub fn create_controller_window(
    icon: HICON,
    wnd_proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
) -> windows::core::Result<(HWND, Option<HPOWERNOTIFY>)> {
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = w!("RustWallControllerClass");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            hIcon: icon,
            hIconSm: icon,
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!("RustWall Controller"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            hinstance,
            None,
        )?;

        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        let power_notify = RegisterPowerSettingNotification(
            windows::Win32::Foundation::HANDLE(hwnd.0),
            &GUID_CONSOLE_DISPLAY_STATE,
            DEVICE_NOTIFY_WINDOW_HANDLE,
        )
        .ok();

        Ok((hwnd, power_notify))
    }
}

pub fn create_wallpaper_window(
    windowed: bool,
    preview_size: Option<(i32, i32)>,
    icon: HICON,
    wnd_proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
) -> windows::core::Result<(HWND, RECT, AttachResult)> {
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = w!("RustWallDesktopWindowClass");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            hIcon: icon,
            hIconSm: icon,
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let mon = primary_monitor_rect();
        let (x, y, w, h, ex_style, style) = if windowed {
            let (pw, ph) = preview_size.unwrap_or((1280, 720));
            (
                80,
                80,
                pw,
                ph,
                WINDOW_EX_STYLE(0),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            )
        } else {
            (
                mon.left,
                mon.top,
                mon.right - mon.left,
                mon.bottom - mon.top,
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
                WS_POPUP,
            )
        };

        let hwnd = CreateWindowExW(
            ex_style,
            class_name,
            w!("RustWall Live Wallpaper"),
            style,
            x,
            y,
            w,
            h,
            HWND::default(),
            None,
            hinstance,
            None,
        )?;

        let attach = if windowed {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            AttachResult::NoDesktopShell
        } else {
            let res = attach_to_desktop(hwnd, mon);
            if res == AttachResult::NoDesktopShell {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_BOTTOM,
                    mon.left,
                    mon.top,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
            res
        };

        let render_rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        Ok((hwnd, render_rect, attach))
    }
}

pub unsafe fn default_wallpaper_wnd_checks(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    windowed: bool,
) -> Option<LRESULT> {
    match msg {
        WM_MOUSEACTIVATE if !windowed => Some(LRESULT(MA_NOACTIVATE as isize)),
        WM_NCHITTEST if !windowed => Some(LRESULT(HTTRANSPARENT as isize)),
        WM_DISPLAYCHANGE | WM_POWERBROADCAST | WM_WTSSESSION_CHANGE => None,
        _ => {
            let _ = (hwnd, wparam, lparam);
            None
        }
    }
}

pub unsafe fn default_def_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
