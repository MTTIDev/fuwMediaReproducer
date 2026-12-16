# fuwMediaReproducer

A fast, **100% private**, pure-Rust native image and video folder viewer (`eframe`/`egui` + OpenGL 3.3 Core + local `ffmpeg`/`ffprobe` + `rodio` + DirectML), engineered to browse folders with 1,000+ media files effortlessly and render every image and video at maximum fidelity.

## Guaranteed Privacy (Offline First)

- **Zero Rust networking crates**: verify directly in [`Cargo.toml`](Cargo.toml) that there are no HTTP/network crates (`reqwest`, `hyper`, `ureq`, etc.).
- **Offline media viewing & disabled telemetry**: decoding, thumbnail generation, scrub storyboards, EXIF parsing, ICC color conversion, video playback, and local AI inference run strictly on your PC with ONNX telemetry disabled (`with_telemetry(false)`). Both image and video enhancements default to **Off**, and the optional scrub storyboard QOI disk cache is **Off** by default.
- **Optional on-demand AI models**: only when you explicitly request AI upscaling/restoration (or click **Download** in Settings / the paused-frame AI menu) for an uninstalled model will `fuwMediaReproducer` fetch that `.onnx` weight from Hugging Face via system `curl` and verify its pinned **SHA-256** digest.
- **Clean child-process lifecycle**: local `ffmpeg` / `ffprobe` / `curl` workers launch silently on Windows with `CREATE_NO_WINDOW`, run inside an OS **Windows Job Object** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), and are monitored by an active watchdog so zero orphan processes survive even if terminated unexpectedly.

## Hyper-Fast 3-Tier Video Scrub Previews

Holding or dragging anywhere along the video seek bar (even across **1-hour+ 4K videos**) renders an instant preview card with seamless tier refinement and adaptive canvas scrubbing:

- **Tier 0 — Bit-Reversed GPU Storyboard (`0 ms` lookup)**: asynchronously populates up to 256 keyframe snapshots in bit-reversed order across the full timeline, backed by batched `ffprobe -read_intervals` keyframe timestamp mapping and automatic unindexed-stream detection.
- **Tier 1 — Dual-Worker Fresh Keyframes (`~45–75 ms`)**: two latest-slot workers decode the nearest keyframe (`-skip_frame nokey -skip_loop_filter all`) directly over raw `rgb24` pipes as you drag, with Hable HDR10→SDR tonemapping when needed.
- **Tier 2 — Exact Frame on Dwell (`250 ms` settle)**: pausing the pointer for 250 ms upgrades the preview card to a frame-accurate decode.
- **Zero Playback Stutter**: storyboard workers run at below-normal Windows priority and automatically yield whenever the main video frame queue dips during playback.

## Paused-Frame AI Scene Reconstruction (`E`)

Pause any video and press **`E`** (or click **AI Reconstruct** in the video HUD) to locally reconstruct compressed or low-resolution scenes within a configurable **2–8 s** budget (`4.0 s` default):

- **Strategy & Budget Governor (`Auto`, `Scene AI`, `Sharp`, `Fast`)**: uses calibrated per-model `ms/tile` EMA timings and one-click compare switching (`Scene AI` ↔ `Sharp`) to pick the right engine:
  - **Scene AI — 1-Step Generative Diffusion (`PiSA-SR` ONNX bundle, `~1.8 GB` on-demand: `encoder`, `denoiser`, `decoder`)**: reconstructs missing organic anatomy, faces, eyes, animal fur/feathers, and vegetation on severely blurred or heavily compressed video frames (`~81 ms / 512² tile`, `~1.4 s` up to `2048×1152` on DirectML) with edge-preserving low-res bilateral deblocking and wavelet color fidelity alignment.
  - **Sharp — `4x-UltraSharp V2` (DAT-2, `51.8 MB`)**: crisp, artifact-free structural reconstruction ideal for text, UI, and zoomed details.
  - **Fast — `4xNomosWebPhoto RealPLKSR` (`29.9 MB`)**: fast pure-convolution restoration for HD/4K frames within tight budgets (capping `4K` long edge so 4× output stays `≤ 8192 px`).
