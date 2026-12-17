# fuwMediaReproducer

A fast, **100% private**, pure-Rust native image and video folder viewer (`eframe`/`egui` + OpenGL 3.3 Core + Windows Media Foundation + local `ffmpeg`/`ffprobe` + `rodio`), engineered to browse folders with 1,000+ media files effortlessly, open files nearly instantaneously on double-click, stay minimal in RAM, and present every image and video at maximum fidelity.

## Guaranteed Privacy (Offline First)

- **Zero networking crates**: verify directly in [`Cargo.toml`](Cargo.toml) that there are zero HTTP/network dependencies (`reqwest`, `hyper`, `ureq`, etc.).
- **No AI models, no external model weights, no extra runtime DLLs**: pure native executable; real-time video restoration defaults to **Off**, and the optional scrub storyboard QOI disk cache is **Off** by default.
- **100% local execution**: decoding, Windows Media Foundation scrubbing, thumbnail generation, EXIF parsing, ICC color conversion, video playback, and OpenGL 3.3 GPU shaders run strictly locally in RAM.
- **Clean child-process lifecycle**: when `ffmpeg` or `ffprobe` is invoked, processes launch silently on Windows with `CREATE_NO_WINDOW`, live inside an OS **Windows Job Object** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), and terminate cleanly on cancel/exit with zero orphan processes.

## Millisecond Video Hover Scrubbing

Hovering or dragging anywhere along the video seek bar (even across **1-hour+ 4K videos**) opens an animated preview card displaying exact `m:ss.mmm` timestamps:

- **In-Process Windows Media Foundation (`IMFSourceReader`)**: keeps a persistent hardware-accelerated COM reader per active clip with forward-glide sequential decoding and direct NV12/RGB32 subsampling — zero process spawn overhead (`0 ms` spawn vs `~30–100 ms` per CLI invocation).
- **3-Tier Instant Refinement**:
  - **Tier 0 — Storyboard (`0 ms` lookup)**: populates up to 48–160 bit-reversed keyframe snapshots across the timeline at low priority, yielding automatically whenever the playback frame queue dips.
  - **Tier 1 — Fresh Cursor Frame**: latest-slot worker decodes the cursor bucket in-process as you scrub, with optional real-time canvas preview while dragging.
  - **Tier 2 — Exact Millisecond Frame (`35 ms` MF / `100 ms` FFmpeg dwell)**: settling the cursor briefly refines to the exact target frame.
- **Automatic FFmpeg Fallback**: HDR10/HLG streams (with Hable tone-mapping) or containers/codecs unsupported by Media Foundation fall back seamlessly to local `ffmpeg` + batched `ffprobe` keyframe mapping.

## Fast Double-Click Cold Start & Minimal RAM

- **Early-Launch Pipeline**: opening a media file from Explorer begins image decode or `ffprobe` + WASAPI audio initialization on background threads before the OpenGL window finishes creating, seeding the active item immediately without waiting for full directory enumeration.
- **Zero-Spawn Startup & Lazy Infrastructure**: cached `PATH` inspection avoids spawning `ffmpeg -version` at startup; background scrubber/thumbnail worker threads and extra GLSL programs spawn/compile lazily only when needed.
- **Minimal RAM Footprint**:
  - Bounded CPU image cache (`3` items / `48 MiB` max; row-by-row ICC transforms) releases static decoded CPU pixel buffers as soon as the texture is resident in OpenGL (`release_cpu_pixels`).
  - Opposite-type OpenGL texture slots release automatically when switching between images and videos.
  - Recycled `VideoStream` frame buffers prevent per-frame heap churn during playback, and hidden filmstrip thumbnails trim automatically (`192 px`, max `80` items).
  - Hover Media Foundation decoder automatically frees its COM session after `12 s` of idle pointer inactivity.

## Reference-Grade Image & Video Quality

- **Custom OpenGL 3.3 Core linear-light renderer** ([`src/gl_renderer.rs`](src/gl_renderer.rs)): bypasses default gamma-space mipmaps and dithering.
  - **Exact 1:1 physical pixels (`100%`)**: direct `texelFetch` with HiDPI physical-pixel grid snapping (`pixels_per_point` aware).
  - **Downscaling (`Fit`)**: linear-light **Lanczos-3** + anti-ringing backed by an FBO-generated linear-light **Lanczos-2** mipmap pyramid.
  - **Optional Real-Time GPU Video Restoration (`Off` by default)**: single-click toggle in the video HUD (`GPU Restore`) running multi-angle debanding + edge-preserving deblock/bilateral denoise + zero-halo detail recovery + AMD FSR 1.0 EASU/RCAS strictly on your GPU in real time (`Off` for still images).
- **Full-resolution images & ICC color management**: textures scale up to `GL_MAX_TEXTURE_SIZE`, converting embedded ICC profiles (Display P3, Adobe RGB, etc.) to sRGB via `moxcms` while preserving alpha and EXIF orientation.
- **Native up to 4K GPU video pipeline**: decodes `yuv420p` / `yuv444p` / `rgba` up to `4096 px`, using **4x4 Catmull-Rom chroma upsampling**, exact **BT.601 / BT.709 / BT.2020** (Limited / Full range) conversion, anamorphic SAR correction, and **HDR10 / HLG Hable tone-mapping**.

