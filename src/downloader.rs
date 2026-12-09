use serde::Deserialize;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_INTERNET_SCHEME_HTTPS, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS, WINHTTP_QUERY_CONTENT_LENGTH,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const YT_DLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadSourceKind {
    DirectVideo,
    YtDlp,
    SteamWorkshop(String),
}

#[derive(Debug, Clone)]
pub struct SteamItemDetails {
    pub id: String,
    pub title: String,
    pub app_id: u32,
    pub file_size: u64,
}

#[derive(Debug, Clone)]
pub enum DownloadOutcome {
    Ready(PathBuf),
    SteamActionOpened {
        message: String,
    },
}

pub fn default_download_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("RustWall").join("wallpapers")
}

pub fn tools_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("RustWall").join("tools")
}

pub fn open_in_browser_or_shell(target: &str) {
    let wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn classify_input(raw: &str) -> Result<DownloadSourceKind, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Please enter a video URL, YouTube link, or Steam Workshop URL/ID.".into());
    }

    if trimmed.chars().all(|c| c.is_ascii_digit()) && trimmed.len() >= 6 {
        return Ok(DownloadSourceKind::SteamWorkshop(trimmed.to_string()));
    }

    if let Some(id) = extract_steam_workshop_id(trimmed) {
        return Ok(DownloadSourceKind::SteamWorkshop(id));
    }

    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("Unsupported input. Enter an http(s) URL or a Steam Workshop ID.".into());
    }

    let path_part = lower.split(['?', '#']).next().unwrap_or("");
    if [".mp4", ".mkv", ".webm", ".mov", ".m4v", ".avi", ".wmv"]
        .iter()
        .any(|ext| path_part.ends_with(ext))
    {
        return Ok(DownloadSourceKind::DirectVideo);
    }

    Ok(DownloadSourceKind::YtDlp)
}

