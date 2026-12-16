//! Local AI 4x super-resolution engine via ONNX Runtime (`DirectML` GPU with
//! CPU fallback) plus on-demand SHA-256-verified model downloading via `curl`.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui;
use image::{ImageBuffer, Rgba, RgbaImage};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::TensorRef;
use sha2::{Digest, Sha256};

use crate::settings::AiModelId;

pub const TILE_INNER: u32 = 256;
pub const TILE_PAD: u32 = 16;
pub const TILE_IN: u32 = TILE_INNER + TILE_PAD * 2;
pub const MAX_CROP_PIXELS: u64 = 1024 * 1024;

pub const BACKEND_DIRECTML: &str = "DirectML GPU";
pub const BACKEND_CPU: &str = "CPU";

static ORT_ENV: OnceLock<Result<Environment, String>> = OnceLock::new();

#[derive(Debug, Clone, Copy)]
pub struct ModelSpec {
    pub id: AiModelId,
    pub filename: &'static str,
    pub url: &'static str,
    pub expected_bytes: u64,
    pub sha256: &'static str,
    pub scale: u32,
}

const MODEL_SPECS: [ModelSpec; 6] = [
    ModelSpec {
        id: AiModelId::ClearReality4x,
        filename: "4x-ClearRealityV1-fp32-opset17.onnx",
        url: "https://huggingface.co/huggingworld/onnx-image-models/resolve/main/4x-ClearRealityV1-fp32-opset17.onnx",
        expected_bytes: 1_718_947,
        sha256: "bbce9d5a653281cfae07788d620bd4ec45712709bdf6349a06a893159efd97ce",
        scale: 4,
    },
    ModelSpec {
        id: AiModelId::RealEsrGeneral4x,
        filename: "realesr-general-x4v3.onnx",
        url: "https://huggingface.co/huggingworld/onnx-image-models/resolve/main/realesr-general-x4v3.onnx",
        expected_bytes: 4_868_759,
        sha256: "e8db65652ed421c2f8c92645d8f6fc6b07fd2868a916fdaa1a99c8d28091f097",
        scale: 4,
    },
    ModelSpec {
        id: AiModelId::UltraSharpV2_4x,
        filename: "4x-UltraSharpV2_fp32_op17.onnx",
        url: "https://huggingface.co/huggingworld/onnx-image-models/resolve/main/4x-UltraSharpV2_fp32_op17.onnx",
        expected_bytes: 51_800_517,
        sha256: "6c0201e3403745f39a9aa5273c50ed084cf6c4af5a71a4654c30252cf19bf0a5",
        scale: 4,
    },
    ModelSpec {
        id: AiModelId::Span2xFast,
        filename: "2x-spanx2-ch48.onnx",
        url: "https://huggingface.co/huggingworld/onnx-image-models/resolve/main/2x-spanx2-ch48.onnx",
        expected_bytes: 1_659_067,
        sha256: "7856a5386629b8e46cbf8a75b3446ed1ba20338c91d92d2ec961b0414b8d2d3a",
        scale: 2,
    },
    ModelSpec {
        id: AiModelId::NomosCompact2x,
        filename: "2xNomosUni_compact_otf_medium.onnx",
        url: "https://huggingface.co/huggingworld/onnx-image-models/resolve/main/2xNomosUni_compact_otf_medium.onnx",
        expected_bytes: 2_411_189,
        sha256: "75c3f46fb2efd5866d35a39ccd15ffed3277c5afe6da16e6351276a8a087b5e7",
        scale: 2,
    },
    ModelSpec {
        id: AiModelId::SuperScaleSpan1x,
        filename: "1x-SuperScale_SPAN.onnx",
        url: "https://huggingface.co/huggingworld/onnx-image-models/resolve/main/1x-SuperScale_SPAN.onnx",
        expected_bytes: 1_643_127,
        sha256: "8aa72ec6913e7255f96cecc37eec05d078be82a63ced271c0fa532108f1d4a2d",
        scale: 1,
    },
];

