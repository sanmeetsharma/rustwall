# RustWall

An ultra-low-memory, GPU-accelerated **live wallpaper engine for Windows 10/11** written in Rust.

RustWall runs silently behind your desktop icons with a minimal native Win32 system tray and supports both **4K hardware-decoded Video wallpapers** and **Wallpaper Engine `scene` (`scene.pkg` / `scene.json`) shaders**—without Electron, Chromium, WebView2, or bloated runtimes.

---

## Features

- **Dual Wallpaper Engine**
  - **Video Wallpapers (`type: "video"` & standalone videos)**: Supports `.mp4`, `.mkv`, `.webm`, `.mov`, `.avi`, `.m4v`, `.wmv`, and Wallpaper Engine video folders (`project.json`).
  - **Scene Wallpapers (`type: "scene"`)**: Streams assets on demand from Wallpaper Engine `scene.pkg` (`PKGVxxxx`) archives or loose scene folders (`scene.json`), parses `.tex` textures (`PNG`, `JPEG`, `BMP`, `TGA`, `GIF`, `WEBP`, raw `RGBA8`/`RG8`/`R8`, `DXT1`/`DXT3`/`DXT5`, `LZ4`), and translates Wallpaper Engine GLSL shaders (`[COMBO]`, `#include "common_blending.h"`, `waterflow`, `pulse`, `genericimage2`) to HLSL compiled via Windows' built-in `d3dcompiler_47.dll`.
- **Very Low Memory & High Efficiency**
  - **Zero-Copy Hardware Video Decoding**: Uses Windows Media Foundation `IMFSourceReader` (`MF_LOW_LATENCY`, `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS`, `D3D11_CREATE_DEVICE_VIDEO_SUPPORT`) to decode directly into `DXGI_FORMAT_NV12` GPU textures and convert BT.709/BT.601 YUV→RGB in a single pixel shader—avoiding multi-hundred-MB full-file RAM caches and CPU frame buffers.
  - **Immediate CPU Buffer Release**: Scene `.tex` textures are decoded one at a time, uploaded to immutable `ID3D11Texture2D` VRAM resources, and dropped from CPU RAM immediately, followed by working-set trimming (`EmptyWorkingSet`).
  - **Low-Memory Mode** *(enabled by default)*: Caps scene offscreen render targets and oversized 4K textures to your monitor's native resolution.
  - **Smart Auto-Pause**: Automatically pauses decoding and GPU rendering (0% GPU, ~0% CPU via `MsgWaitForMultipleObjects`) when a fullscreen or maximized app covers the desktop, when Windows is locked, when the display powers off, or when running on battery.
  - **High-Precision Frame Pacing**: Uses `CreateWaitableTimerExW` (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`) with selectable **30 FPS (Eco)**, **60 FPS (Smooth)**, or **Monitor VSync**.
- **Native Windows 10 & 11 Desktop Integration**
  - Attaches behind desktop icons on both classic `WorkerW` desktops and **Windows 11 24H2/25H2** `Progman` raised-desktop hierarchies, with Per-Monitor DPI awareness (`DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`) and automatic `TaskbarCreated` Explorer-restart recovery.
  - **System Tray App + Single-Instance CLI**: Switch wallpapers, pick library folders (`C:\Wallpapers` scanned automatically), toggle fit modes (`Cover`, `Contain`, `Stretch`), enable Windows startup, and inspect live memory stats right from the tray.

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
Download and run **`RustWall-Setup-0.1.0.exe`** from the [GitHub Releases](https://github.com/sanmeetsharma/rustwall/releases) page (or build locally into `dist/` via `installer/rustwall.iss`):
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
The compiled standalone executable (`~1.3 MB`, no external DLLs required) will be at `target\release\rustwall.exe`.

To build the Windows installer `.exe` yourself (requires [Inno Setup 6](https://jrsoftware.org/isinfo.php)):
```powershell
& "C:\Program Files (x86)\Inno Setup 6\ISCC.exe" installer\rustwall.iss
```

---

## Usage

Launch **RustWall** from the Start Menu or run `rustwall.exe`. Right-click the **RustWall** tray icon in the taskbar notification area to:
- Switch between discovered wallpapers in `C:\Wallpapers` (or add any custom folder via **Open Wallpaper Folder...**).
- Choose **Frame Rate** (`30 FPS (Eco)`, `60 FPS (Smooth)`, `Monitor VSync`).
- Choose **Fit Mode** (`Cover`, `Contain`, `Stretch`).
- Toggle **Low-Memory Mode**, **Auto-Pause on Fullscreen Apps**, **Auto-Pause on Battery**, and **Start with Windows**.
- View live **Status & Memory** (`Private Memory`, `Working Set`, active pipeline).

### CLI Options
If a background instance is already running, launching `rustwall.exe --wallpaper ...` forwards the wallpaper path over IPC (`WM_COPYDATA`) without spawning a duplicate process.

```text
rustwall.exe [OPTIONS] [WALLPAPER_PATH]

Options:
  -w, --wallpaper <PATH>   Wallpaper folder, project.json, scene.pkg, or video file
  -d, --dir <DIR>          Add library directory to scan
      --fps <N>            Target FPS (30, 60, or 0 for Monitor VSync)
      --fit <MODE>         cover | contain | stretch
      --windowed [WxH]     Run in a preview window (default 1280x720)
      --no-tray            Disable system tray icon
      --list               List discovered wallpapers and exit
      --bench <SECS>       Run for N seconds, print memory & FPS stats, and exit
      --quit               Gracefully stop a running RustWall instance
  -h, --help               Show this help
```

Configuration is stored in `%APPDATA%\RustWall\config.json`.

---

## License

MIT — see [LICENSE](LICENSE).