pub fn extract_steam_workshop_id(input: &str) -> Option<String> {
    let lower = input.to_ascii_lowercase();
    if lower.contains("steamcommunity.com") || lower.starts_with("steam://") {
        if let Some(pos) = lower.find("id=") {
            let digits: String = input[pos + 3..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if digits.len() >= 6 {
                return Some(digits);
            }
        }
        if let Some(pos) = lower.rfind('/') {
            let digits: String = input[pos + 1..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if digits.len() >= 6 {
                return Some(digits);
            }
        }
    }
    None
}

pub fn download_wallpaper<F>(
    input: &str,
    max_height: u32,
    steam_dirs: &[PathBuf],
    mut on_progress: F,
) -> Result<DownloadOutcome, String>
where
    F: FnMut(Option<u32>, &str),
{
    let kind = classify_input(input)?;
    let out_root = default_download_dir();
    fs::create_dir_all(&out_root)
        .map_err(|e| format!("Failed to create download folder: {}", e))?;

    match kind {
        DownloadSourceKind::DirectVideo => {
            let path = download_direct_video(input.trim(), &out_root, &mut on_progress)?;
            Ok(DownloadOutcome::Ready(path))
        }
        DownloadSourceKind::YtDlp => {
            let path = download_via_ytdlp(input.trim(), max_height, &out_root, &mut on_progress)?;
            Ok(DownloadOutcome::Ready(path))
        }
        DownloadSourceKind::SteamWorkshop(id) => {
            handle_steam_workshop(&id, steam_dirs, &mut on_progress)
        }
    }
}

fn download_direct_video<F>(
    url: &str,
    out_root: &Path,
    on_progress: &mut F,
) -> Result<PathBuf, String>
where
    F: FnMut(Option<u32>, &str),
{
    on_progress(Some(0), "Connecting to video URL...");
    let clean_path = url.split(['?', '#']).next().unwrap_or("wallpaper.mp4");
    let raw_name = clean_path.rsplit('/').next().unwrap_or("wallpaper.mp4");
    let stem = raw_name
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or("video_wallpaper");
    let ext = raw_name
        .rsplit_once('.')
        .map(|(_, e)| e)
        .unwrap_or("mp4");
    let title = sanitize_title(stem);
    let wp_dir = unique_wallpaper_dir(out_root, &title);
    fs::create_dir_all(&wp_dir)
        .map_err(|e| format!("Failed to create {}: {}", wp_dir.display(), e))?;
    let video_file = format!("wallpaper.{}", ext.to_ascii_lowercase());
    let dest = wp_dir.join(&video_file);

    winhttp_download_file(url, &dest, |got, total| {
        if let Some(tot) = total.filter(|&t| t > 0) {
            let pct = ((got as f64 / tot as f64) * 100.0).round().clamp(0.0, 100.0) as u32;
            on_progress(
                Some(pct),
                &format!(
                    "Downloading {:.1} / {:.1} MB ({}%)...",
                    got as f64 / (1024.0 * 1024.0),
                    tot as f64 / (1024.0 * 1024.0),
                    pct
                ),
            );
        } else {
            on_progress(
                None,
                &format!("Downloading {:.1} MB...", got as f64 / (1024.0 * 1024.0)),
            );
        }
    })?;

    write_video_project_json(&wp_dir, &title, &video_file, Some(url))?;
    on_progress(Some(100), "Download complete.");
    Ok(wp_dir)
}

fn download_via_ytdlp<F>(
    url: &str,
    max_height: u32,
    out_root: &Path,
    on_progress: &mut F,
) -> Result<PathBuf, String>
where
    F: FnMut(Option<u32>, &str),
{
    let ytdlp = ensure_yt_dlp(on_progress)?;
    on_progress(Some(5), "Fetching video metadata...");

    let title_out = Command::new(&ytdlp)
        .creation_flags(CREATE_NO_WINDOW)
        .args(["--no-playlist", "--print", "title", url])
        .output();

    let title = match title_out {
        Ok(o) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            if s.is_empty() {
                "Web Video Wallpaper".to_string()
            } else {
                s
            }
        }
        _ => "Web Video Wallpaper".to_string(),
    };

    let folder_slug = sanitize_title(&title);
    let wp_dir = unique_wallpaper_dir(out_root, &folder_slug);
    fs::create_dir_all(&wp_dir)
        .map_err(|e| format!("Failed to create {}: {}", wp_dir.display(), e))?;

    let out_template = wp_dir.join("wallpaper.%(ext)s");
    // Prefer single-file MP4 (H.264/AVC1 preferred for hardware DXVA) so ffmpeg isn't required
    let fmt = format!(
        "bestvideo[vcodec^=avc1][height<={h}][ext=mp4]/best[height<={h}][ext=mp4]/bestvideo[height<={h}]/best[height<={h}]/best",
        h = max_height
    );

    on_progress(Some(10), &format!("Downloading \"{}\" (up to {}p)...", title, max_height));
    let mut child = Command::new(&ytdlp)
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "--no-playlist",
            "--newline",
            "-f",
            &fmt,
            "-o",
            &out_template.to_string_lossy(),
            url,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to launch yt-dlp: {}", e))?;

    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if let Some(pct) = parse_ytdlp_percent(&line) {
                on_progress(
                    Some(pct.round().clamp(0.0, 100.0) as u32),
                    &format!("Downloading \"{}\": {:.1}%", title, pct),
                );
            }
        }
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("yt-dlp wait failed: {}", e))?;
    if !output.status.success() {
        let _ = fs::remove_dir_all(&wp_dir);
        let err_txt = String::from_utf8_lossy(&output.stderr);
        let tail = err_txt.lines().last().unwrap_or("yt-dlp failed");
        return Err(format!("yt-dlp error: {}", tail));
    }

    let video_file = fs::read_dir(&wp_dir)
        .ok()
        .and_then(|rd| {
            rd.flatten().find_map(|entry| {
                let p = entry.path();
                let name = p.file_name()?.to_string_lossy().into_owned();
                if p.is_file() && !name.eq_ignore_ascii_case("project.json") && !name.ends_with(".part") {
                    Some(name)
                } else {
                    None
                }
            })
        })
        .ok_or_else(|| "yt-dlp finished without producing a video file".to_string())?;

    write_video_project_json(&wp_dir, &title, &video_file, Some(url))?;
    on_progress(Some(100), &format!("Downloaded \"{}\"", title));
    Ok(wp_dir)
}

