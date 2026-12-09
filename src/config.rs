use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FitMode {
    Cover,
    Contain,
    Stretch,
}

impl Default for FitMode {
    fn default() -> Self {
        Self::Cover
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub library_dirs: Vec<String>,
    pub active_wallpaper: Option<String>,
    /// 0 = monitor VSync, otherwise target FPS (e.g. 30, 60)
    pub target_fps: u32,
    pub fit_mode: FitMode,
    pub muted: bool,
    pub volume: f32,
    /// Cap scene offscreen render targets & oversized textures to monitor dimensions
    pub low_memory_mode: bool,
    pub pause_on_fullscreen: bool,
    pub pause_on_battery: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            library_dirs: vec![r"C:\Wallpapers".to_string()],
            active_wallpaper: None,
            target_fps: 60,
            fit_mode: FitMode::Cover,
            muted: true,
            volume: 0.5,
            low_memory_mode: true,
            pause_on_fullscreen: true,
            pause_on_battery: true,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("RustWall").join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(text) = fs::read_to_string(&path) {
            if let Ok(mut cfg) = serde_json::from_str::<Self>(&text) {
                if cfg.library_dirs.is_empty() {
                    cfg.library_dirs.push(r"C:\Wallpapers".to_string());
                }
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }

    pub fn add_library_dir(&mut self, dir: &Path) {
        let norm = dir.to_string_lossy().to_string();
        if !self.library_dirs.iter().any(|d| d.eq_ignore_ascii_case(&norm)) {
            self.library_dirs.push(norm);
        }
    }
}