pub fn model_spec(id: AiModelId) -> &'static ModelSpec {
    MODEL_SPECS
        .iter()
        .find(|s| s.id == id)
        .expect("all AiModelId variants mapped")
}

/// Directory on local disk where downloaded `.onnx` weights are stored.
pub fn models_dir() -> Option<PathBuf> {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return Some(PathBuf::from(local).join("fuwMediaReproducer").join("models"));
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        return Some(PathBuf::from(xdg).join("fuwMediaReproducer").join("models"));
    }
    std::env::var_os("HOME").map(|h| {
        PathBuf::from(h)
            .join(".local")
            .join("share")
            .join("fuwMediaReproducer")
            .join("models")
    })
}

pub fn model_path(id: AiModelId) -> Option<PathBuf> {
    models_dir().map(|d| d.join(model_spec(id).filename))
}

pub fn is_model_installed_at(path: &Path) -> bool {
    fs::metadata(path).map(|m| m.is_file() && m.len() > 1024).unwrap_or(false)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadStatus {
    Idle,
    Downloading {
        model: AiModelId,
        downloaded: u64,
        total: u64,
    },
    Verifying(AiModelId),
    Error {
        model: AiModelId,
        message: String,
    },
}

#[derive(Clone)]
pub struct AiCropResult {
    pub seq: u64,
    pub frame_id: u64,
    pub model: AiModelId,
    pub rect: [u32; 4],
    pub image: Arc<RgbaImage>,
    pub backend: &'static str,
}

enum WorkerEvent {
    Done(AiCropResult),
    Failed { gen: u64, message: String },
}

struct AiJob {
    gen: u64,
    frame_id: u64,
    model: AiModelId,
    model_path: PathBuf,
    source: Arc<RgbaImage>,
    rect: [u32; 4],
}

#[derive(Default)]
struct MailboxState {
    pending: Option<AiJob>,
    closed: bool,
}

struct Mailbox {
    state: Mutex<MailboxState>,
    cv: Condvar,
}

impl Mailbox {
    fn new() -> Self {
        Self {
            state: Mutex::new(MailboxState::default()),
            cv: Condvar::new(),
        }
    }

    fn post(&self, job: AiJob) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.closed {
            guard.pending = Some(job);
            self.cv.notify_one();
        }
    }

    fn take_blocking(&self) -> Option<AiJob> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(job) = guard.pending.take() {
                return Some(job);
            }
            if guard.closed {
                return None;
            }
            guard = self.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn close(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.closed = true;
        guard.pending = None;
        self.cv.notify_all();
    }
}

/// Manages asynchronous crop super-resolution and on-demand model downloads.
pub struct AiUpscaler {
    ctx: egui::Context,
    mailbox: Arc<Mailbox>,
    generation: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    event_rx: Receiver<WorkerEvent>,
    worker: Option<JoinHandle<()>>,

    current_crop: Option<AiCropResult>,
    active_backend: Option<&'static str>,
    last_error: Option<String>,
    seq_counter: u64,

    dl_status: Arc<Mutex<DownloadStatus>>,
    dl_cancel: Option<Arc<AtomicBool>>,
    dl_thread: Option<JoinHandle<()>>,
}

impl AiUpscaler {
    pub fn new(ctx: &egui::Context) -> Self {
        let mailbox = Arc::new(Mailbox::new());
        let generation = Arc::new(AtomicU64::new(0));
        let busy = Arc::new(AtomicBool::new(false));
        let (event_tx, event_rx) = unbounded();

        let mb = mailbox.clone();
        let gen_ref = generation.clone();
        let busy_ref = busy.clone();
        let ui_ctx = ctx.clone();

        let worker = thread::Builder::new()
            .name("fuw-ai-worker".into())
            .spawn(move || worker_loop(mb, gen_ref, busy_ref, event_tx, ui_ctx))
            .ok();

        Self {
            ctx: ctx.clone(),
            mailbox,
            generation,
            busy,
            event_rx,
            worker,
            current_crop: None,
            active_backend: None,
            last_error: None,
            seq_counter: 0,
            dl_status: Arc::new(Mutex::new(DownloadStatus::Idle)),
            dl_cancel: None,
            dl_thread: None,
        }
    }

