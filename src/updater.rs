use crate::downloader::{open_in_browser_or_shell, winhttp_download_file, winhttp_get_text};
use serde::Deserialize;
use std::fs::{self, File};
use std::io::Read;
use std::path::PathBuf;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    IsWindow, MessageBoxW, PostMessageW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_YESNO,
};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_PAGE_URL: &str = "https://github.com/sanmeetsharma/rustwall/releases";
const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/sanmeetsharma/rustwall/releases/latest";
const TAGS_API: &str = "https://api.github.com/repos/sanmeetsharma/rustwall/tags?per_page=5";

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub version: String,
    pub html_url: String,
    pub installer_name: Option<String>,
    pub installer_url: Option<String>,
    pub notes_preview: String,
}

#[derive(Debug, Clone)]
pub enum UpdateCheckOutcome {
    UpToDate { latest: String },
    UpdateAvailable(ReleaseInfo),
    NoPublishedReleases,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Deserialize)]
struct GhTag {
    name: String,
}

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let clean = raw
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()?
        .trim();
    let mut parts = clean.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    match (parse_semver(candidate), parse_semver(current)) {
        (Some(c), Some(cur)) => c > cur,
        _ => false,
    }
}

pub fn updates_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("RustWall").join("updates")
}

pub fn check_for_updates() -> Result<UpdateCheckOutcome, String> {
    let headers = "Accept: application/vnd.github+json\r\n";
    match winhttp_get_text(LATEST_RELEASE_API, Some(headers)) {
        Ok(json_str) => {
            let rel: GhRelease = serde_json::from_str(&json_str)
                .map_err(|e| format!("Failed to parse GitHub release JSON: {}", e))?;
            let ver = rel.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
            if is_newer_version(&ver, CURRENT_VERSION) {
                let installer = rel.assets.into_iter().find(|a| {
                    let low = a.name.to_ascii_lowercase();
                    low.ends_with(".exe") && low.contains("setup")
                });
                let notes_preview = rel
                    .body
                    .unwrap_or_default()
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .take(4)
                    .collect::<Vec<_>>()
                    .join("\n");
                return Ok(UpdateCheckOutcome::UpdateAvailable(ReleaseInfo {
                    version: ver,
                    html_url: rel.html_url,
                    installer_name: installer.as_ref().map(|a| a.name.clone()),
                    installer_url: installer.map(|a| a.browser_download_url),
                    notes_preview,
                }));
            }
            Ok(UpdateCheckOutcome::UpToDate { latest: ver })
        }
        Err(e) if e.contains("HTTP error 404") => {
            // No formal Release published yet; check tags so we still report tag versions accurately
            if let Ok(tags_json) = winhttp_get_text(TAGS_API, Some(headers)) {
                if let Ok(tags) = serde_json::from_str::<Vec<GhTag>>(&tags_json) {
                    if let Some(best) = tags
                        .into_iter()
                        .filter_map(|t| {
                            let s = t.name.trim().trim_start_matches(['v', 'V']).to_string();
                            parse_semver(&s).map(|sv| (sv, s))
                        })
                        .max_by_key(|(sv, _)| *sv)
                    {
                        if is_newer_version(&best.1, CURRENT_VERSION) {
                            return Ok(UpdateCheckOutcome::UpdateAvailable(ReleaseInfo {
                                version: best.1.clone(),
                                html_url: format!(
                                    "{}/tag/v{}",
                                    RELEASES_PAGE_URL, best.1
                                ),
                                installer_name: None,
                                installer_url: None,
                                notes_preview: String::new(),
                            }));
                        }
                        return Ok(UpdateCheckOutcome::UpToDate { latest: best.1 });
                    }
                }
            }
            Ok(UpdateCheckOutcome::NoPublishedReleases)
        }
        Err(e) => Err(e),
    }
}