## Key Features & Studio UI

- **Studio Dark & Light Themes**: native Obsidian Dark and Daylight Light palettes (including live Windows 11 DWM titlebar theming and top-bar Sun/Moon switcher).
- **Movable Floating Bars**: freely drag the Video HUD or Image Toolbar anywhere on canvas (`Double-click` grip or reset in Settings); scrub previews flip automatically when top-docked.
- **Direct Canvas Fine Scrubbing**: press, hold, and drag gently anywhere on a video frame (`Shift` for `0.25x` ultra-slow precision) for real-time millisecond previews (`m:ss.mmm`) right on canvas.
- **44 px Single-Row Top Bar & Two-Pane Settings**: canvas arrows, virtualized filmstrip (`T`), virtualized gallery grid (`G`), `#N` quick jump (`Ctrl + G`), search (`Ctrl + F`), Details drawer (`I`), bilingual `EN`/`ES` interface, and **built-in 1-click Windows Default Viewer setup popup**.
- **Unified Zoom, Pan & Rotation**: cursor-anchored mouse-wheel zoom, click-drag pan, double-click toggle (`Fit` / `200%`), exact `1:1` pixels (`1`), and non-destructive `90°` rotation (`R` / `Shift + R`).
- **Diagnostics (`F12`)**: lightweight overlay showing live scrub engine (`MF` / `FFmpeg`), latency `p50`, storyboard fill, queue health, and live process RAM (`WS / Private MB`).

## Supported Formats

- **Images**: `jpg`, `jpeg`, `jfif`, `jpe`, `png`, `apng`, `gif` (animated), `webp` (static & animated), `bmp`, `ico`, `tif`, `tiff`, `tga`, `qoi`, `ppm`, `pgm`, `pbm`, plus `avif`, `heic`, `heif`, `jxl` via local `ffmpeg`.
- **Videos**: `mp4`, `mkv`, `webm`, `mov`, `avi`, `wmv`, `flv`, `m4v`, `mpg`, `mpeg`, `ts`, `m2ts`, `mts`, `3gp`, `ogv`.

## Requirements & Building

- **Rust** (`stable-x86_64-pc-windows-msvc` on Windows with Visual Studio Build Tools).
- **FFmpeg & FFprobe** on system `PATH` for video playback, HDR scrub fallback, and extra image formats (`HEIC`/`AVIF`/`JXL`). Standard image formats work standalone.

```powershell
# Build standalone release binary
cargo build --release

# Run unit and integration tests
cargo test

# Run release video scrub benchmark (synthesizes 1h 4K, long-GOP, HDR10, unindexed MKV)
cargo test --release --test scrub_bench -- --ignored --nocapture

# Launch on a specific folder or file
.\target\release\fuwMediaReproducer.exe "C:\path\to\your\media"
```

## Quick Install & Set as Default App on Windows 11/10

1. **Download & Run (`fuwMediaReproducer-v1.0.0-windows-x64.exe`)**: on first launch, **fuwMediaReproducer** automatically presents a one-click **Set as Default Media Viewer** popup — click **Install & Set Default** to copy to `%LOCALAPPDATA%\fuwMediaReproducer`, create a Start Menu shortcut, register all **36 image & video extensions** in `HKCU` (no admin UAC prompt required), and open Windows **Default apps** to confirm in one click. You can re-open this assistant anytime from **Settings → General → Windows default viewer**.
   *(Tip: pass `--setup` to force the setup prompt or `--uninstall` to unregister cleanly.)*

Or install manually from source via PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\register-windows-default.ps1
```

To remove the Windows registry entries cleanly:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\unregister-windows-default.ps1
```

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl + O` / `Ctrl + Shift + O` | Open folder / Open file |
| `Ctrl + F` / `Ctrl + G` | Search filename / Jump to `#index` |
| `Ctrl + ,` / `?` or `H` | Open Settings / Keyboard shortcuts |
| `A` / `D` or `PgUp` / `PgDn` | Previous / next file (works in images & video) |
| `←` / `→` (Images) | Previous / next image |
| `←` / `→` (Video) | Seek `±5 s` (`Shift + ←/→` for `±1 s`) |
| `Home` / `End` | First / last file |
| `Mouse Wheel` / `Drag` | Cursor-anchored zoom / Pan view |
| `Double-click canvas` | Toggle `200%` zoom / Reset `Fit` |
| `+` / `-` / `0` / `1` | Zoom in / out / Fit window / Exact `1:1` physical pixels |
| `R` / `Shift + R` / `N` | Rotate 90° CW / CCW / Toggle Lanczos vs Pixel |
| `Space` | Play or pause video (or next image) |
| `,` / `.` | Previous / next frame (while paused) |
| `↑` / `↓` / `M` / `L` | Volume `±5%` / Mute / Loop video |
| `Ctrl + S` | Export current image or video frame as PNG |
| `G` / `T` / `I` | Toggle Viewer ↔ Gallery / Filmstrip / Details drawer |
| `S` / `Delete` | Start or stop slideshow / Move current file to Recycle Bin |
| `F` or `F11` / `Esc` | Toggle fullscreen / Close modal or exit fullscreen |
| `F12` | Toggle live scrub, playback & RAM diagnostics overlay |

## License

Licensed under the [MIT License](LICENSE).