fn handle_steam_workshop<F>(
    id: &str,
    steam_dirs: &[PathBuf],
    on_progress: &mut F,
) -> Result<DownloadOutcome, String>
where
    F: FnMut(Option<u32>, &str),
{
    on_progress(Some(15), &format!("Checking local Steam Workshop folder for {}...", id));
    for dir in steam_dirs {
        let candidate = dir.join(id);
        if candidate.is_dir() {
            on_progress(Some(100), "Found already downloaded in Steam Workshop folder!");
            return Ok(DownloadOutcome::Ready(candidate));
        }
    }

    on_progress(Some(40), "Querying official Steam Workshop item details...");
    let details = fetch_steam_item_details(id).unwrap_or(SteamItemDetails {
        id: id.to_string(),
        title: format!("Workshop Item {}", id),
        app_id: 431960,
        file_size: 0,
    });

    // Open official Steam Workshop item page in Steam client so user can subscribe legitimately
    let steam_uri = format!("steam://url/CommunityFilePage/{}", details.id);
    open_in_browser_or_shell(&steam_uri);

    let size_hint = if details.file_size > 0 {
        format!(" ({:.1} MB)", details.file_size as f64 / (1024.0 * 1024.0))
    } else {
        String::new()
    };
    let msg = format!(
        "Opened \"{}\" (App {}, ID {}{}) in Steam.\nClick Subscribe in Steam to download it with your Steam account, then click Reload Wallpapers in RustWall.",
        details.title, details.app_id, details.id, size_hint
    );
    on_progress(Some(100), "Opened in Steam client for subscription.");
    Ok(DownloadOutcome::SteamActionOpened { message: msg })
}

pub fn fetch_steam_item_details(id: &str) -> Result<SteamItemDetails, String> {
    let body = format!("itemcount=1&publishedfileids%5B0%5D={}", id);
    let resp = winhttp_post_form(
        "https://api.steampowered.com/ISteamRemoteStorage/GetPublishedFileDetails/v1/",
        &body,
    )?;

    #[derive(Deserialize)]
    struct Root {
        response: Option<Resp>,
    }
    #[derive(Deserialize)]
    struct Resp {
        #[serde(default)]
        publishedfiledetails: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        title: Option<String>,
        consumer_app_id: Option<u32>,
        file_size: Option<serde_json::Value>,
    }

    let parsed: Root =
        serde_json::from_str(&resp).map_err(|e| format!("Steam API JSON error: {}", e))?;
    let item = parsed
        .response
        .and_then(|r| r.publishedfiledetails.into_iter().next())
        .ok_or_else(|| "Steam API returned no item details".to_string())?;

    let file_size = match item.file_size {
        Some(serde_json::Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(serde_json::Value::String(s)) => s.parse::<u64>().unwrap_or(0),
        _ => 0,
    };

    Ok(SteamItemDetails {
        id: id.to_string(),
        title: item
            .title
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("Workshop {}", id)),
        app_id: item.consumer_app_id.unwrap_or(431960),
        file_size,
    })
}

