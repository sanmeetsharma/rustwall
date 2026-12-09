use crate::downloader::default_download_dir;
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};
use windows::core::w;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ, REG_VALUE_TYPE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperKind {
    Video,
    Scene,
}

impl WallpaperKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Video => "Video",
            Self::Scene => "Scene",
        }
    }
}

#[derive(Debug, Clone)]
pub struct WallpaperEntry {
    pub title: String,
    pub kind: WallpaperKind,
    pub root_dir: PathBuf,
    /// Video file path for Video wallpapers, or "scene.pkg"/"scene.json" path for Scene wallpapers
    pub entry_file: PathBuf,
}

#[derive(Debug, Deserialize)]
struct ProjectJson {
    title: Option<String>,
    #[serde(rename = "type")]
    wp_type: Option<String>,
    file: Option<String>,
}

const VIDEO_EXTS: &[&str] = &["mp4", "mkv", "webm", "mov", "avi", "m4v", "wmv"];

fn is_video_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| VIDEO_EXTS.iter().any(|v| ext.eq_ignore_ascii_case(v)))
        .unwrap_or(false)
}

pub fn load_wallpaper_from_path(path: &Path) -> Option<WallpaperEntry> {
    if path.is_file() {
        if is_video_file(path) {
            let title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Video Wallpaper")
                .to_string();
            return Some(WallpaperEntry {
                title,
                kind: WallpaperKind::Video,
                root_dir: path.parent().unwrap_or(path).to_path_buf(),
                entry_file: path.to_path_buf(),
            });
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.eq_ignore_ascii_case("project.json")
            || name.eq_ignore_ascii_case("scene.pkg")
            || name.eq_ignore_ascii_case("scene.json")
        {
            return load_wallpaper_from_dir(path.parent()?);
        }
        return None;
    }

    if path.is_dir() {
        return load_wallpaper_from_dir(path);
    }

    None
}

pub fn load_wallpaper_from_dir(dir: &Path) -> Option<WallpaperEntry> {
    let proj_path = dir.join("project.json");
    if proj_path.is_file() {
        if let Ok(raw) = fs::read_to_string(&proj_path) {
            if let Ok(proj) = serde_json::from_str::<ProjectJson>(&raw) {
                let kind_str = proj.wp_type.as_deref().unwrap_or("").to_ascii_lowercase();
                let folder_name = dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Wallpaper")
                    .to_string();
                let title = proj
                    .title
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(folder_name);

                if kind_str == "video" {
                    if let Some(rel) = proj.file {
                        let video_path = dir.join(&rel);
                        if video_path.is_file() {
                            return Some(WallpaperEntry {
                                title,
                                kind: WallpaperKind::Video,
                                root_dir: dir.to_path_buf(),
                                entry_file: video_path,
                            });
                        }
                    }
                } else if kind_str == "scene" {
                    let pkg_path = dir.join("scene.pkg");
                    if pkg_path.is_file() {
                        return Some(WallpaperEntry {
                            title,
                            kind: WallpaperKind::Scene,
                            root_dir: dir.to_path_buf(),
                            entry_file: pkg_path,
                        });
                    }
                    let scene_json = dir.join(proj.file.as_deref().unwrap_or("scene.json"));
                    if scene_json.is_file() {
                        return Some(WallpaperEntry {
                            title,
                            kind: WallpaperKind::Scene,
                            root_dir: dir.to_path_buf(),
                            entry_file: scene_json,
                        });
                    }
                }
            }
        }
    }

    // Fallback: scene.pkg or scene.json or video files directly in folder
    let pkg_path = dir.join("scene.pkg");
    if pkg_path.is_file() {
        let title = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Scene Wallpaper")
            .to_string();
        return Some(WallpaperEntry {
            title,
            kind: WallpaperKind::Scene,
            root_dir: dir.to_path_buf(),
            entry_file: pkg_path,
        });
    }

    let scene_json = dir.join("scene.json");
    if scene_json.is_file() {
        let title = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Scene Wallpaper")
            .to_string();
        return Some(WallpaperEntry {
            title,
            kind: WallpaperKind::Scene,
            root_dir: dir.to_path_buf(),
            entry_file: scene_json,
        });
    }

    if let Ok(entries) = fs::read_dir(dir) {
        for item in entries.flatten() {
            let p = item.path();
            if p.is_file() && is_video_file(&p) {
                let title = dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Video Wallpaper")
                    .to_string();
                return Some(WallpaperEntry {
                    title,
                    kind: WallpaperKind::Video,
                    root_dir: dir.to_path_buf(),
                    entry_file: p,
                });
            }
        }
    }

    None
}

pub fn steam_workshop_dirs() -> Vec<PathBuf> {
    let mut steam_roots = Vec::<PathBuf>::new();

    unsafe {
        let mut key = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Software\Valve\Steam"),
            0,
            KEY_READ,
            &mut key,
        )
        .is_ok()
        {
            let mut buf = vec![0u16; 512];
            let mut byte_len = (buf.len() * 2) as u32;
            let mut ty = REG_VALUE_TYPE::default();
            if RegQueryValueExW(
                key,
                w!("SteamPath"),
                None,
                Some(&mut ty),
                Some(buf.as_mut_ptr() as *mut u8),
                Some(&mut byte_len),
            )
            .is_ok()
            {
                let u16_len = (byte_len as usize / 2).min(buf.len());
                let raw = String::from_utf16_lossy(&buf[..u16_len]);
                let cleaned = raw.trim_end_matches('\0').trim();
                if !cleaned.is_empty() {
                    steam_roots.push(PathBuf::from(cleaned.replace('/', "\\")));
                }
            }
            let _ = RegCloseKey(key);
        }
    }

    for fallback in [r"C:\Program Files (x86)\Steam", r"C:\Program Files\Steam"] {
        let p = PathBuf::from(fallback);
        if p.is_dir() && !steam_roots.iter().any(|r| r == &p) {
            steam_roots.push(p);
        }
    }

    let mut lib_roots = steam_roots.clone();
    for root in &steam_roots {
        let vdf = root.join("steamapps").join("libraryfolders.vdf");
        if let Ok(text) = fs::read_to_string(&vdf) {
            for line in text.lines() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix("\"path\"") {
                    let val = rest.trim().trim_matches('"').replace("\\\\", "\\");
                    if !val.is_empty() {
                        let p = PathBuf::from(val);
                        if !lib_roots.iter().any(|r| r == &p) {
                            lib_roots.push(p);
                        }
                    }
                }
            }
        }
    }

    let mut workshop_dirs = Vec::new();
    for lib in lib_roots {
        let wdir = lib
            .join("steamapps")
            .join("workshop")
            .join("content")
            .join("431960");
        if wdir.is_dir() {
            workshop_dirs.push(wdir);
        }
    }
    workshop_dirs
}