- **Low-Latency Session Management**: mutually exclusive DirectML VRAM lifecycle (releasing previous GPU sessions before loading the next, with auto-unload after 10 minutes idle), fixed tile shapes (`512×512` PiSA-SR / RealPLKSR, `256×256` UltraSharp V2), quiet 700 ms pause prewarming, progressive tile-by-tile reveals, and bilinear 4:2:0 chroma preparation.
- **Instant Comparison & Export**: drag the interactive OpenGL scissor split-wipe (`X` toggles Split Wipe vs Full AI), hold **`C`** to peek at the original frame, switch between **`Scene AI`** and **`Sharp`** right from the compare bar, and press **`Ctrl + S`** to asynchronously save the reconstructed full-resolution PNG next to your media file.

## Modern Studio UI

- **44 px Single-Row Top Bar**: embeds navigation controls, quick `#N` jump capsule (`Ctrl + G`), inline filter/sort/slideshow & overflow popovers, layout toggles (`G` Gallery, `T` Filmstrip, `I` Details), `EN`/`ES` toggle, and centered **Inter** / **JetBrains Mono** typography.
- **Floating Glass HUD & Auto-Hide Chrome**: viewer overlays and cursor fade away cleanly when idle during playback and return smoothly on pointer movement.
- **Native Windows 11 Integration**: applies dark DWM titlebar attributes and a dedicated two-pane **Settings (`Ctrl + ,`)** modal covering General, Playback & Scrub, Image Enhancement, Video Enhancement, Paused AI Reconstruct, Models, Shortcuts, and Privacy.

## Reference-Grade Image & Video Quality

- **Custom OpenGL 3.3 Core linear-light renderer** ([`src/gl_renderer.rs`](src/gl_renderer.rs)): bypasses default `egui_glow` gamma-space mipmaps and dithering.
  - **Exact 1:1 physical pixels (`100%`)**: direct `texelFetch` with HiDPI physical-pixel grid snapping (`pixels_per_point` aware).
  - **Downscaling (`Fit`)**: linear-light **Lanczos-3** + anti-ringing backed by an FBO-generated linear-light **Lanczos-2** mipmap pyramid.
  - **Optional Image Enhancement (`Off` by default)**:
    - **Mode 1 — Smart GPU (FSR EASU + RCAS)**: linear-light AMD FSR 1.0 edge-directed upscaling + configurable sharpening (zero downloads).
    - **Mode 2 — Local 4× AI Super-Resolution**: tiled **4× ONNX** on **DirectML GPU** (CPU fallback) over zoomed regions (`4x-ClearRealityV1`, `RealESR-General v3`, `4x-UltraSharp V2`).
  - **Optional Real-Time Video Enhancement (`Off` by default)**:
    - **Mode 1 — Real-Time GPU Restoration**: OpenGL 3.3 multi-angle debanding + edge-preserving deblock/bilateral denoise + zero-halo detail recovery + FSR EASU/RCAS at `60+ FPS`.
    - **Mode 2 — Local AI Real-Time (ONNX DirectML)**: per-frame GPU upscaling/restoration (`≤1080p` for `1×`, `≤720p` for `2×`, `≤480p` for `4×`), choosing from `2x-SPAN Fast`, `2x-NomosUni Compact`, `1x-SuperScale SPAN`, or `4x-ClearRealityV1`.
- **Full-resolution images & ICC color management**: textures scale up to `GL_MAX_TEXTURE_SIZE` (`16384×16384`), transforming embedded ICC profiles (Display P3, Adobe RGB, etc.) to sRGB via `moxcms` while preserving alpha and EXIF orientation.
- **Native up to 4K GPU video pipeline**: decodes `yuv420p` / `yuv444p` / `rgba` up to `4096 px`, using **4×4 Catmull-Rom chroma upsampling**, exact **BT.601 / BT.709 / BT.2020** (Limited / Full range) conversion, anamorphic SAR correction, and **HDR10 / HLG Hable tone-mapping**.

## Key Features