pub fn ensure_yt_dlp<F>(on_progress: &mut F) -> Result<PathBuf, String>
where
    F: FnMut(Option<u32>, &str),
{
    let own = tools_dir().join("yt-dlp.exe");
    if own.is_file() {
        return Ok(own);
    }
    // Reuse W.E.B.'s yt-dlp if already installed locally
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        let web_ytdlp = local.join("W.E.B").join("tools").join("yt-dlp.exe");
        if web_ytdlp.is_file() {
            return Ok(web_ytdlp);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join("yt-dlp.exe");
            if cand.is_file() {
                return Ok(cand);
            }
        }
    }

    fs::create_dir_all(tools_dir())
        .map_err(|e| format!("Failed to create tools dir: {}", e))?;
    let tmp = tools_dir().join("yt-dlp.exe.part");
    on_progress(Some(0), "Downloading yt-dlp helper (one-time setup)...");
    winhttp_download_file(YT_DLP_URL, &tmp, |got, total| {
        if let Some(tot) = total.filter(|&t| t > 0) {
            let pct = ((got as f64 / tot as f64) * 100.0).round().clamp(0.0, 100.0) as u32;
            on_progress(Some(pct), &format!("Downloading yt-dlp ({}%)...", pct));
        }
    })?;
    fs::rename(&tmp, &own).map_err(|e| format!("Failed to finalize yt-dlp.exe: {}", e))?;
    Ok(own)
}

fn parse_ytdlp_percent(line: &str) -> Option<f32> {
    if !line.contains("[download]") {
        return None;
    }
    for tok in line.split_whitespace() {
        if let Some(num) = tok.strip_suffix('%') {
            if let Ok(v) = num.parse::<f32>() {
                return Some(v);
            }
        }
    }
    None
}

fn write_video_project_json(
    wp_dir: &Path,
    title: &str,
    file_name: &str,
    source_url: Option<&str>,
) -> Result<(), String> {
    let mut obj = serde_json::Map::new();
    obj.insert("title".into(), serde_json::Value::String(title.to_string()));
    obj.insert("type".into(), serde_json::Value::String("video".into()));
    obj.insert("file".into(), serde_json::Value::String(file_name.to_string()));
    if let Some(u) = source_url {
        obj.insert("sourceurl".into(), serde_json::Value::String(u.to_string()));
    }
    let json = serde_json::to_string_pretty(&serde_json::Value::Object(obj))
        .map_err(|e| e.to_string())?;
    fs::write(wp_dir.join("project.json"), json)
        .map_err(|e| format!("Failed to write project.json: {}", e))
}