pub fn download_and_launch_installer<F>(
    url: &str,
    filename: &str,
    mut on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(Option<u32>, &str),
{
    let dir = updates_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create updates dir: {}", e))?;
    let safe_name: String = filename
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    let dest = dir.join(&safe_name);
    let tmp = dir.join(format!("{}.part", safe_name));

    on_progress(Some(0), &format!("Downloading {}...", safe_name));
    winhttp_download_file(url, &tmp, |got, total| {
        if let Some(tot) = total.filter(|&t| t > 0) {
            let pct = ((got as f64 / tot as f64) * 100.0).round().clamp(0.0, 100.0) as u32;
            on_progress(Some(pct), &format!("Downloading update: {}%", pct));
        } else {
            on_progress(
                None,
                &format!("Downloading update ({:.1} MB)...", got as f64 / (1024.0 * 1024.0)),
            );
        }
    })?;

    // Verify valid PE executable header ("MZ") and sane size before executing
    {
        let mut f = File::open(&tmp).map_err(|e| format!("Failed to verify installer: {}", e))?;
        let meta = f.metadata().map_err(|e| e.to_string())?;
        let mut magic = [0u8; 2];
        f.read_exact(&mut magic)
            .map_err(|e| format!("Installer too short: {}", e))?;
        if &magic != b"MZ" || meta.len() < 100_000 {
            let _ = fs::remove_file(&tmp);
            return Err("Downloaded file is not a valid Windows installer executable.".into());
        }
    }

    if dest.exists() {
        let _ = fs::remove_file(&dest);
    }
    fs::rename(&tmp, &dest).map_err(|e| format!("Failed to stage installer: {}", e))?;

    on_progress(Some(100), "Launching installer...");
    open_in_browser_or_shell(&dest.to_string_lossy());
    Ok(dest)
}

#[derive(Debug, Clone)]
pub struct UpdateProgress {
    pub pct: Option<u32>,
    pub msg: String,
}

pub fn spawn_update_check(target_hwnd: HWND, notify_msg: u32) {
    let raw = target_hwnd.0 as isize;
    std::thread::spawn(move || {
        let res = check_for_updates();
        let target = HWND(raw as *mut _);
        let ptr = Box::into_raw(Box::new(res));
        unsafe {
            if !IsWindow(target).as_bool()
                || PostMessageW(target, notify_msg, WPARAM(0), LPARAM(ptr as isize)).is_err()
            {
                drop(Box::from_raw(ptr));
            }
        }
    });
}

pub fn spawn_installer_download(
    url: String,
    filename: String,
    target_hwnd: HWND,
    progress_msg: u32,
    done_msg: u32,
) {
    let raw = target_hwnd.0 as isize;
    std::thread::spawn(move || {
        let target = HWND(raw as *mut _);
        let res = download_and_launch_installer(&url, &filename, |pct, msg| {
            if unsafe { IsWindow(target).as_bool() } {
                let p = Box::into_raw(Box::new(UpdateProgress {
                    pct,
                    msg: msg.to_string(),
                }));
                unsafe {
                    if PostMessageW(target, progress_msg, WPARAM(0), LPARAM(p as isize)).is_err() {
                        drop(Box::from_raw(p));
                    }
                }
            }
        });
        let ptr = Box::into_raw(Box::new(res));
        unsafe {
            if !IsWindow(target).as_bool()
                || PostMessageW(target, done_msg, WPARAM(0), LPARAM(ptr as isize)).is_err()
            {
                drop(Box::from_raw(ptr));
            }
        }
    });
}

/// Shows a native Windows prompt for an update check result.
/// Returns `Some((installer_url, installer_name))` if the user chose to download & install now.
pub unsafe fn prompt_update_outcome(
    owner: HWND,
    outcome: &Result<UpdateCheckOutcome, String>,
) -> Option<(String, String)> {
    match outcome {
        Ok(UpdateCheckOutcome::UpdateAvailable(info)) => {
            let notes = if info.notes_preview.is_empty() {
                String::new()
            } else {
                format!("\n\nRelease notes:\n{}", info.notes_preview)
            };
            if let (Some(url), Some(name)) = (&info.installer_url, &info.installer_name) {
                let text = format!(
                    "RustWall v{} is available (current: v{}).{}\n\nDownload and install this update now?",
                    info.version, CURRENT_VERSION, notes
                );
                let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                if MessageBoxW(
                    owner,
                    PCWSTR(wide.as_ptr()),
                    w!("RustWall Update Available"),
                    MB_YESNO | MB_ICONINFORMATION,
                ) == IDYES
                {
                    return Some((url.clone(), name.clone()));
                }
            } else {
                let text = format!(
                    "RustWall v{} is available (current: v{}).{}\n\nOpen the GitHub Releases page in your browser?",
                    info.version, CURRENT_VERSION, notes
                );
                let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                if MessageBoxW(
                    owner,
                    PCWSTR(wide.as_ptr()),
                    w!("RustWall Update Available"),
                    MB_YESNO | MB_ICONINFORMATION,
                ) == IDYES
                {
                    open_in_browser_or_shell(&info.html_url);
                }
            }
        }
        Ok(UpdateCheckOutcome::UpToDate { latest }) => {
            let text = format!(
                "You are running the latest version of RustWall (v{}, latest release: v{}).",
                CURRENT_VERSION, latest
            );
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            MessageBoxW(
                owner,
                PCWSTR(wide.as_ptr()),
                w!("RustWall Updates"),
                MB_OK | MB_ICONINFORMATION,
            );
        }
        Ok(UpdateCheckOutcome::NoPublishedReleases) => {
            let text = format!(
                "RustWall v{} is up to date (no newer releases published on GitHub yet).",
                CURRENT_VERSION
            );
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            MessageBoxW(
                owner,
                PCWSTR(wide.as_ptr()),
                w!("RustWall Updates"),
                MB_OK | MB_ICONINFORMATION,
            );
        }
        Err(err) => {
            let text = format!("Could not check for updates:\n{}", err);
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            MessageBoxW(
                owner,
                PCWSTR(wide.as_ptr()),
                w!("RustWall Update Error"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semver_comparison() {
        assert_eq!(parse_semver("v0.3.0"), Some((0, 3, 0)));
        assert_eq!(parse_semver("1.2.10-beta"), Some((1, 2, 10)));
        assert!(is_newer_version("v0.3.0", "0.2.0"));
        assert!(is_newer_version("0.10.0", "0.3.0"));
        assert!(!is_newer_version("v0.3.0", "0.3.0"));
        assert!(!is_newer_version("v0.2.0", "0.3.0"));
    }
}
