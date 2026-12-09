#![windows_subsystem = "windows"]

mod config;
mod desktop;
mod download_ui;
mod downloader;
mod gfx;
mod library;
mod pkg;
mod power;
mod scene_player;
mod shader_translate;
mod tex;
mod tray;
mod updater;
mod video_player;

use config::{AppConfig, FitMode};
use desktop::{
    attach_to_desktop, create_controller_window, create_wallpaper_window, default_def_proc,
    default_wallpaper_wnd_checks, enable_dpi_awareness, primary_monitor_rect,
    register_taskbar_created_msg, GUID_CONSOLE_DISPLAY_STATE,
};
use download_ui::{active_dialog_hwnd, show_download_dialog, WM_APP_APPLY_DOWNLOAD};
use downloader::{
    default_download_dir, download_wallpaper, open_in_browser_or_shell, DownloadOutcome,
};
use gfx::GfxDevice;
use library::{
    load_wallpaper_from_path, scan_library, steam_workshop_dirs, WallpaperEntry, WallpaperKind,
};
use scene_player::ScenePlayer;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tray::{
    create_app_icon, is_startup_enabled, pick_wallpaper_folder, set_startup_enabled,
    show_context_menu, TrayIcon, CMD_BROWSE_STEAM, CMD_CHECK_UPDATE, CMD_DOWNLOAD_UI, CMD_EXIT,
    CMD_FIT_CONTAIN, CMD_FIT_COVER, CMD_FIT_STRETCH, CMD_FPS_30, CMD_FPS_60, CMD_FPS_VSYNC,
    CMD_OPEN_DOWNLOADS, CMD_OPEN_FOLDER, CMD_RELOAD, CMD_SHOW_STATS, CMD_TOGGLE_LOW_MEM,
    CMD_TOGGLE_MUTE, CMD_TOGGLE_PAUSE, CMD_TOGGLE_PAUSE_BATTERY, CMD_TOGGLE_PAUSE_FULLSCREEN,
    CMD_TOGGLE_STARTUP, CMD_WALLPAPER_BASE, CMD_WALLPAPER_MAX, WM_TRAY_CALLBACK,
};
use updater::{
    check_for_updates, prompt_update_outcome, spawn_installer_download, spawn_update_check,
    UpdateCheckOutcome, UpdateProgress, CURRENT_VERSION,
};
use video_player::VideoPlayer;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Power::POWERBROADCAST_SETTING;
use windows::Win32::System::Threading::{
    CreateMutexW, CreateWaitableTimerExW, SetWaitableTimer, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
    TIMER_ALL_ACCESS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, DispatchMessageW, FindWindowW, IsDialogMessageW, MessageBoxW,
    MsgWaitForMultipleObjects, PeekMessageW, PostQuitMessage, SendMessageW, TranslateMessage,
    HICON, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MSG, PBT_POWERSETTINGCHANGE, PM_REMOVE,
    QS_ALLINPUT, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_COPYDATA, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_LBUTTONUP, WM_POWERBROADCAST, WM_QUIT, WM_RBUTTONUP,
    WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};

const WM_APP_UPDATE_CHECK: u32 = WM_APP + 20;
const WM_APP_UPDATE_PROG: u32 = WM_APP + 21;
const WM_APP_UPDATE_DONE: u32 = WM_APP + 22;

const IPC_MAGIC: usize = 0x5257_414C; // "RWAL"
const IPC_QUIT_MAGIC: usize = 0x5257_5154; // "RWQT"
static WINDOWED_MODE: AtomicBool = AtomicBool::new(false);
static WM_TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static APP_ICON_RAW: AtomicIsize = AtomicIsize::new(0);

enum ActivePlayer {
    None,
    Video(VideoPlayer),
    Scene(ScenePlayer),
}

struct CliOpts {
    wallpaper: Option<String>,
    download: Option<String>,
    max_res: u32,
    dir: Option<String>,
    fps: Option<u32>,
    fit: Option<FitMode>,
    windowed: bool,
    window_size: Option<(i32, i32)>,
    no_tray: bool,
    list: bool,
    bench_secs: Option<f32>,
    dump_frame: Option<PathBuf>,
    check_update: bool,
    quit: bool,
    help: bool,
}