fn sanitize_title(raw: &str) -> String {
    let invalid: HashSet<char> = ['<', '>', ':', '"', '/', '\\', '|', '?', '*']
        .into_iter()
        .collect();
    let cleaned: String = raw
        .chars()
        .map(|c| if invalid.contains(&c) || c.is_control() { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').to_string();
    if trimmed.is_empty() {
        "wallpaper".to_string()
    } else {
        trimmed.chars().take(64).collect()
    }
}

fn unique_wallpaper_dir(root: &Path, name: &str) -> PathBuf {
    let first = root.join(name);
    if !first.exists() {
        return first;
    }
    for idx in 2..1000 {
        let cand = root.join(format!("{}_{}", name, idx));
        if !cand.exists() {
            return cand;
        }
    }
    root.join(format!("{}_{}", name, std::process::id()))
}

struct ParsedUrl {
    host: String,
    port: u16,
    path_and_query: String,
    is_https: bool,
}

fn crack_url(url: &str) -> Result<ParsedUrl, String> {
    let wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    let mut host_buf = vec![0u16; 256];
    let mut path_buf = vec![0u16; 2048];
    let mut extra_buf = vec![0u16; 2048];
    let mut comp = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: PWSTR(host_buf.as_mut_ptr()),
        dwHostNameLength: host_buf.len() as u32,
        lpszUrlPath: PWSTR(path_buf.as_mut_ptr()),
        dwUrlPathLength: path_buf.len() as u32,
        lpszExtraInfo: PWSTR(extra_buf.as_mut_ptr()),
        dwExtraInfoLength: extra_buf.len() as u32,
        ..Default::default()
    };
    unsafe {
        WinHttpCrackUrl(&wide[..wide.len() - 1], 0, &mut comp)
            .map_err(|e| format!("Invalid URL: {:?}", e))?;
    }
    let host = String::from_utf16_lossy(&host_buf[..comp.dwHostNameLength as usize]);
    let path = String::from_utf16_lossy(&path_buf[..comp.dwUrlPathLength as usize]);
    let extra = String::from_utf16_lossy(&extra_buf[..comp.dwExtraInfoLength as usize]);
    let path_and_query = if path.is_empty() {
        format!("/{}", extra)
    } else {
        format!("{}{}", path, extra)
    };
    Ok(ParsedUrl {
        host,
        port: comp.nPort,
        path_and_query,
        is_https: comp.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS,
    })
}

struct WinHttpHandle(*mut core::ffi::c_void);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

pub(crate) fn winhttp_download_file<F>(url: &str, dest: &Path, mut on_chunk: F) -> Result<(), String>
where
    F: FnMut(u64, Option<u64>),
{
    let file = File::create(dest)
        .map_err(|e| format!("Failed to create {}: {}", dest.display(), e))?;
    let mut writer = BufWriter::new(file);
    let mut downloaded: u64 = 0;

    winhttp_get_stream(url, None, |chunk, total| {
        writer
            .write_all(chunk)
            .map_err(|e| format!("Disk write error: {}", e))?;
        downloaded += chunk.len() as u64;
        on_chunk(downloaded, total);
        Ok(())
    })?;
    writer.flush().map_err(|e| format!("Flush error: {}", e))?;
    Ok(())
}

pub(crate) fn winhttp_get_text(url: &str, extra_headers: Option<&str>) -> Result<String, String> {
    let mut out = Vec::new();
    winhttp_get_stream(url, extra_headers, |chunk, _| {
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn winhttp_get_stream<F>(
    url: &str,
    extra_headers: Option<&str>,
    mut on_bytes: F,
) -> Result<(), String>
where
    F: FnMut(&[u8], Option<u64>) -> Result<(), String>,
{
    let parsed = crack_url(url)?;
    let host_w: Vec<u16> = parsed.host.encode_utf16().chain(std::iter::once(0)).collect();
    let path_w: Vec<u16> = parsed
        .path_and_query
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let headers_w: Option<Vec<u16>> = extra_headers.map(|h| h.encode_utf16().collect());

    unsafe {
        let h_session = WinHttpHandle(WinHttpOpen(
            w!("RustWall/0.3"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if h_session.0.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        let h_connect = WinHttpHandle(WinHttpConnect(
            h_session.0,
            PCWSTR(host_w.as_ptr()),
            parsed.port,
            0,
        ));
        if h_connect.0.is_null() {
            return Err("WinHttpConnect failed".into());
        }
        let flags = if parsed.is_https {
            WINHTTP_FLAG_SECURE
        } else {
            Default::default()
        };
        let h_request = WinHttpHandle(WinHttpOpenRequest(
            h_connect.0,
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ));
        if h_request.0.is_null() {
            return Err("WinHttpOpenRequest failed".into());
        }

        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        let _ = WinHttpSetOption(
            Some(h_request.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(std::slice::from_raw_parts(
                &policy as *const _ as *const u8,
                std::mem::size_of_val(&policy),
            )),
        );

        let hdr_slice = headers_w.as_deref();
        WinHttpSendRequest(h_request.0, hdr_slice, None, 0, 0, 0)
            .map_err(|e| format!("WinHttpSendRequest failed: {:?}", e))?;
        WinHttpReceiveResponse(h_request.0, std::ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse failed: {:?}", e))?;

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let mut idx = 0u32;
        let _ = WinHttpQueryHeaders(
            h_request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut _ as *mut _),
            &mut status_len,
            &mut idx,
        );
        if status >= 400 {
            return Err(format!("HTTP error {}", status));
        }

        let mut content_len: u32 = 0;
        let mut cl_len = std::mem::size_of::<u32>() as u32;
        let mut cl_idx = 0u32;
        let total = if WinHttpQueryHeaders(
            h_request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut content_len as *mut _ as *mut _),
            &mut cl_len,
            &mut cl_idx,
        )
        .is_ok()
        {
            Some(content_len as u64)
        } else {
            None
        };

        let mut buf = vec![0u8; 65536];
        loop {
            let mut read = 0u32;
            WinHttpReadData(
                h_request.0,
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                &mut read,
            )
            .map_err(|e| format!("WinHttpReadData failed: {:?}", e))?;
            if read == 0 {
                break;
            }
            on_bytes(&buf[..read as usize], total)?;
        }
    }
    Ok(())
}

fn winhttp_post_form(url: &str, form_body: &str) -> Result<String, String> {
    let parsed = crack_url(url)?;
    let host_w: Vec<u16> = parsed.host.encode_utf16().chain(std::iter::once(0)).collect();
    let path_w: Vec<u16> = parsed
        .path_and_query
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let hdr_w: Vec<u16> = "Content-Type: application/x-www-form-urlencoded\r\n"
        .encode_utf16()
        .collect();

    unsafe {
        let h_session = WinHttpHandle(WinHttpOpen(
            w!("RustWall/0.1"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if h_session.0.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        let h_connect = WinHttpHandle(WinHttpConnect(
            h_session.0,
            PCWSTR(host_w.as_ptr()),
            parsed.port,
            0,
        ));
        if h_connect.0.is_null() {
            return Err("WinHttpConnect failed".into());
        }
        let flags = if parsed.is_https {
            WINHTTP_FLAG_SECURE
        } else {
            Default::default()
        };
        let h_request = WinHttpHandle(WinHttpOpenRequest(
            h_connect.0,
            w!("POST"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ));
        if h_request.0.is_null() {
            return Err("WinHttpOpenRequest failed".into());
        }

        let body_bytes = form_body.as_bytes();
        WinHttpSendRequest(
            h_request.0,
            Some(&hdr_w),
            Some(body_bytes.as_ptr() as *const _),
            body_bytes.len() as u32,
            body_bytes.len() as u32,
            0,
        )
        .map_err(|e| format!("WinHttpSendRequest failed: {:?}", e))?;
        WinHttpReceiveResponse(h_request.0, std::ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse failed: {:?}", e))?;

        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let mut read = 0u32;
            WinHttpReadData(
                h_request.0,
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                &mut read,
            )
            .map_err(|e| format!("WinHttpReadData failed: {:?}", e))?;
            if read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_classify_inputs() {
        assert_eq!(
            classify_input("https://example.com/loop.mp4?token=123").unwrap(),
            DownloadSourceKind::DirectVideo
        );
        assert_eq!(
            classify_input("https://www.youtube.com/watch?v=dQw4w9WgXcQ").unwrap(),
            DownloadSourceKind::YtDlp
        );
        assert_eq!(
            classify_input("https://steamcommunity.com/sharedfiles/filedetails/?id=3349949186").unwrap(),
            DownloadSourceKind::SteamWorkshop("3349949186".to_string())
        );
        assert_eq!(
            classify_input("2353822223").unwrap(),
            DownloadSourceKind::SteamWorkshop("2353822223".to_string())
        );
    }

    #[test]
    fn test_parse_ytdlp_percent() {
        assert_eq!(parse_ytdlp_percent("[download]  42.5% of 10.0MiB at 2.0MiB/s"), Some(42.5));
        assert_eq!(parse_ytdlp_percent("[info] Writing video"), None);
    }

    #[test]
    fn test_sanitize_title() {
        assert_eq!(sanitize_title("Tame Impala: Currents / 4K?"), "Tame Impala_ Currents _ 4K_");
    }
}