- **Large-folder performance**: canvas prev/next arrows, borderless virtualized thumbnail strip (`T`), virtualized gallery grid (`G`), and instant `#N` index jump (`Ctrl + G`) for folders with thousands of files.
- **Synchronized video player**: play/pause (`Space`), custom scrub bar with instant frame previews, `-5s / +5s` (`Shift+←/→` for `-1s / +1s`), frame-by-frame stepping (`,` / `.`), speed (`0.5x`, `1x`, `1.5x`, `2x`), loop (`L`), volume (`↑` / `↓`) & mute (`M`).
- **Unified zoom, pan & rotation** for both images and videos: cursor-anchored mouse-wheel zoom, click-drag pan, double-click toggle (`Fit` ↔ `200%`), `1:1` actual pixels (`1`), and non-destructive `90°` rotation (`R` / `Shift + R`).
- **Bilingual UI (`EN` / `ES`)**: defaults to **English**, with an instant **`EN` / `ES`** toggle in the top bar (saved locally).
- **Diagnostics (`F12`)**: optional translucent performance pill showing live Tier-0 storyboard progress, Tier-1 latency, decode queue depth, and backend telemetry.

## Supported Formats

- **Images**: `jpg`, `jpeg`, `jfif`, `jpe`, `png`, `apng`, `gif` (animated), `webp` (static & animated), `bmp`, `ico`, `tif`, `tiff`, `tga`, `qoi`, `ppm`, `pgm`, `pbm`, plus `avif`, `heic`, `heif`, `jxl` via local `ffmpeg`.
- **Videos**: `mp4`, `mkv`, `webm`, `mov`, `avi`, `wmv`, `flv`, `m4v`, `mpg`, `mpeg`, `ts`, `m2ts`, `mts`, `3gp`, `ogv`.

## Requirements & Building

- **Rust** (`stable-x86_64-pc-windows-msvc` on Windows with Visual Studio Build Tools).
- **FFmpeg & FFprobe** on system `PATH` for video playback, scrub previews/thumbnails, and extra image formats (`HEIC`/`AVIF`/`JXL`). Image viewing for standard formats works standalone.

```powershell
# Build release binary
cargo build --release

# Run unit and integration tests
cargo test

# Launch on a specific folder or file
.\target\release\fuwMediaReproducer.exe "C:\path\to\your\media"
```

## Set as Default App on Windows 11

To install `fuwMediaReproducer.exe` and `DirectML.dll` into `%LOCALAPPDATA%\fuwMediaReproducer`, register all 36 supported image & video extensions in `HKCU`, and optionally open Windows 11 **Default apps**:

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
| `←` / `→` (Video) | Seek `∓5 s` (`Shift + ←/→` for `∓1 s`) |
| `Home` / `End` | First / last file |
| `Mouse Wheel` / `Drag` | Cursor-anchored zoom / Pan view |
| `Double-click canvas` | Toggle `200%` zoom / Reset `Fit` |
| `+` / `-` / `0` / `1` | Zoom in / out / Fit window / Exact `1:1` physical pixels |
| `R` / `Shift + R` / `N` | Rotate 90° CW / CCW / Toggle Lanczos vs Pixel |
| `Space` | Play or pause video (or next image) |
| `,` / `.` | Previous / next frame (while paused) |
| `↑` / `↓` / `M` / `L` | Volume `±5%` / Mute / Loop video |
| `E` | Reconstruct paused video frame with local AI (`3–5 s`) |
| `Hold C` | Peek original frame during AI comparison |
| `X` | Toggle Split Wipe vs Full AI view |
| `Ctrl + S` | Save reconstructed result or current frame as PNG |
| `G` / `T` / `I` | Toggle Viewer ↔ Gallery / Filmstrip / Details drawer |
| `S` / `Delete` | Start or stop slideshow / Move current file to Recycle Bin |
| `F` or `F11` / `Esc` | Toggle fullscreen / Close modal or exit fullscreen |
| `F12` | Toggle live scrub & playback diagnostics overlay |

## License

Licensed under the [MIT License](LICENSE).