fn parse_cli() -> CliOpts {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut opts = CliOpts {
        wallpaper: None,
        download: None,
        max_res: 1440,
        dir: None,
        fps: None,
        fit: None,
        windowed: false,
        window_size: None,
        no_tray: false,
        list: false,
        bench_secs: None,
        dump_frame: None,
        check_update: false,
        quit: false,
        help: false,
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--wallpaper" | "-w" if i + 1 < args.len() => {
                opts.wallpaper = Some(args[i + 1].clone());
                i += 1;
            }
            "--download" if i + 1 < args.len() => {
                opts.download = Some(args[i + 1].clone());
                i += 1;
            }
            "--max-res" if i + 1 < args.len() => {
                if let Ok(r) = args[i + 1].parse::<u32>() {
                    opts.max_res = r.clamp(480, 4320);
                }
                i += 1;
            }
            "--dir" | "-d" if i + 1 < args.len() => {
                opts.dir = Some(args[i + 1].clone());
                i += 1;
            }
            "--fps" if i + 1 < args.len() => {
                if let Ok(v) = args[i + 1].parse::<u32>() {
                    opts.fps = Some(v);
                }
                i += 1;
            }
            "--fit" if i + 1 < args.len() => {
                opts.fit = match args[i + 1].to_ascii_lowercase().as_str() {
                    "cover" => Some(FitMode::Cover),
                    "contain" => Some(FitMode::Contain),
                    "stretch" => Some(FitMode::Stretch),
                    _ => opts.fit,
                };
                i += 1;
            }
            "--windowed" => {
                opts.windowed = true;
                if i + 1 < args.len() && args[i + 1].contains('x') && !args[i + 1].starts_with('-') {
                    let parts: Vec<&str> = args[i + 1].split('x').collect();
                    if parts.len() == 2 {
                        if let (Ok(w), Ok(h)) = (parts[0].parse::<i32>(), parts[1].parse::<i32>()) {
                            opts.window_size = Some((w.max(320), h.max(240)));
                            i += 1;
                        }
                    }
                }
            }
            "--no-tray" => opts.no_tray = true,
            "--list" | "-l" => opts.list = true,
            "--bench" if i + 1 < args.len() => {
                if let Ok(s) = args[i + 1].parse::<f32>() {
                    opts.bench_secs = Some(s.max(0.5));
                }
                i += 1;
            }
            "--dump-frame" if i + 1 < args.len() => {
                opts.dump_frame = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--check-update" => opts.check_update = true,
            "--quit" => opts.quit = true,
            "--help" | "-h" => opts.help = true,
            other if !other.starts_with('-') && opts.wallpaper.is_none() => {
                opts.wallpaper = Some(other.to_string());
            }
            _ => {}
        }
        i += 1;
    }
    opts
}

struct AppState {
    ctrl_hwnd: HWND,
    render_hwnd: HWND,
    windowed: bool,
    cfg: AppConfig,
    wallpapers: Vec<WallpaperEntry>,
    active_idx: Option<usize>,
    gfx: GfxDevice,
    player: ActivePlayer,
    manual_paused: bool,
    session_locked: bool,
    display_off: bool,
    fullscreen_occluded: bool,
    on_battery: bool,
    last_error: Option<String>,
    need_quit: bool,
    tray: Option<TrayIcon>,
}

