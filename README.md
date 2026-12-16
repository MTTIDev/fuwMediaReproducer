# fuwMediaReproducer

A fast, **100% private**, pure-Rust native image and video folder viewer (`eframe`/`egui` + OpenGL 3.3 Core + local `ffmpeg`/`ffprobe` + `rodio`), engineered to browse folders with 1,000+ media files effortlessly and render every image and video at maximum fidelity.

## Guaranteed Privacy (Offline First)

- **Zero Rust networking crates**: verify directly in [`Cargo.toml`](Cargo.toml) that there are no HTTP/network crates (`reqwest`, `hyper`, `ureq`, etc.).
- **Offline media viewing & disabled telemetry**: decoding, thumbnail generation, EXIF parsing, ICC color conversion, video playback, and local AI inference run strictly on your PC with ONNX telemetry disabled (`with_telemetry(false)`).
- **Optional on-demand AI models**: the default **Option 1 (Smart GPU FSR)** never touches the network. Only if you enable **Option 2 (AI Super-Resolution)** in **Settings (`Ctrl+,`)** and choose a model that is not downloaded yet will `fuwMediaReproducer` fetch that single `.onnx` file from Hugging Face via system `curl` and verify its pinned **SHA-256** digest.
- **Clean child-process lifecycle**: local `ffmpeg` / `ffprobe` / `curl` workers launch silently on Windows with `CREATE_NO_WINDOW` (no flashing console windows) and are deterministically terminated when switching files, canceling, or closing the app.

## Reference-Grade Image & Video Quality

- **Custom OpenGL 3.3 Core linear-light renderer** ([`src/gl_renderer.rs`](src/gl_renderer.rs)): bypasses default `egui_glow` gamma-space box mipmaps and dithering.
  - **Exact 1:1 physical pixels (`100%`)**: direct `texelFetch` with HiDPI physical-pixel grid snapping (`pixels_per_point` aware).
  - **Downscaling (`Fit`)**: linear-light **Lanczos-3** + anti-ringing backed by an FBO-generated linear-light **Lanczos-2** mipmap pyramid (sampling level `0` untouched for scales between 50% and 100%).
  - **Option 1 — Smart GPU Upscaling (Default)**: two-pass linear-light **AMD FSR 1.0 (EASU edge-directed upscaling + perceptual RCAS adaptive sharpening)** across the entire zoom range up to `2000%` (with configurable RCAS sharpness in **Settings**). Works on both images and videos with zero extra downloads. Toggle **Smart/AI** vs **Pixels** anytime with `N`.
  - **Option 2 — Local 4× AI Super-Resolution (Optional)**: configurable in **Settings (`Ctrl+,`)**, runs tiled **4× ONNX** super-resolution locally on your **DirectML GPU** (with automatic CPU fallback) over the zoomed image viewport and renders it seamlessly onto the OpenGL canvas. Includes on-demand download + SHA-256 verification for:
    - `4x-ClearRealityV1` (~1.7 MB, fast)
    - `RealESR-General v3` (~4.9 MB, balanced)
    - `4x-UltraSharp V2` (~51.8 MB, maximum detail)
- **Full-resolution images & ICC color management**: textures scale up to the GPU's `GL_MAX_TEXTURE_SIZE` (up to `16384×16384`), automatically converting embedded ICC profiles (Display P3, Adobe RGB, etc.) to sRGB via `moxcms` while preserving alpha and EXIF orientation.
- **Native up to 4K GPU video pipeline**: decodes `yuv420p` / `yuv444p` (or `rgba` for alpha video) up to `4096 px`, performs **4×4 Catmull-Rom chroma upsampling** and exact **BT.601 / BT.709 / BT.2020** (Limited TV / Full PC range) conversion directly on the GPU, plus **HDR10 / HLG Hable tone-mapping** via `zscale`.

## Key Features