pub fn auto_discovered_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![default_download_dir()];

    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        let web_local = local.join("W.E.B").join("wallpapers");
        if web_local.is_dir() {
            dirs.push(web_local);
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        let web_desk = profile.join("Desktop").join("WEB").join("wallpapers");
        if web_desk.is_dir() {
            dirs.push(web_desk);
        }
    }
    dirs.extend(steam_workshop_dirs());
    dirs
}

pub fn scan_library(dirs: &[String]) -> Vec<WallpaperEntry> {
    let mut results = Vec::new();
    let mut seen_roots = Vec::<PathBuf>::new();

    let mut all_dirs: Vec<PathBuf> = dirs.iter().map(PathBuf::from).collect();
    for auto in auto_discovered_dirs() {
        let norm = auto.to_string_lossy().to_ascii_lowercase();
        if !all_dirs
            .iter()
            .any(|d| d.to_string_lossy().to_ascii_lowercase() == norm)
        {
            all_dirs.push(auto);
        }
    }

    for root in all_dirs {
        if !root.exists() {
            continue;
        }
        // Check if the dir itself is a wallpaper
        if let Some(entry) = load_wallpaper_from_dir(&root) {
            if !seen_roots.iter().any(|p| p == &entry.root_dir) {
                seen_roots.push(entry.root_dir.clone());
                results.push(entry);
            }
        }
        // Scan immediate subdirectories & direct video files
        if let Ok(rd) = fs::read_dir(&root) {
            for item in rd.flatten() {
                let p = item.path();
                if p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case("live-wallpaper") || n.starts_with('.'))
                    .unwrap_or(false)
                {
                    continue;
                }
                if p.is_dir() {
                    if let Some(entry) = load_wallpaper_from_dir(&p) {
                        if !seen_roots.iter().any(|r| r == &entry.root_dir) {
                            seen_roots.push(entry.root_dir.clone());
                            results.push(entry);
                        }
                    }
                } else if p.is_file() && is_video_file(&p) {
                    if let Some(entry) = load_wallpaper_from_path(&p) {
                        if !seen_roots.iter().any(|r| r == &entry.entry_file) {
                            seen_roots.push(entry.entry_file.clone());
                            results.push(entry);
                        }
                    }
                }
            }
        }
    }

    results.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    results
}
