# RustWall

An ultra-low-memory, GPU-accelerated **live wallpaper engine & downloader for Windows 10/11** written in Rust.

RustWall runs silently behind your desktop icons with a minimal native Win32 system tray and supports both **4K hardware-decoded Video wallpapers** and **Wallpaper Engine `scene` (`scene.pkg` / `scene.json`) shaders**—without Electron, Chromium, WebView2, or bloated runtimes.

---

## Features

- **Built-in App Updater** *(Tray: `Check for Updates...`, Downloader button, or `--check-update`)*
  - Checks [GitHub Releases](https://github.com/sanmeetsharma/rustwall/releases) over `WinHTTP` using semantic version comparison, verifies the downloaded `RustWall-Setup-*.exe` installer, and launches the upgrade automatically while closing the running background instance cleanly.
- **Built-in Wallpaper Downloader** *(Tray: `Download Wallpaper...` or `--download`)*
  - **YouTube & Web Videos**: Paste any YouTube or web video link; RustWall uses `yt-dlp` (automatically downloading the official `yt-dlp.exe` helper on first use or reusing a local copy) to fetch up to `1080p`, `1440p`, or `2160p (4K)` H.264/MP4, generates `project.json`, and applies it immediately.
  - **Direct Video URLs**: Streams `.mp4`, `.mkv`, `.webm`, `.mov`, `.m4v`, `.avi`, and `.wmv` links directly to disk via Windows built-in `WinHTTP` with live progress.
  - **Steam Workshop Integration**: Queries official Steam Workshop item metadata (`ISteamRemoteStorage/GetPublishedFileDetails`), checks all local Steam library Workshop folders (`libraryfolders.vdf` across all drives) for `431960` items, or opens the item directly in your Steam client (`steam://url/CommunityFilePage/<ID>`) to subscribe and download with your Steam account.
  - **Quick Browse**: One-click shortcuts to browse the Steam Workshop (`431960`), browse free 4K looping videos, or open `%LOCALAPPDATA%\RustWall\wallpapers`.
- **Automatic Library Discovery**
  - Automatically scans `C:\Wallpapers`, `%LOCALAPPDATA%\RustWall\wallpapers`, local `W.E.B` wallpaper folders (`%LOCALAPPDATA%\W.E.B\wallpapers` / `%USERPROFILE%\Desktop\WEB\wallpapers`), and Steam's `steamapps\workshop\content\431960` folders across every Steam library drive, plus any custom directories you add.
- **Dual GPU Wallpaper Engine**
  - **Video Wallpapers (`type: "video"` & standalone videos)**: Zero-copy hardware video decoding via Windows Media Foundation `IMFSourceReader` (`MF_LOW_LATENCY`, `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS`, `D3D11_CREATE_DEVICE_VIDEO_SUPPORT`) directly into `DXGI_FORMAT_NV12` GPU textures with a BT.709/BT.601 YUV→RGB pixel shader.
  - **Scene Wallpapers (`type: "scene"`)**: Streams assets on demand from Wallpaper Engine `scene.pkg` (`PKGVxxxx`) archives or loose `scene.json` folders, parses `.tex` textures (`PNG`, `JPEG`, `BMP`, `TGA`, `GIF`, `WEBP`, raw `RGBA8`/`RG8`/`R8`, `DXT1`/`DXT3`/`DXT5`, `LZ4`), drops CPU image buffers immediately after GPU upload, and translates Wallpaper Engine GLSL shaders (`[COMBO]`, `#include "common_blending.h"`, `waterflow`, `pulse`, `genericimage2`) to HLSL via `d3dcompiler_47.dll` with ping-pong render targets and bloom.
- **Very Low Memory & High Efficiency**
  - **Low-Memory Mode** *(enabled by default)*: Caps scene offscreen render targets and oversized textures to your monitor's native resolution.
  - **Smart Auto-Pause**: Automatically pauses decoding and rendering (~0% CPU, 0% GPU via `MsgWaitForMultipleObjects`) when a fullscreen or maximized app covers the monitor, when Windows is locked, when the display turns off, or on battery.
  - **High-Precision Frame Pacing**: Uses `CreateWaitableTimerExW` (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`) with selectable **30 FPS (Eco)**, **60 FPS (Smooth)**, or **Monitor VSync**.
- **Native Windows 10 & 11 Desktop Integration**
  - Attaches behind desktop icons on both classic `WorkerW` desktops and **Windows 11 24H2/25H2** `Progman` raised-desktop hierarchies, with Per-Monitor DPI awareness (`DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`) and `TaskbarCreated` Explorer-restart recovery.

---

## Measured Benchmarks

Measured on Windows 11 (`NVIDIA GeForce RTX 4070 Laptop GPU`, `rustwall.exe --windowed 1280x720 --fps 60 --bench 3`):

| Wallpaper Type | Pipeline | FPS | Working Set RAM | Steady CPU (3s) |
| :--- | :--- | :---: | :---: | :---: |
| **4K 60fps Video** (`191 Mbps` H.264 `.mp4`) | Hardware NVDEC -> `NV12` GPU shader | `59.3 FPS` | `66.39 MB` *(29.5 MB @ 30 FPS)* | `515.6 ms` |
| **4K Scene** (`scene.pkg` + `waterflow` + `pulse` + `bloom`) | Direct3D 11 ping-pong RTs + bloom | `59.7 FPS` | `6.67 MB` | `125.0 ms` |

---

## Installation

### Option 1: Windows Installer (Recommended)
Download and run **`RustWall-Setup-0.3.0.exe`** from the [GitHub Releases](https://github.com/sanmeetsharma/rustwall/releases) page (or build locally into `dist/` via `installer/rustwall.iss`):
- Installs per-user into `%LOCALAPPDATA%\Programs\RustWall` (no admin prompt required).
- Creates a Start Menu shortcut (and optional Desktop shortcut).
- Optional **Start automatically with Windows** checkbox.
- Registers cleanly in **Windows Settings → Apps → Installed apps** for one-click uninstall.

### Option 2: Build from Source
Requirements: Rust (`stable-x86_64-pc-windows-gnu` or `msvc`) and Windows 10/11.
```powershell
git clone https://github.com/sanmeetsharma/rustwall.git
cd rustwall
cargo build --release
```
The compiled standalone executable (`~1.4 MB`, no external runtime DLLs required) will be at `target\release\rustwall.exe`.

To build the Windows installer `.exe` yourself (requires [Inno Setup 6](https://jrsoftware.org/isinfo.php)):
```powershell
& "C:\Program Files (x86)\Inno Setup 6\ISCC.exe" installer\rustwall.iss
```

---

## Usage

Launch **RustWall** from the Start Menu or run `rustwall.exe`. Right-click the **RustWall** tray icon in the taskbar notification area to:
- Switch between discovered wallpapers or open **Download Wallpaper...** to grab a video or Steam Workshop item.
- Browse **Steam Workshop** or open the **Downloads** / custom wallpaper folders.
- Choose **Frame Rate** (`30 FPS (Eco)`, `60 FPS (Smooth)`, `Monitor VSync`) and **Fit Mode** (`Cover`, `Contain`, `Stretch`).
- Toggle **Low-Memory Mode**, **Auto-Pause on Fullscreen Apps**, **Auto-Pause on Battery**, and **Start with Windows**.
- View live **Status & Memory** (`Private Memory`, `Working Set`, active pipeline).

### CLI Options
If a background instance is already running, `--wallpaper` and `--download` automatically forward the selected wallpaper over IPC (`WM_COPYDATA`) without spawning a duplicate process.

```text
rustwall.exe [OPTIONS] [WALLPAPER_PATH]

Options:
  -w, --wallpaper <PATH>   Wallpaper folder, project.json, scene.pkg, or video file
      --download <URL|ID>  Download from YouTube/web URL, direct video URL, or Steam ID
      --max-res <HEIGHT>   Max height for video downloads (1080, 1440, 2160; default 1440)
  -d, --dir <DIR>          Add library directory to scan
      --fps <N>            Target FPS (30, 60, or 0 for Monitor VSync)
      --fit <MODE>         cover | contain | stretch
      --windowed [WxH]     Run in a preview window (default 1280x720)
      --no-tray            Disable system tray icon
      --list               List discovered wallpapers and exit
      --check-update       Check GitHub for a newer RustWall release and exit
      --bench <SECS>       Run for N seconds, print memory & FPS stats, and exit
      --quit               Gracefully stop a running RustWall instance
  -h, --help               Show this help
```

Configuration is stored in `%APPDATA%\RustWall\config.json` and downloaded wallpapers in `%LOCALAPPDATA%\RustWall\wallpapers`.

---

## License

MIT — see [LICENSE](LICENSE).