    /// Drains finished AI inference results into the UI cache.
    pub fn poll(&mut self) {
        let active_gen = self.generation.load(Ordering::Relaxed);
        while let Ok(ev) = self.event_rx.try_recv() {
            match ev {
                WorkerEvent::Done(mut res) => {
                    self.seq_counter = self.seq_counter.wrapping_add(1);
                    res.seq = self.seq_counter;
                    self.active_backend = Some(res.backend);
                    self.last_error = None;
                    self.current_crop = Some(res);
                }
                WorkerEvent::Failed { gen, message } => {
                    if gen == active_gen {
                        self.last_error = Some(message);
                    }
                }
            }
        }
    }

    pub fn request_crop(
        &mut self,
        frame_id: u64,
        source: Arc<RgbaImage>,
        rect: [u32; 4],
        model: AiModelId,
        model_file: PathBuf,
    ) {
        let gen = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.last_error = None;
        self.busy.store(true, Ordering::Relaxed);
        self.mailbox.post(AiJob {
            gen,
            frame_id,
            model,
            model_path: model_file,
            source,
            rect,
        });
    }

    pub fn clear_cache(&mut self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.busy.store(false, Ordering::Relaxed);
        self.current_crop = None;
        self.last_error = None;
    }

    pub fn current_crop(&self) -> Option<&AiCropResult> {
        self.current_crop.as_ref()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }

    pub fn active_backend(&self) -> Option<&'static str> {
        self.active_backend
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn download_status(&self) -> DownloadStatus {
        self.dl_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn is_model_installed(&self, model: AiModelId) -> bool {
        model_path(model)
            .map(|p| is_model_installed_at(&p))
            .unwrap_or(false)
    }

    pub fn start_download(&mut self, model: AiModelId, ctx: &egui::Context) {
        if matches!(
            self.download_status(),
            DownloadStatus::Downloading { .. } | DownloadStatus::Verifying(_)
        ) {
            return;
        }
        if let Some(handle) = self.dl_thread.take() {
            let _ = handle.join();
        }
        let Some(dest_dir) = models_dir() else {
            *self.dl_status.lock().unwrap_or_else(|e| e.into_inner()) = DownloadStatus::Error {
                model,
                message: "Cannot resolve local models directory".into(),
            };
            return;
        };

        let spec = model_spec(model);
        let cancel = Arc::new(AtomicBool::new(false));
        self.dl_cancel = Some(cancel.clone());
        *self.dl_status.lock().unwrap_or_else(|e| e.into_inner()) = DownloadStatus::Downloading {
            model,
            downloaded: 0,
            total: spec.expected_bytes,
        };
        ctx.request_repaint();

        let status_arc = self.dl_status.clone();
        let ui_ctx = ctx.clone();

        let handle = thread::Builder::new()
            .name("fuw-model-dl".into())
            .spawn(move || {
                let res = download_model_with_progress(spec, &dest_dir, &cancel, |done| {
                    *status_arc.lock().unwrap_or_else(|e| e.into_inner()) =
                        DownloadStatus::Downloading {
                            model,
                            downloaded: done,
                            total: spec.expected_bytes,
                        };
                    ui_ctx.request_repaint();
                }, || {
                    *status_arc.lock().unwrap_or_else(|e| e.into_inner()) =
                        DownloadStatus::Verifying(model);
                    ui_ctx.request_repaint();
                });

                let next = match res {
                    Ok(_) => DownloadStatus::Idle,
                    Err(_) if cancel.load(Ordering::Relaxed) => DownloadStatus::Idle,
                    Err(msg) => DownloadStatus::Error {
                        model,
                        message: msg,
                    },
                };
                *status_arc.lock().unwrap_or_else(|e| e.into_inner()) = next;
                ui_ctx.request_repaint();
            })
            .ok();

        self.dl_thread = handle;
    }

    pub fn cancel_download(&mut self) {
        if let Some(flag) = &self.dl_cancel {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub fn delete_model(&mut self, model: AiModelId) -> Result<(), String> {
        self.cancel_download();
        if let Some(crop) = &self.current_crop {
            if crop.model == model {
                self.clear_cache();
            }
        }
        if let Some(path) = model_path(model) {
            if path.exists() {
                fs::remove_file(&path).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    pub fn shutdown(&mut self) {
        self.cancel_download();
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.mailbox.close();
        self.ctx.request_repaint();
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        if let Some(h) = self.dl_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AiUpscaler {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Computes an expanded, 32-pixel-aligned crop rectangle around `visible`,
/// capped so the source crop never exceeds `MAX_CROP_PIXELS`.
pub fn compute_crop_rect(img_w: u32, img_h: u32, visible: [u32; 4]) -> Option<[u32; 4]> {
    if img_w == 0 || img_h == 0 {
        return None;
    }
    let vx = visible[0].min(img_w);
    let vy = visible[1].min(img_h);
    let vw = visible[2].min(img_w.saturating_sub(vx));
    let vh = visible[3].min(img_h.saturating_sub(vy));
    if vw == 0 || vh == 0 {
        return None;
    }
    if (vw as u64) * (vh as u64) > MAX_CROP_PIXELS {
        return None;
    }

    let mx = (vw / 5).max(32);
    let my = (vh / 5).max(32);
    let x0 = (vx.saturating_sub(mx) / 32) * 32;
    let y0 = (vy.saturating_sub(my) / 32) * 32;
    let x1 = (vx.saturating_add(vw).saturating_add(mx))
        .div_ceil(32)
        .saturating_mul(32)
        .min(img_w);
    let y1 = (vy.saturating_add(vh).saturating_add(my))
        .div_ceil(32)
        .saturating_mul(32)
        .min(img_h);
    let ew = x1.saturating_sub(x0);
    let eh = y1.saturating_sub(y0);
    if (ew as u64) * (eh as u64) <= MAX_CROP_PIXELS {
        Some([x0, y0, ew, eh])
    } else {
        Some([vx, vy, vw, vh])
    }
}

/// Returns `true` if `outer` completely encloses `inner`.
pub fn rect_covers(outer: [u32; 4], inner: [u32; 4]) -> bool {
    let [ox, oy, ow, oh] = outer;
    let [ix, iy, iw, ih] = inner;
    iw > 0
        && ih > 0
        && ix >= ox
        && iy >= oy
        && ix.saturating_add(iw) <= ox.saturating_add(ow)
        && iy.saturating_add(ih) <= oy.saturating_add(oh)
}

/// Synchronously downloads `model` into `dest_dir` via `curl` and verifies its
/// SHA-256 hash against the pinned digest.
pub fn download_model_blocking(model: AiModelId, dest_dir: &Path) -> Result<PathBuf, String> {
    let cancel = AtomicBool::new(false);
    download_model_with_progress(model_spec(model), dest_dir, &cancel, |_| {}, || {})
}

fn curl_program() -> &'static str {
    #[cfg(windows)]
    {
        "curl.exe"
    }
    #[cfg(not(windows))]
    {
        "curl"
    }
}

fn download_model_with_progress(
    spec: &ModelSpec,
    dest_dir: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64),
    mut on_verifying: impl FnMut(),
) -> Result<PathBuf, String> {
    fs::create_dir_all(dest_dir).map_err(|e| format!("create models dir: {e}"))?;
    let final_path = dest_dir.join(spec.filename);
    let part_path = dest_dir.join(format!("{}.part", spec.filename));
    let _ = fs::remove_file(&part_path);

    let mut cmd = Command::new(curl_program());
    cmd.args([
        "-fL",
        "--silent",
        "--show-error",
        "--connect-timeout",
        "15",
        "--max-time",
        "600",
        "--retry",
        "2",
        "-o",
    ])
    .arg(&part_path)
    .arg(spec.url)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start {}: {e}", curl_program()))?;

    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(&part_path);
            return Err("Download canceled".into());
        }
        if let Ok(m) = fs::metadata(&part_path) {
            on_progress(m.len());
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(&part_path);
                return Err(format!("Download failed: {e}"));
            }
        }
    };

    if !status.success() {
        let mut stderr = String::new();
        if let Some(mut err_pipe) = child.stderr.take() {
            let _ = err_pipe.read_to_string(&mut stderr);
        }
        let _ = fs::remove_file(&part_path);
        let detail = stderr.trim();
        return Err(if detail.is_empty() {
            format!("curl exited with status {status}")
        } else {
            detail.to_string()
        });
    }

    on_verifying();
    let digest = sha256_file_hex(&part_path).inspect_err(|_| {
        let _ = fs::remove_file(&part_path);
    })?;
    if !digest.eq_ignore_ascii_case(spec.sha256) {
        let _ = fs::remove_file(&part_path);
        return Err(format!(
            "SHA-256 mismatch (expected {}, got {digest})",
            spec.sha256
        ));
    }

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&part_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&part_path);
        format!("rename downloaded model: {e}")
    })?;
    Ok(final_path)
}

fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("open file for sha256: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("read file for sha256: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let bytes = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in bytes {
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn ort_env() -> Result<&'static Environment, String> {
    ORT_ENV
        .get_or_init(|| {
            ort::init()
                .with_name("fuwMediaReproducer")
                .with_telemetry(false)
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}

#[cfg(windows)]
fn try_load_directml_session(env: &Environment, model_path: &Path) -> ort::Result<Session> {
    let dml = ort::ep::DirectML::default()
        .with_performance_preference(ort::ep::directml::PerformancePreference::HighPerformance)
        .build()
        .error_on_failure();
    let mut builder = Session::builder(env)?
        .with_execution_providers([dml])?
        .with_memory_pattern(false)?
        .with_parallel_execution(false)?;
    builder.commit_from_file(model_path)
}

pub(crate) fn load_session(model_path: &Path) -> Result<(Session, &'static str), String> {
    let env = ort_env()?;

    #[cfg(windows)]
    if let Ok(session) = try_load_directml_session(env, model_path) {
        return Ok((session, BACKEND_DIRECTML));
    }

    let session = Session::builder(env)
        .map_err(|e| e.to_string())?
        .commit_from_file(model_path)
        .map_err(|e| e.to_string())?;
    Ok((session, BACKEND_CPU))
}

#[inline]
pub(crate) fn reflect_index(idx: i32, len: i32) -> u32 {
    if len <= 1 {
        return 0;
    }
    let mut i = idx;
    while i < 0 || i >= len {
        if i < 0 {
            i = -i;
        }
        if i >= len {
            i = 2 * len - 2 - i;
        }
    }
    i as u32
}

/// Runs tiled 4x ONNX super-resolution on `crop_rect` within `full_img`.
pub fn upscale_crop_with_session(
    session: &mut Session,
    full_img: &RgbaImage,
    crop_rect: [u32; 4],
    cancel_check: &dyn Fn() -> bool,
) -> Result<Option<RgbaImage>, String> {
    let [cx, cy, cw, ch] = crop_rect;
    if cw == 0 || ch == 0 {
        return Err("empty crop rectangle".into());
    }
    let img_w = full_img.width() as i32;
    let img_h = full_img.height() as i32;
    let in_side = TILE_IN as usize;
    let plane = in_side * in_side;
    let mut input_buf = vec![0.0f32; 3 * plane];

    let mut out_img: Option<RgbaImage> = None;
    let mut out_scale: u32 = 4;

    let mut ty = 0u32;
    while ty < ch {
        let th = TILE_INNER.min(ch - ty);
        let mut tx = 0u32;
        while tx < cw {
            if cancel_check() {
                return Ok(None);
            }
            let tw = TILE_INNER.min(cw - tx);

            for y in 0..in_side {
                let sy = cy as i32 + ty as i32 - TILE_PAD as i32 + y as i32;
                let ry = reflect_index(sy, img_h);
                for x in 0..in_side {
                    let sx = cx as i32 + tx as i32 - TILE_PAD as i32 + x as i32;
                    let rx = reflect_index(sx, img_w);
                    let px = full_img.get_pixel(rx, ry);
                    let idx = y * in_side + x;
                    input_buf[idx] = px[0] as f32 / 255.0;
                    input_buf[plane + idx] = px[1] as f32 / 255.0;
                    input_buf[2 * plane + idx] = px[2] as f32 / 255.0;
                }
            }

            let tensor = TensorRef::from_array_view(([1usize, 3, in_side, in_side], &*input_buf))
                .map_err(|e| e.to_string())?;
            let outputs = session
                .run(ort::inputs![tensor])
                .map_err(|e| e.to_string())?;
            if outputs.len() == 0 {
                return Err("ONNX model returned zero outputs".into());
            }
            let (out_shape, out_data) = outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| e.to_string())?;
            let dims: &[i64] = out_shape;
            if dims.len() != 4 || dims[1] != 3 || dims[2] <= 0 || dims[3] <= 0 {
                return Err(format!("Unexpected ONNX output shape: {dims:?}"));
            }
            let out_h = dims[2] as usize;
            let out_w = dims[3] as usize;
            let scale = (out_h as u32) / TILE_IN;
            if scale == 0 || (scale * TILE_IN) as usize != out_h || out_w != out_h {
                return Err(format!("Unexpected ONNX tile output size: {out_w}x{out_h}"));
            }

            if out_img.is_none() {
                out_scale = scale;
                out_img = Some(ImageBuffer::from_pixel(
                    cw * scale,
                    ch * scale,
                    Rgba([0, 0, 0, 255]),
                ));
            }
            let dst = out_img.as_mut().expect("allocated");
            let out_plane = out_h * out_w;
            let pad_out = (TILE_PAD * scale) as usize;
            let copy_w = (tw * scale) as usize;
            let copy_h = (th * scale) as usize;
            let dst_base_x = (tx * scale) as usize;
            let dst_base_y = (ty * scale) as usize;

            for dy in 0..copy_h {
                let oy = pad_out + dy;
                let row_off = oy * out_w;
                for dx in 0..copy_w {
                    let ox = pad_out + dx;
                    let idx = row_off + ox;
                    let r = (out_data[idx].clamp(0.0, 1.0) * 255.0).round() as u8;
                    let g = (out_data[out_plane + idx].clamp(0.0, 1.0) * 255.0).round() as u8;
                    let b = (out_data[2 * out_plane + idx].clamp(0.0, 1.0) * 255.0).round() as u8;
                    dst.put_pixel(
                        (dst_base_x + dx) as u32,
                        (dst_base_y + dy) as u32,
                        Rgba([r, g, b, 255]),
                    );
                }
            }

            tx += TILE_INNER;
        }
        ty += TILE_INNER;
    }

    let mut dst = out_img.ok_or_else(|| "no tiles processed".to_string())?;
    upsample_crop_alpha_if_needed(full_img, crop_rect, out_scale, &mut dst);
    Ok(Some(dst))
}

fn upsample_crop_alpha_if_needed(
    full_img: &RgbaImage,
    crop_rect: [u32; 4],
    scale: u32,
    dst: &mut RgbaImage,
) {
    let [cx, cy, cw, ch] = crop_rect;
    let mut has_alpha = false;
    'scan: for y in 0..ch {
        for x in 0..cw {
            if full_img.get_pixel(cx + x, cy + y)[3] < 255 {
                has_alpha = true;
                break 'scan;
            }
        }
    }
    if !has_alpha {
        return;
    }
    let dw = dst.width();
    let dh = dst.height();
    let s = scale as f32;
    for dy in 0..dh {
        let sy_f = ((dy as f32 + 0.5) / s - 0.5).clamp(0.0, (ch - 1) as f32);
        let y0 = sy_f.floor() as u32;
        let y1 = (y0 + 1).min(ch - 1);
        let fy = sy_f - y0 as f32;
        for dx in 0..dw {
            let sx_f = ((dx as f32 + 0.5) / s - 0.5).clamp(0.0, (cw - 1) as f32);
            let x0 = sx_f.floor() as u32;
            let x1 = (x0 + 1).min(cw - 1);
            let fx = sx_f - x0 as f32;

            let a00 = full_img.get_pixel(cx + x0, cy + y0)[3] as f32;
            let a10 = full_img.get_pixel(cx + x1, cy + y0)[3] as f32;
            let a01 = full_img.get_pixel(cx + x0, cy + y1)[3] as f32;
            let a11 = full_img.get_pixel(cx + x1, cy + y1)[3] as f32;
            let top = a00 + (a10 - a00) * fx;
            let bot = a01 + (a11 - a01) * fx;
            let a = (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8;
            dst.get_pixel_mut(dx, dy)[3] = a;
        }
    }
}

/// Synchronously runs 4x ONNX super-resolution on `img` using `model_path`.
pub fn upscale_image_with_model(
    model_path: &Path,
    img: &RgbaImage,
) -> Result<(RgbaImage, &'static str), String> {
    let (mut session, backend) = load_session(model_path)?;
    let rect = [0, 0, img.width(), img.height()];
    let out = upscale_crop_with_session(&mut session, img, rect, &|| false)?
        .ok_or_else(|| "upscale unexpectedly canceled".to_string())?;
    Ok((out, backend))
}

struct CachedSession {
    model: AiModelId,
    path: PathBuf,
    session: Session,
    backend: &'static str,
}

fn worker_loop(
    mailbox: Arc<Mailbox>,
    generation: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    tx: Sender<WorkerEvent>,
    ctx: egui::Context,
) {
    let mut cached: Option<CachedSession> = None;

    while let Some(job) = mailbox.take_blocking() {
        if generation.load(Ordering::Relaxed) != job.gen {
            if generation.load(Ordering::Relaxed) == job.gen {
                busy.store(false, Ordering::Relaxed);
            }
            continue;
        }

        let need_reload = cached
            .as_ref()
            .map(|c| c.model != job.model || c.path != job.model_path)
            .unwrap_or(true);
        if need_reload {
            cached = None;
            match load_session(&job.model_path) {
                Ok((session, backend)) => {
                    cached = Some(CachedSession {
                        model: job.model,
                        path: job.model_path.clone(),
                        session,
                        backend,
                    });
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Failed {
                        gen: job.gen,
                        message: e,
                    });
                    if generation.load(Ordering::Relaxed) == job.gen {
                        busy.store(false, Ordering::Relaxed);
                    }
                    ctx.request_repaint();
                    continue;
                }
            }
        }

        if let Some(cs) = cached.as_mut() {
            let cancel_check = || generation.load(Ordering::Relaxed) != job.gen;
            match upscale_crop_with_session(&mut cs.session, &job.source, job.rect, &cancel_check) {
                Ok(Some(out_img)) => {
                    if !cancel_check() {
                        let _ = tx.send(WorkerEvent::Done(AiCropResult {
                            seq: 0,
                            frame_id: job.frame_id,
                            model: job.model,
                            rect: job.rect,
                            image: Arc::new(out_img),
                            backend: cs.backend,
                        }));
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Failed {
                        gen: job.gen,
                        message: e,
                    });
                }
            }
        }

        if generation.load(Ordering::Relaxed) == job.gen {
            busy.store(false, Ordering::Relaxed);
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_rect_and_coverage() {
        let crop = compute_crop_rect(4000, 3000, [1000, 800, 400, 300]).unwrap();
        assert!(rect_covers(crop, [1000, 800, 400, 300]));
        assert_eq!(crop[0] % 32, 0);
        assert_eq!(crop[1] % 32, 0);
        assert!((crop[2] as u64) * (crop[3] as u64) <= MAX_CROP_PIXELS);

        // Visible rect larger than MAX_CROP_PIXELS returns None so GPU shader handles it.
        assert_eq!(compute_crop_rect(4000, 3000, [0, 0, 2000, 1500]), None);

        // Reflect helper stays within bounds.
        for i in -20..30 {
            let r = reflect_index(i, 10);
            assert!(r < 10);
        }
        assert_eq!(reflect_index(-5, 1), 0);
    }
}