thread_local! {
    static APP_STATE: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

impl AppState {
    fn auto_pause_reason(&self) -> Option<&'static str> {
        if self.session_locked {
            Some("Session Locked")
        } else if self.display_off {
            Some("Display Off")
        } else if self.cfg.pause_on_fullscreen && self.fullscreen_occluded {
            Some("Fullscreen App")
        } else if self.cfg.pause_on_battery && self.on_battery {
            Some("On Battery")
        } else {
            None
        }
    }

    fn effective_paused(&self) -> bool {
        self.manual_paused || self.auto_pause_reason().is_some()
    }

    fn sync_pause_state(&mut self) {
        let paused = self.effective_paused();
        if let ActivePlayer::Video(ref mut vp) = self.player {
            vp.set_paused(paused);
        }
    }

    fn reload_library(&mut self) {
        let active_root = self
            .active_idx
            .and_then(|i| self.wallpapers.get(i))
            .map(|w| w.root_dir.clone());
        self.wallpapers = scan_library(&self.cfg.library_dirs);
        if let Some(root) = active_root {
            self.active_idx = self.wallpapers.iter().position(|w| w.root_dir == root);
        }
    }

    fn switch_to_index(&mut self, idx: usize) {
        let Some(entry) = self.wallpapers.get(idx).cloned() else {
            return;
        };
        // Drop previous player first to free GPU/MF resources immediately before loading the next
        self.player = ActivePlayer::None;
        power::trim_working_set();

        let res = match entry.kind {
            WallpaperKind::Video => {
                VideoPlayer::open(&self.gfx, &entry.entry_file, self.cfg.muted, self.cfg.volume)
                    .map(ActivePlayer::Video)
            }
            WallpaperKind::Scene => {
                ScenePlayer::open(&self.gfx, &entry.root_dir, self.cfg.low_memory_mode)
                    .map(ActivePlayer::Scene)
            }
        };

        match res {
            Ok(player) => {
                self.player = player;
                self.active_idx = Some(idx);
                self.cfg.active_wallpaper = Some(entry.root_dir.to_string_lossy().to_string());
                self.cfg.save();
                self.last_error = None;
                self.sync_pause_state();
                if let Some(ref tray) = self.tray {
                    tray.update_tip(&format!("RustWall: {}", entry.title));
                }
            }
            Err(err) => {
                self.last_error = Some(format!("Failed to load {}: {}", entry.title, err));
                self.gfx.clear_backbuffer([0.05, 0.05, 0.08, 1.0]);
                self.gfx.present(false);
            }
        }
    }

    fn switch_to_path(&mut self, path_str: &str) {
        let path = PathBuf::from(path_str.trim().trim_matches('"'));
        let Some(entry) = load_wallpaper_from_path(&path) else {
            self.last_error = Some(format!("Unsupported wallpaper path: {}", path.display()));
            return;
        };
        if let Some(parent) = entry.root_dir.parent() {
            self.cfg.add_library_dir(parent);
        } else {
            self.cfg.add_library_dir(&entry.root_dir);
        }
        self.wallpapers = scan_library(&self.cfg.library_dirs);
        if let Some(idx) = self
            .wallpapers
            .iter()
            .position(|w| w.root_dir == entry.root_dir || w.entry_file == entry.entry_file)
        {
            self.switch_to_index(idx);
        } else {
            self.wallpapers.insert(0, entry);
            self.switch_to_index(0);
        }
    }

    fn handle_command(&mut self, cmd_id: u16) {
        if (CMD_WALLPAPER_BASE..=CMD_WALLPAPER_MAX).contains(&cmd_id) {
            let idx = (cmd_id - CMD_WALLPAPER_BASE) as usize;
            self.switch_to_index(idx);
            return;
        }
        match cmd_id {
            CMD_OPEN_FOLDER => {
                // Handled outside RefCell borrow in WM_COMMAND
            }
            CMD_RELOAD => {
                self.reload_library();
                if let Some(idx) = self.active_idx {
                    self.switch_to_index(idx);
                }
            }
            CMD_TOGGLE_PAUSE => {
                self.manual_paused = !self.manual_paused;
                self.sync_pause_state();
            }
            CMD_TOGGLE_MUTE => {
                self.cfg.muted = !self.cfg.muted;
                self.cfg.save();
                if let ActivePlayer::Video(ref vp) = self.player {
                    vp.set_muted(self.cfg.muted);
                }
            }
            CMD_FPS_30 => {
                self.cfg.target_fps = 30;
                self.cfg.save();
            }
            CMD_FPS_60 => {
                self.cfg.target_fps = 60;
                self.cfg.save();
            }
            CMD_FPS_VSYNC => {
                self.cfg.target_fps = 0;
                self.cfg.save();
            }
            CMD_FIT_COVER => {
                self.cfg.fit_mode = FitMode::Cover;
                self.cfg.save();
                if let ActivePlayer::Video(ref mut vp) = self.player {
                    vp.force_redraw();
                }
            }
            CMD_FIT_CONTAIN => {
                self.cfg.fit_mode = FitMode::Contain;
                self.cfg.save();
                if let ActivePlayer::Video(ref mut vp) = self.player {
                    vp.force_redraw();
                }
            }
            CMD_FIT_STRETCH => {
                self.cfg.fit_mode = FitMode::Stretch;
                self.cfg.save();
                if let ActivePlayer::Video(ref mut vp) = self.player {
                    vp.force_redraw();
                }
            }
            CMD_TOGGLE_LOW_MEM => {
                self.cfg.low_memory_mode = !self.cfg.low_memory_mode;
                self.cfg.save();
                if let Some(idx) = self.active_idx {
                    if self.wallpapers[idx].kind == WallpaperKind::Scene {
                        self.switch_to_index(idx);
                    }
                }
            }
            CMD_TOGGLE_PAUSE_FULLSCREEN => {
                self.cfg.pause_on_fullscreen = !self.cfg.pause_on_fullscreen;
                self.cfg.save();
                self.sync_pause_state();
            }
            CMD_TOGGLE_PAUSE_BATTERY => {
                self.cfg.pause_on_battery = !self.cfg.pause_on_battery;
                self.cfg.save();
                self.sync_pause_state();
            }
            CMD_TOGGLE_STARTUP => {
                let next = !is_startup_enabled();
                set_startup_enabled(next);
            }
            CMD_SHOW_STATS => {
                // Handled outside RefCell borrow in WM_COMMAND
            }
            CMD_EXIT => {
                self.need_quit = true;
                unsafe {
                    PostQuitMessage(0);
                }
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn render_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let windowed = WINDOWED_MODE.load(Ordering::Relaxed);
    if let Some(res) = default_wallpaper_wnd_checks(hwnd, msg, wparam, lparam, windowed) {
        return res;
    }
    match msg {
        WM_CLOSE if windowed => {
            APP_STATE.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut() {
                    if let Some(ref mut st) = *g {
                        st.need_quit = true;
                    }
                }
            });
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_DESTROY if windowed => {
            APP_STATE.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut() {
                    if let Some(ref mut st) = *g {
                        st.need_quit = true;
                    }
                }
            });
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => default_def_proc(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn ctrl_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY_CALLBACK => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP || ev == WM_CONTEXTMENU {
                let snap = APP_STATE.with(|cell| {
                    let Ok(guard) = cell.try_borrow() else {
                        return None;
                    };
                    let st = guard.as_ref()?;
                    Some((
                        st.cfg.clone(),
                        st.wallpapers.clone(),
                        st.active_idx,
                        st.manual_paused,
                        st.auto_pause_reason(),
                        power::private_memory_mb(),
                    ))
                });
                if let Some((cfg, wallpapers, active_idx, manual_paused, reason, mem)) = snap {
                    show_context_menu(
                        hwnd,
                        &cfg,
                        &wallpapers,
                        active_idx,
                        manual_paused,
                        reason,
                        mem,
                    );
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd_id = (wparam.0 & 0xFFFF) as u16;
            if cmd_id == CMD_DOWNLOAD_UI {
                let ico = HICON(APP_ICON_RAW.load(Ordering::Acquire) as *mut _);
                show_download_dialog(hwnd, ico);
                return LRESULT(0);
            }
            if cmd_id == CMD_BROWSE_STEAM {
                open_in_browser_or_shell("https://steamcommunity.com/workshop/browse/?appid=431960");
                return LRESULT(0);
            }
            if cmd_id == CMD_OPEN_DOWNLOADS {
                let dir = default_download_dir();
                let _ = std::fs::create_dir_all(&dir);
                open_in_browser_or_shell(&dir.to_string_lossy());
                return LRESULT(0);
            }
            if cmd_id == CMD_OPEN_FOLDER {
                if let Some(folder) = pick_wallpaper_folder(hwnd) {
                    APP_STATE.with(|cell| {
                        if let Ok(mut g) = cell.try_borrow_mut() {
                            if let Some(ref mut st) = *g {
                                if let Some(entry) = load_wallpaper_from_path(&folder) {
                                    if let Some(p) = entry.root_dir.parent() {
                                        st.cfg.add_library_dir(p);
                                    }
                                    st.reload_library();
                                    if let Some(idx) = st
                                        .wallpapers
                                        .iter()
                                        .position(|w| w.root_dir == entry.root_dir)
                                    {
                                        st.switch_to_index(idx);
                                    }
                                } else {
                                    st.cfg.add_library_dir(&folder);
                                    st.cfg.save();
                                    st.reload_library();
                                    if st.active_idx.is_none() && !st.wallpapers.is_empty() {
                                        st.switch_to_index(0);
                                    }
                                }
                            }
                        }
                    });
                }
                return LRESULT(0);
            }
            if cmd_id == CMD_SHOW_STATS {
                let text = APP_STATE.with(|cell| {
                    let Ok(guard) = cell.try_borrow() else {
                        return None;
                    };
                    let st = guard.as_ref()?;
                    let wp_info = st
                        .active_idx
                        .and_then(|i| st.wallpapers.get(i))
                        .map(|w| format!("{} ({})", w.title, w.kind.label()))
                        .unwrap_or_else(|| "None".to_string());
                    let res_info = match &st.player {
                        ActivePlayer::Video(vp) => {
                            let (vw, vh) = vp.native_size();
                            format!("Video {}x{} -> {}x{}", vw, vh, st.gfx.width, st.gfx.height)
                        }
                        ActivePlayer::Scene(sp) => {
                            let (sw, sh) = sp.scene_size();
                            format!("Scene {}x{} -> {}x{}", sw, sh, st.gfx.width, st.gfx.height)
                        }
                        ActivePlayer::None => format!("Idle ({}x{})", st.gfx.width, st.gfx.height),
                    };
                    let status = if st.manual_paused {
                        "Paused (Manual)".to_string()
                    } else if let Some(r) = st.auto_pause_reason() {
                        format!("Auto-Paused ({})", r)
                    } else {
                        "Playing".to_string()
                    };
                    let err_line = st
                        .last_error
                        .as_deref()
                        .map(|e| format!("\nLast Error: {}", e))
                        .unwrap_or_default();
                    Some(format!(
                        "RustWall v{}\nActive Wallpaper: {}\nPipeline: {}\nStatus: {}\nTarget FPS: {}\nLow-Memory Mode: {}\n\nPrivate Memory: {:.1} MB\nWorking Set: {:.1} MB{}",
                        CURRENT_VERSION,
                        wp_info,
                        res_info,
                        status,
                        if st.cfg.target_fps == 0 { "Monitor VSync".to_string() } else { format!("{} FPS", st.cfg.target_fps) },
                        if st.cfg.low_memory_mode { "Enabled" } else { "Disabled" },
                        power::private_memory_mb(),
                        power::working_set_mb(),
                        err_line
                    ))
                });
                if let Some(txt) = text {
                    let wide_txt: Vec<u16> = txt.encode_utf16().chain(std::iter::once(0)).collect();
                    MessageBoxW(
                        hwnd,
                        PCWSTR(wide_txt.as_ptr()),
                        w!("RustWall Status & Memory"),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
                return LRESULT(0);
            }
            if cmd_id == CMD_CHECK_UPDATE {
                APP_STATE.with(|cell| {
                    if let Ok(g) = cell.try_borrow() {
                        if let Some(st) = g.as_ref() {
                            if let Some(ref tray) = st.tray {
                                tray.update_tip("RustWall: Checking for updates...");
                            }
                        }
                    }
                });
                spawn_update_check(hwnd, WM_APP_UPDATE_CHECK);
                return LRESULT(0);
            }
            APP_STATE.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut() {
                    if let Some(ref mut st) = *g {
                        st.handle_command(cmd_id);
                    }
                }
            });
            LRESULT(0)
        }
        WM_APP_APPLY_DOWNLOAD => {
            if lparam.0 != 0 {
                let path = *Box::from_raw(lparam.0 as *mut PathBuf);
                let path_s = path.to_string_lossy().into_owned();
                APP_STATE.with(|cell| {
                    if let Ok(mut g) = cell.try_borrow_mut() {
                        if let Some(ref mut st) = *g {
                            st.switch_to_path(&path_s);
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_APP_UPDATE_CHECK => {
            APP_STATE.with(|cell| {
                if let Ok(g) = cell.try_borrow() {
                    if let Some(st) = g.as_ref() {
                        if let Some(ref tray) = st.tray {
                            let tip = st
                                .active_idx
                                .and_then(|i| st.wallpapers.get(i))
                                .map(|w| format!("RustWall: {}", w.title))
                                .unwrap_or_else(|| "RustWall Live Wallpaper".to_string());
                            tray.update_tip(&tip);
                        }
                    }
                }
            });
            if lparam.0 != 0 {
                let outcome = *Box::from_raw(lparam.0 as *mut Result<UpdateCheckOutcome, String>);
                if let Some((url, name)) = prompt_update_outcome(hwnd, &outcome) {
                    spawn_installer_download(
                        url,
                        name,
                        hwnd,
                        WM_APP_UPDATE_PROG,
                        WM_APP_UPDATE_DONE,
                    );
                }
            }
            LRESULT(0)
        }
        WM_APP_UPDATE_PROG => {
            if lparam.0 != 0 {
                let p = Box::from_raw(lparam.0 as *mut UpdateProgress);
                APP_STATE.with(|cell| {
                    if let Ok(g) = cell.try_borrow() {
                        if let Some(st) = g.as_ref() {
                            if let Some(ref tray) = st.tray {
                                tray.update_tip(&format!("RustWall: {}", p.msg));
                            }
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_APP_UPDATE_DONE => {
            if lparam.0 != 0 {
                let res = *Box::from_raw(lparam.0 as *mut Result<PathBuf, String>);
                match res {
                    Ok(_) => {
                        APP_STATE.with(|cell| {
                            if let Ok(mut g) = cell.try_borrow_mut() {
                                if let Some(ref mut st) = *g {
                                    st.need_quit = true;
                                }
                            }
                        });
                        PostQuitMessage(0);
                    }
                    Err(e) => {
                        let text = format!("Update download failed:\n{}", e);
                        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                        MessageBoxW(
                            hwnd,
                            PCWSTR(wide.as_ptr()),
                            w!("RustWall Update Error"),
                            MB_OK | MB_ICONERROR,
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_COPYDATA => {
            let cds = &*(lparam.0 as *const COPYDATASTRUCT);
            if cds.dwData == IPC_QUIT_MAGIC {
                APP_STATE.with(|cell| {
                    if let Ok(mut g) = cell.try_borrow_mut() {
                        if let Some(ref mut st) = *g {
                            st.need_quit = true;
                        }
                    }
                });
                PostQuitMessage(0);
                return LRESULT(1);
            }
            if cds.dwData == IPC_MAGIC && !cds.lpData.is_null() && cds.cbData > 0 {
                let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
                if let Ok(path_str) = std::str::from_utf8(bytes) {
                    let owned = path_str.to_string();
                    APP_STATE.with(|cell| {
                        if let Ok(mut g) = cell.try_borrow_mut() {
                            if let Some(ref mut st) = *g {
                                st.switch_to_path(&owned);
                            }
                        }
                    });
                }
                return LRESULT(1);
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            APP_STATE.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut() {
                    if let Some(ref mut st) = *g {
                        if !st.windowed {
                            let mon = primary_monitor_rect();
                            let _ = attach_to_desktop(st.render_hwnd, mon);
                            let w = (mon.right - mon.left).max(1) as u32;
                            let h = (mon.bottom - mon.top).max(1) as u32;
                            let _ = st.gfx.resize(w, h);
                            if let ActivePlayer::Video(ref mut vp) = st.player {
                                vp.force_redraw();
                            }
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_WTSSESSION_CHANGE => {
            let code = wparam.0 as u32;
            APP_STATE.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut() {
                    if let Some(ref mut st) = *g {
                        if code == WTS_SESSION_LOCK {
                            st.session_locked = true;
                            st.sync_pause_state();
                        } else if code == WTS_SESSION_UNLOCK {
                            st.session_locked = false;
                            st.sync_pause_state();
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            if wparam.0 as u32 == PBT_POWERSETTINGCHANGE && lparam.0 != 0 {
                let ps = &*(lparam.0 as *const POWERBROADCAST_SETTING);
                if ps.PowerSetting == GUID_CONSOLE_DISPLAY_STATE && ps.DataLength >= 4 {
                    let state = std::ptr::read_unaligned(ps.Data.as_ptr() as *const u32);
                    APP_STATE.with(|cell| {
                        if let Ok(mut g) = cell.try_borrow_mut() {
                            if let Some(ref mut st) = *g {
                                st.display_off = state == 0;
                                st.sync_pause_state();
                            }
                        }
                    });
                }
            }
            LRESULT(1)
        }
        WM_DESTROY => {
            APP_STATE.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut() {
                    if let Some(ref mut st) = *g {
                        st.need_quit = true;
                    }
                }
            });
            PostQuitMessage(0);
            LRESULT(0)
        }
        other if other != 0 && other == WM_TASKBAR_CREATED.load(Ordering::Relaxed) => {
            APP_STATE.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut() {
                    if let Some(ref mut st) = *g {
                        if !st.windowed {
                            let mon = primary_monitor_rect();
                            let _ = attach_to_desktop(st.render_hwnd, mon);
                            let active_title = st
                                .active_idx
                                .and_then(|i| st.wallpapers.get(i))
                                .map(|w| w.title.clone());
                            if let Some(ref mut tray) = st.tray {
                                let tip = match active_title {
                                    Some(t) => format!("RustWall: {}", t),
                                    None => "RustWall Live Wallpaper".to_string(),
                                };
                                tray.add(&tip);
                            }
                        }
                    }
                }
            });
            LRESULT(0)
        }
        _ => default_def_proc(hwnd, msg, wparam, lparam),
    }
}

fn wait_precise_or_msg(timer: Option<HANDLE>, dur: Duration) {
    let ms = (dur.as_millis() as u32).max(1);
    unsafe {
        if let Some(t) = timer {
            let due_100ns = -((dur.as_nanos() as i64 / 100).max(1000));
            if SetWaitableTimer(t, &due_100ns, 0, None, None, false).is_ok() {
                let handles = [t];
                MsgWaitForMultipleObjects(Some(&handles), false, ms + 5, QS_ALLINPUT);
                return;
            }
        }
        MsgWaitForMultipleObjects(None, false, ms, QS_ALLINPUT);
    }
}

fn find_running_controller() -> Option<HWND> {
    unsafe {
        if let Ok(h) = FindWindowW(w!("RustWallControllerClass"), PCWSTR::null()) {
            if !h.0.is_null() {
                return Some(h);
            }
        }
        if let Ok(h) = FindWindowW(w!("RustWallDesktopWindowClass"), PCWSTR::null()) {
            if !h.0.is_null() {
                return Some(h);
            }
        }
    }
    None
}

fn send_quit_to_running_instance() {
    unsafe {
        if let Some(existing) = find_running_controller() {
            let cds = COPYDATASTRUCT {
                dwData: IPC_QUIT_MAGIC,
                cbData: 0,
                lpData: std::ptr::null_mut(),
            };
            let _ = SendMessageW(
                existing,
                WM_COPYDATA,
                WPARAM(0),
                LPARAM(&cds as *const _ as isize),
            );
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(50));
                if find_running_controller().is_none() {
                    break;
                }
            }
        }
    }
}

fn try_forward_to_running_instance(wallpaper_arg: Option<&str>) -> bool {
    unsafe {
        let Ok(mutex) = CreateMutexW(None, false, w!("Local\\RustWallSingleInstanceMutex")) else {
            return false;
        };
        let _keep_alive = mutex;
        let already = windows::Win32::Foundation::GetLastError() == ERROR_ALREADY_EXISTS;
        if already {
            if let Some(wp) = wallpaper_arg {
                if let Some(existing) = find_running_controller() {
                    let bytes = wp.as_bytes();
                    let cds = COPYDATASTRUCT {
                        dwData: IPC_MAGIC,
                        cbData: bytes.len() as u32,
                        lpData: bytes.as_ptr() as *mut _,
                    };
                    let _ = SendMessageW(
                        existing,
                        WM_COPYDATA,
                        WPARAM(0),
                        LPARAM(&cds as *const _ as isize),
                    );
                    return true;
                }
            }
            return true;
        }
        // Keep mutex open for process lifetime without closing HANDLE
        let _ = _keep_alive;
        false
    }
}

fn main() {
    let mut opts = parse_cli();

    if opts.quit {
        send_quit_to_running_instance();
        return;
    }

    if opts.help || opts.list || opts.bench_secs.is_some() || opts.download.is_some() || opts.check_update {
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }

    if opts.help {
        println!(
            concat!(
                "RustWall - Ultra-low-memory Live Wallpaper Engine\n",
                "Usage: rustwall [OPTIONS] [WALLPAPER_PATH]\n\n",
                "Options:\n",
                "  -w, --wallpaper <PATH>   Wallpaper folder, project.json, scene.pkg, or video file\n",
                "      --download <URL|ID>  Download from YouTube/web URL, direct video URL, or Steam ID\n",
                "      --max-res <HEIGHT>   Max height for video downloads (1080, 1440, 2160; default 1440)\n",
                "  -d, --dir <DIR>          Add library directory to scan\n",
                "      --fps <N>            Target FPS (30, 60, or 0 for Monitor VSync)\n",
                "      --fit <MODE>         cover | contain | stretch\n",
                "      --windowed [WxH]     Run in a normal preview window (default 1280x720)\n",
                "      --no-tray            Disable system tray icon\n",
                "      --list               List discovered wallpapers and exit\n",
                "      --check-update       Check GitHub for a newer RustWall release and exit\n",
                "      --bench <SECS>       Run for N seconds, print memory & FPS stats, and exit\n",
                "      --quit               Gracefully stop a running RustWall instance\n",
                "  -h, --help               Show this help"
            )
        );
        return;
    }

    if opts.check_update {
        match check_for_updates() {
            Ok(UpdateCheckOutcome::UpdateAvailable(info)) => {
                println!(
                    "Update available: v{} (current: v{}) -> {}",
                    info.version, CURRENT_VERSION, info.html_url
                );
            }
            Ok(UpdateCheckOutcome::UpToDate { latest }) => {
                println!(
                    "RustWall v{} is up to date (latest: v{}).",
                    CURRENT_VERSION, latest
                );
            }
            Ok(UpdateCheckOutcome::NoPublishedReleases) => {
                println!(
                    "RustWall v{} is up to date (no newer GitHub Releases yet).",
                    CURRENT_VERSION
                );
            }
            Err(e) => {
                eprintln!("Update check failed: {}", e);
            }
        }
        return;
    }

    if let Some(ref dl_target) = opts.download {
        let steam_dirs = steam_workshop_dirs();
        match download_wallpaper(dl_target, opts.max_res, &steam_dirs, |_pct, msg| {
            println!("{}", msg);
        }) {
            Ok(DownloadOutcome::Ready(path)) => {
                println!("Downloaded wallpaper: {}", path.display());
                opts.wallpaper = Some(path.to_string_lossy().into_owned());
                if try_forward_to_running_instance(opts.wallpaper.as_deref()) {
                    println!("Applied to running RustWall instance.");
                    return;
                }
            }
            Ok(DownloadOutcome::SteamActionOpened { message }) => {
                println!("{}", message);
                return;
            }
            Err(e) => {
                eprintln!("Download failed: {}", e);
                return;
            }
        }
    }

    let mut cfg = AppConfig::load();
    if let Some(ref dir) = opts.dir {
        cfg.add_library_dir(&PathBuf::from(dir));
        cfg.save();
    }
    if let Some(fps) = opts.fps {
        cfg.target_fps = fps;
        cfg.save();
    }
    if let Some(fit) = opts.fit {
        cfg.fit_mode = fit;
        cfg.save();
    }

    if opts.list {
        let list = scan_library(&cfg.library_dirs);
        println!("Discovered {} wallpaper(s):", list.len());
        for w in list {
            println!("  [{}] {} -> {}", w.kind.label(), w.title, w.root_dir.display());
        }
        return;
    }

    // Only enforce single-instance when running as normal desktop tray daemon (not --bench)
    if opts.bench_secs.is_none() && !opts.windowed {
        if try_forward_to_running_instance(opts.wallpaper.as_deref()) {
            return;
        }
    }

    enable_dpi_awareness();
    WINDOWED_MODE.store(opts.windowed, Ordering::Relaxed);
    WM_TASKBAR_CREATED.store(register_taskbar_created_msg(), Ordering::Relaxed);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let icon = create_app_icon();
    APP_ICON_RAW.store(icon.0 as isize, Ordering::Release);
    let (ctrl_hwnd, _power_notify) = match create_controller_window(icon, ctrl_wnd_proc) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("Failed to create controller window: {:?}", e);
            return;
        }
    };
    let (render_hwnd, rect, attach_res) =
        match create_wallpaper_window(opts.windowed, opts.window_size, icon, render_wnd_proc) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("Failed to create wallpaper window: {:?}", e);
                return;
            }
        };

    let width = (rect.right - rect.left).max(1) as u32;
    let height = (rect.bottom - rect.top).max(1) as u32;
    let gfx = match GfxDevice::new(render_hwnd, width, height) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("Failed to initialize D3D11: {:?}", e);
            return;
        }
    };

    let tray = if !opts.no_tray && opts.bench_secs.is_none() {
        Some(TrayIcon::new(ctrl_hwnd, icon))
    } else {
        None
    };

    let wallpapers = scan_library(&cfg.library_dirs);
    let state = AppState {
        ctrl_hwnd,
        render_hwnd,
        windowed: opts.windowed,
        cfg: cfg.clone(),
        wallpapers,
        active_idx: None,
        gfx,
        player: ActivePlayer::None,
        manual_paused: false,
        session_locked: false,
        display_off: false,
        fullscreen_occluded: false,
        on_battery: power::is_on_battery(),
        last_error: None,
        need_quit: false,
        tray,
    };

    APP_STATE.with(|cell| {
        *cell.borrow_mut() = Some(state);
    });

    // Load requested wallpaper or saved active wallpaper or first discovered wallpaper
    APP_STATE.with(|cell| {
        if let Some(ref mut st) = *cell.borrow_mut() {
            if let Some(ref wp) = opts.wallpaper {
                st.switch_to_path(wp);
            } else if let Some(ref saved) = st.cfg.active_wallpaper.clone() {
                st.switch_to_path(saved);
            } else if !st.wallpapers.is_empty() {
                st.switch_to_index(0);
            }
        }
    });

    let high_res_timer = unsafe {
        CreateWaitableTimerExW(
            None,
            PCWSTR::null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )
        .ok()
    };

    let bench_start = Instant::now();
    let startup_cpu_ms = power::process_cpu_ms();
    let mut last_frame = Instant::now();
    let mut last_env_poll = Instant::now();
    let mut bench_frames: u64 = 0;
    let mut dumped = false;

    let mut msg = MSG::default();
    'main_loop: loop {
        unsafe {
            while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'main_loop;
                }
                let dlg = active_dialog_hwnd();
                if !dlg.0.is_null() && IsDialogMessageW(dlg, &msg).as_bool() {
                    continue;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let should_quit = APP_STATE.with(|cell| {
            cell.borrow().as_ref().map(|s| s.need_quit).unwrap_or(true)
        });
        if should_quit {
            break;
        }

        if let Some(secs) = opts.bench_secs {
            if bench_start.elapsed().as_secs_f32() >= secs {
                break;
            }
        }

        // Poll fullscreen occlusion & battery status every 250ms (negligible overhead)
        if last_env_poll.elapsed() >= Duration::from_millis(250) {
            last_env_poll = Instant::now();
            APP_STATE.with(|cell| {
                if let Some(ref mut st) = *cell.borrow_mut() {
                    let fs = if st.windowed {
                        false
                    } else {
                        power::is_fullscreen_occluding(st.render_hwnd)
                    };
                    let bat = power::is_on_battery();
                    if fs != st.fullscreen_occluded || bat != st.on_battery {
                        st.fullscreen_occluded = fs;
                        st.on_battery = bat;
                        st.sync_pause_state();
                    }
                }
            });
        }

        let (paused, target_fps) = APP_STATE.with(|cell| {
            let g = cell.borrow();
            let st = g.as_ref().unwrap();
            (st.effective_paused(), st.cfg.target_fps)
        });

        if paused {
            unsafe {
                MsgWaitForMultipleObjects(None, false, 250, QS_ALLINPUT);
            }
            last_frame = Instant::now();
            continue;
        }

        let now = Instant::now();
        let dt = (now - last_frame).as_secs_f32().clamp(0.0001, 0.1);
        let min_frame_dur = if target_fps > 0 {
            Duration::from_secs_f64(1.0 / target_fps as f64)
        } else {
            Duration::ZERO
        };

        if target_fps > 0 && (now - last_frame) < min_frame_dur {
            let rem = min_frame_dur - (now - last_frame);
            wait_precise_or_msg(high_res_timer, rem);
            continue;
        }
        if target_fps > 0 && (now - last_frame) < min_frame_dur * 2 {
            last_frame += min_frame_dur;
        } else {
            last_frame = now;
        }

        let want_dump = !dumped && bench_frames >= 60;
        let dump_ref = if want_dump { opts.dump_frame.as_deref() } else { None };
        let presented = APP_STATE.with(|cell| {
            let mut g = cell.borrow_mut();
            let st = g.as_mut().unwrap();
            let fit = st.cfg.fit_mode;
            let vsync = st.cfg.target_fps == 0;
            match st.player {
                ActivePlayer::Video(ref mut vp) => {
                    if vp.has_error() && st.last_error.is_none() {
                        st.last_error = Some("MediaFoundation reported playback error".to_string());
                    }
                    if vp.tick_and_render(&st.gfx, fit) {
                        if let Some(p) = dump_ref {
                            if let Err(e) = st.gfx.save_backbuffer_png(p) {
                                st.last_error = Some(e);
                            }
                            dumped = true;
                        }
                        st.gfx.wait_frame_latency(16);
                        st.gfx.present(vsync);
                        true
                    } else {
                        false
                    }
                }
                ActivePlayer::Scene(ref mut sp) => {
                    st.gfx.wait_frame_latency(16);
                    sp.render(&st.gfx, dt, fit);
                    if let Some(p) = dump_ref {
                        if let Err(e) = st.gfx.save_backbuffer_png(p) {
                            st.last_error = Some(e);
                        }
                        dumped = true;
                    }
                    st.gfx.present(vsync);
                    true
                }
                ActivePlayer::None => false,
            }
        });

        if presented {
            bench_frames += 1;
            if bench_frames == 10 {
                power::trim_working_set();
            }
        } else {
            wait_precise_or_msg(high_res_timer, Duration::from_millis(2));
        }
    }

    if let Some(t) = high_res_timer {
        unsafe {
            let _ = CloseHandle(t);
        }
    }

    if let Some(_secs) = opts.bench_secs {
        let elapsed = bench_start.elapsed().as_secs_f32().max(0.001);
        let total_cpu_ms = power::process_cpu_ms();
        let steady_cpu_ms = (total_cpu_ms - startup_cpu_ms).max(0.0);
        APP_STATE.with(|cell| {
            let g = cell.borrow();
            if let Some(st) = g.as_ref() {
                let kind_lbl = st
                    .active_idx
                    .and_then(|i| st.wallpapers.get(i))
                    .map(|w| format!("{} [{}]", w.title, w.kind.label()))
                    .unwrap_or_else(|| "None".to_string());
                let hw_info = match &st.player {
                    ActivePlayer::Video(vp) => format!("hw_decode={}", vp.is_hw_decoded()),
                    ActivePlayer::Scene(_) => "gpu_scene=true".to_string(),
                    ActivePlayer::None => "idle".to_string(),
                };
                let err_str = st.last_error.as_deref().unwrap_or("None");
                println!(
                    "BENCH_RESULT wallpaper=\"{}\" gpu=\"{}\" {} attach={:?} size={}x{} frames={} elapsed={:.2}s fps={:.1} startup_cpu_ms={:.1} steady_cpu_ms={:.1} private_mb={:.2} working_set_mb={:.2} error=\"{}\"",
                    kind_lbl,
                    st.gfx.adapter_name,
                    hw_info,
                    attach_res,
                    st.gfx.width,
                    st.gfx.height,
                    bench_frames,
                    elapsed,
                    bench_frames as f32 / elapsed,
                    startup_cpu_ms,
                    steady_cpu_ms,
                    power::private_memory_mb(),
                    power::working_set_mb(),
                    err_str
                );
            }
        });
    }

    APP_STATE.with(|cell| {
        if let Some(st) = cell.borrow_mut().take() {
            let ctrl = st.ctrl_hwnd;
            let render = st.render_hwnd;
            drop(st);
            unsafe {
                let _ = DestroyWindow(render);
                let _ = DestroyWindow(ctrl);
            }
        }
    });

    unsafe {
        CoUninitialize();
    }
}