- **Large-folder performance**: left/right navigation arrows on the canvas, horizontally virtualized thumbnail strip (`T`), vertically virtualized gallery grid (`G`), and instant `#N` index jump (`Ctrl+G`) + slider for folders with thousands of files.
- **Synchronized video player**: play/pause (`Space`), smooth scrub seek bar, `-5s / +5s`, frame-by-frame stepping (`,` / `.`), speed (`0.5x`, `1x`, `1.5x`, `2x`), loop (`L`), volume & mute (`M`).
- **Unified zoom, pan & rotation** for both images and videos: cursor-anchored mouse-wheel zoom, click-drag pan, double-click toggle (`Fit` ↔ `200%`), `1:1` actual pixels, and non-destructive `90°` rotation (`R` / `Shift+R`).
- **Bilingual UI (`EN` / `ES`)**: defaults to **English**, with an instant **`EN` / `ES`** toggle in the top bar (saved locally).
- **Filtering, sorting & utilities**: natural alphanumeric sorting (`img2` before `img10`), sort by name/date/size/type, filter by All / Images / Videos, instant filename search, optional subfolder scanning, slideshow (`S`), EXIF & media info drawer (`I`), Recycle Bin delete (`Del`), fullscreen (`F` / `F11`), and drag-and-drop.

## Supported Formats

- **Images**: `jpg`, `jpeg`, `jfif`, `jpe`, `png`, `apng`, `gif` (animated), `webp` (static & animated), `bmp`, `ico`, `tif`, `tiff`, `tga`, `qoi`, `ppm`, `pgm`, `pbm`, plus `avif`, `heic`, `heif`, `jxl` via local `ffmpeg`.
- **Videos**: `mp4`, `mkv`, `webm`, `mov`, `avi`, `wmv`, `flv`, `m4v`, `mpg`, `mpeg`, `ts`, `m2ts`, `mts`, `3gp`, `ogv`.

## Requirements & Building

- **Rust** (`stable-x86_64-pc-windows-msvc` on Windows with Visual Studio Build Tools).
- **FFmpeg & FFprobe** on system `PATH` for video playback, video thumbnails, and extra image formats (`HEIC`/`AVIF`/`JXL`). Image viewing for standard formats works completely standalone.

```powershell
# Build release binary
cargo build --release

# Run unit and integration tests
cargo test

# Launch on a specific folder or file
.\target\release\fuwMediaReproducer.exe "C:\path\to\your\media"
```

## Set as Default App on Windows 11

To install `fuwMediaReproducer.exe` into `%LOCALAPPDATA%\fuwMediaReproducer`, register all 36 supported image & video extensions in `HKCU` (setting per-user defaults automatically for unowned extensions), and open Windows 11 **Default apps** directly on `fuwMediaReproducer`:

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
| `←` / `→` or `A` / `D` | Previous / next file |
| `Home` / `End` | First / last file |
| `Ctrl + G` | Focus quick jump (`#N`) |
| `Ctrl + ,` | Open / close Settings |
| `Mouse Wheel` | Cursor-anchored zoom |
| `Drag` / `Double-click` | Pan view / Toggle `Fit` ↔ `200%` |
| `+` / `-` | Zoom in / out |
| `0` / `1` | Fit to window / Exact `1:1` physical pixels |
| `N` | Toggle Smart / AI / Exact pixels |
| `R` / `Shift + R` | Rotate 90° clockwise / counter-clockwise |
| `Space` | Play/pause video (or next image) |
| `,` / `.` | Previous / next frame (while paused) |
| `M` / `L` | Mute / Loop video |
| `G` | Toggle Viewer / Gallery grid |
| `T` | Show / hide thumbnail strip |
| `I` | Show / hide details & EXIF panel |
| `S` | Start / stop slideshow |
| `F` or `F11` | Toggle fullscreen |
| `Delete` | Move current file to Recycle Bin |
| `?` or `H` | Show shortcuts help window |
| `Esc` | Close modal or exit fullscreen |

## License

Licensed under the [MIT License](LICENSE).
