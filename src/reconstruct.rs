//! Paused-frame high-power AI scene reconstruction (3–5 s local DirectML budget).
//!
//! * **Quality model**: `4x-UltraSharpV2_fp32_op17.onnx` (DAT2) — crisp,
//!   artifact-free structural reconstruction over zoomed regions and SD/cropped frames.
//! * **Fast / full-frame model**: `4xNomosWebPhoto_RealPLKSR.onnx` — pure convolutions
//!   trained on web/video degradations for sub-3.5 s execution up to full 1080p.
//! * **Budget governor (`Auto`)**: estimates total run time per frame from calibrated
//!   EMA `ms_per_tile` and picks native Quality DAT2, mildly scaled Quality DAT2, or
//!   native/ROI RealPLKSR to stay within the user's 2–8 s budget.
//! * **Cold-start mitigation**: prewarms the selected session quietly after 700 ms pause
//!   (if the model is already downloaded), emits progressive tile-by-tile reveals, and
//!   caches results by `frame.seq` for instant toggle/compare.

use std::collections::HashMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::FilterType;
use image::{ColorType, ImageEncoder, RgbaImage};
use ort::session::Session;

use crate::ai_tiling::{self, plan_tiles};
use crate::ai_upscaler::{
    is_model_installed, load_session_with_opts, model_component_paths, model_spec, SessionOpts,
};
use crate::flux_engine::{self, FluxSession};
use crate::settings::{AiModelId, AppSettings, ReconstructMode};
use crate::video_ai::video_frame_to_rgba;
use crate::video_player::VideoFrame;

/// Generative photorealistic scene reconstruction engine (`FLUX.1-dev Q5_K_S Img2Img`).
pub const RECONSTRUCT_DIFFUSION_MODEL: AiModelId = AiModelId::FluxImg2Img;
/// Primary quality model used for paused-frame reconstruction (`4x-UltraSharpV2` DAT2).
pub const RECONSTRUCT_QUALITY_MODEL: AiModelId = AiModelId::UltraSharpV2_4x;
/// Primary fast full-frame model used for paused-frame reconstruction (`4xNomosWebPhoto_RealPLKSR`).
pub const RECONSTRUCT_FAST_MODEL: AiModelId = AiModelId::NomosWebPhotoPlksr4x;

/// Highest bit namespace differentiating paused-frame reconstructions in `MediaGlRenderer`.
pub const RECONSTRUCT_SEQ_BIT: u64 = 1 << 61;

const IDLE_RELEASE_SECS: u64 = 600;
const MAX_CACHED_RESULTS: usize = 6;
const MAX_OUT_LONG_SIDE: u32 = 8192;

#[derive(Debug, Clone)]
pub struct ReconstructPlan {
    pub model: AiModelId,
    /// `[x, y, w, h]` inside the decoded video frame.
    pub roi: [u32; 4],
    /// Resolution passed into the ONNX model (`== [roi_w, roi_h]` unless mild pre-downscale).
    pub pre_scale_dims: [u32; 2],
    pub tile_in: u32,
    pub tile_pad: u32,
    pub tile_count: usize,
    pub est_secs: f32,
    pub flux_strength: f32,
    pub flux_4k_refine: bool,
}

impl ReconstructPlan {
    pub fn tier_tag(&self) -> &'static str {
        match self.model {
            AiModelId::FluxImg2Img if self.flux_4k_refine => "FLUX.1 4K",
            AiModelId::FluxImg2Img => "FLUX.1 1.5K",
            AiModelId::UltraSharpV2_4x => "Sharp (UltraSharp V2 · DAT2)",
            AiModelId::NomosWebPhotoPlksr4x => "Fast (RealPLKSR)",
            AiModelId::RealWebPhotoDat2_4x => "Quality (DAT2)",
            _ => "AI 4x",
        }
    }
}

fn default_ms_per_tile(model: AiModelId) -> f32 {
    match model {
        AiModelId::UltraSharpV2_4x => 390.0,
        AiModelId::RealWebPhotoDat2_4x => 398.0,
        AiModelId::NomosWebPhotoPlksr4x => 252.0,
        _ => 180.0,
    }
}

fn estimate_secs(w: u32, h: u32, model: AiModelId, ms_per_tile: f32) -> (usize, f32) {
    let spec = model_spec(model);
    let tiles = plan_tiles(w, h, spec.tile_in, spec.tile_pad).len().max(1);
    let secs = (tiles as f32 * ms_per_tile) / 1000.0 + 0.08;
    (tiles, secs)
}

fn even_capped_dims(w: u32, h: u32, max_long_side: u32) -> [u32; 2] {
    let long = w.max(h).max(2) as f32;
    let s = (max_long_side.max(64) as f32 / long).min(1.0);
    let ew = (((w as f32 * s) / 2.0).round() as u32 * 2).max(2);
    let eh = (((h as f32 * s) / 2.0).round() as u32 * 2).max(2);
    [ew, eh]
}

/// Plans model selection, ROI, optional target dims, and time estimate for a paused frame.
pub fn plan_reconstruction(
    frame_w: u32,
    frame_h: u32,
    zoomed_roi: Option<[u32; 4]>,
    settings: &AppSettings,
    flux_installed: bool,
) -> ReconstructPlan {
    let roi = zoomed_roi.unwrap_or([0, 0, frame_w, frame_h]);
    let rw = roi[2].clamp(2, frame_w.max(2));
    let rh = roi[3].clamp(2, frame_h.max(2));
    let roi = [
        roi[0].min(frame_w.saturating_sub(rw)),
        roi[1].min(frame_h.saturating_sub(rh)),
        rw,
        rh,
    ];

    let budget = settings.reconstruct_budget_secs.clamp(2.0, 8.0);
    let flux_strength = settings.flux_strength.clamp(0.30, 0.75);
    let flux_4k = settings.flux_4k_refine;
    let ms_quality = settings
        .ms_per_tile_for(RECONSTRUCT_QUALITY_MODEL)
        .unwrap_or_else(|| default_ms_per_tile(RECONSTRUCT_QUALITY_MODEL));
    let ms_fast = settings
        .ms_per_tile_for(RECONSTRUCT_FAST_MODEL)
        .unwrap_or_else(|| default_ms_per_tile(RECONSTRUCT_FAST_MODEL));

    let max_in_long = MAX_OUT_LONG_SIDE / 4; // 2048 px so 4x output never exceeds 8192 px
    let make_plan = |model: AiModelId, dims: [u32; 2], ms: f32| {
        let spec = model_spec(model);
        let (tile_count, est_secs) = estimate_secs(dims[0], dims[1], model, ms);
        ReconstructPlan {
            model,
            roi,
            pre_scale_dims: dims,
            tile_in: spec.tile_in,
            tile_pad: spec.tile_pad,
            tile_count,
            est_secs,
            flux_strength,
            flux_4k_refine: flux_4k,
        }
    };
    let make_flux_plan = || {
        let spec = model_spec(RECONSTRUCT_DIFFUSION_MODEL);
        let target_dims = flux_engine::plan_flux_dims(rw, rh, flux_4k);
        let p1_steps = ((24.0 * flux_strength) as usize).max(1);
        let (tile_count, est_secs) = if flux_4k {
            let tiles = 6usize;
            (p1_steps + tiles, 165.0)
        } else {
            (p1_steps, 48.0)
        };
        ReconstructPlan {
            model: RECONSTRUCT_DIFFUSION_MODEL,
            roi,
            pre_scale_dims: target_dims,
            tile_in: spec.tile_in,
            tile_pad: spec.tile_pad,
            tile_count,
            est_secs,
            flux_strength,
            flux_4k_refine: flux_4k,
        }
    };

    match settings.reconstruct_mode {
        ReconstructMode::FluxRealistic => {
            return make_flux_plan();
        }
        ReconstructMode::Quality => {
            let dims = even_capped_dims(rw, rh, max_in_long);
            return make_plan(RECONSTRUCT_QUALITY_MODEL, dims, ms_quality);
        }
        ReconstructMode::Fast => {
            let dims = even_capped_dims(rw, rh, max_in_long);
            return make_plan(RECONSTRUCT_FAST_MODEL, dims, ms_fast);
        }
        ReconstructMode::Auto => {
            if flux_installed {
                return make_flux_plan();
            }
        }
    }

    // 1. Native ROI / frame with Quality DAT2 if within budget (and <= 2048 long side).
    let native_capped = even_capped_dims(rw, rh, max_in_long);
    let (_, est_quality_native) =
        estimate_secs(native_capped[0], native_capped[1], RECONSTRUCT_QUALITY_MODEL, ms_quality);
    if est_quality_native <= budget && native_capped == [rw, rh] {
        return make_plan(RECONSTRUCT_QUALITY_MODEL, [rw, rh], ms_quality);
    }

    // 2. Mild pre-downscale (>= 0.75x linear) with Quality DAT2 if it brings cost into budget.
    for scale in [0.85_f32, 0.75_f32] {
        let sw = (((native_capped[0] as f32 * scale) / 2.0).round() as u32 * 2).max(2);
        let sh = (((native_capped[1] as f32 * scale) / 2.0).round() as u32 * 2).max(2);
        let (_, est) = estimate_secs(sw, sh, RECONSTRUCT_QUALITY_MODEL, ms_quality);
        if est <= budget {
            return make_plan(RECONSTRUCT_QUALITY_MODEL, [sw, sh], ms_quality);
        }
    }

    // 3. Native (up to 2048 long side) with Fast RealPLKSR — preserves full input pixels.
    let (_, est_fast_native) = estimate_secs(
        native_capped[0],
        native_capped[1],
        RECONSTRUCT_FAST_MODEL,
        ms_fast,
    );
    if est_fast_native <= budget {
        return make_plan(RECONSTRUCT_FAST_MODEL, native_capped, ms_fast);
    }

    // 4. Downscaled RealPLKSR to hit budget even on slow hardware.
    let mut scale = 0.85_f32;
    while scale >= 0.45 {
        let sw = (((native_capped[0] as f32 * scale) / 2.0).round() as u32 * 2).max(2);
        let sh = (((native_capped[1] as f32 * scale) / 2.0).round() as u32 * 2).max(2);
        let (_, est) = estimate_secs(sw, sh, RECONSTRUCT_FAST_MODEL, ms_fast);
        if est <= budget {
            return make_plan(RECONSTRUCT_FAST_MODEL, [sw, sh], ms_fast);
        }
        scale -= 0.1;
    }

    make_plan(RECONSTRUCT_FAST_MODEL, native_capped, ms_fast)
}

#[derive(Clone)]
pub struct ReconstructResult {
    pub seq: u64,
    pub frame_seq: u64,
    pub roi: [u32; 4],
    pub model: AiModelId,
    pub scale: u32,
    pub image: Arc<RgbaImage>,
    pub elapsed_secs: f32,
    pub ms_per_tile: f32,
    pub backend: &'static str,
}

#[derive(Clone)]
pub struct ReconstructProgress {
    pub done: usize,
    pub total: usize,
    pub eta_secs: f32,
    pub stage: String,
    pub model: AiModelId,
    pub roi: [u32; 4],
    pub partial: Option<Arc<RgbaImage>>,
}

enum WorkerCommand {
    Prewarm {
        model: AiModelId,
        model_paths: Vec<PathBuf>,
    },
    Run {
        gen: u64,
        frame: VideoFrame,
        plan: ReconstructPlan,
        model_paths: Vec<PathBuf>,
    },
    Release,
    Shutdown,
}

enum WorkerEvent {
    Prewarmed {
        model: AiModelId,
        backend: &'static str,
    },
    Progress {
        gen: u64,
        prog: ReconstructProgress,
    },
    Done {
        gen: u64,
        res: ReconstructResult,
    },
    Failed {
        gen: u64,
        message: String,
    },
}

struct QueueState {
    pending_run: Option<WorkerCommand>,
    pending_prewarm: Option<WorkerCommand>,
    release: bool,
    shutdown: bool,
}

struct Queue {
    state: Mutex<QueueState>,
    cv: Condvar,
}

impl Queue {
    fn new() -> Self {
        Self {
            state: Mutex::new(QueueState {
                pending_run: None,
                pending_prewarm: None,
                release: false,
                shutdown: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn post_run(&self, cmd: WorkerCommand) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !g.shutdown {
            g.pending_prewarm = None;
            g.pending_run = Some(cmd);
            self.cv.notify_one();
        }
    }

    fn post_prewarm(&self, cmd: WorkerCommand) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !g.shutdown && g.pending_run.is_none() {
            g.pending_prewarm = Some(cmd);
            self.cv.notify_one();
        }
    }

    fn post_release(&self) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !g.shutdown {
            g.pending_prewarm = None;
            g.release = true;
            self.cv.notify_one();
        }
    }

    fn close(&self) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.shutdown = true;
        g.pending_run = None;
        g.pending_prewarm = None;
        self.cv.notify_all();
    }

    fn take_timeout(&self, timeout: Duration) -> Option<WorkerCommand> {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if g.shutdown {
                return Some(WorkerCommand::Shutdown);
            }
            if g.release {
                g.release = false;
                return Some(WorkerCommand::Release);
            }
            if let Some(cmd) = g.pending_run.take() {
                return Some(cmd);
            }
            if let Some(cmd) = g.pending_prewarm.take() {
                return Some(cmd);
            }
            let (ng, res) = self
                .cv
                .wait_timeout(g, timeout)
                .unwrap_or_else(|e| e.into_inner());
            g = ng;
            if res.timed_out() && g.pending_run.is_none() && g.pending_prewarm.is_none() && !g.shutdown {
                return None;
            }
        }
    }
}

/// Dedicated manager for paused-frame high-power AI scene reconstruction.
pub struct ReconstructEngine {
    ctx: egui::Context,
    queue: Arc<Queue>,
    generation: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    rx: Receiver<WorkerEvent>,
    worker: Option<JoinHandle<()>>,

    prewarmed_model: Option<AiModelId>,
    prewarm_requested: Option<AiModelId>,
    active_backend: Option<&'static str>,
    progress: Option<ReconstructProgress>,
    active: Option<ReconstructResult>,
    cache: HashMap<(u64, AiModelId), ReconstructResult>,
    cache_order: Vec<(u64, AiModelId)>,
    last_error: Option<String>,
    pending_calibration: Option<(AiModelId, f32)>,
    seq_counter: u64,
}

impl ReconstructEngine {
    pub fn new(ctx: &egui::Context) -> Self {
        let queue = Arc::new(Queue::new());
        let generation = Arc::new(AtomicU64::new(0));
        let busy = Arc::new(AtomicBool::new(false));
        let (tx, rx) = unbounded();

        let q = queue.clone();
        let gen_ref = generation.clone();
        let busy_ref = busy.clone();
        let ui_ctx = ctx.clone();

        let worker = thread::Builder::new()
            .name("fuw-ai-reconstruct".into())
            .spawn(move || worker_loop(q, gen_ref, busy_ref, tx, ui_ctx))
            .ok();

        Self {
            ctx: ctx.clone(),
            queue,
            generation,
            busy,
            rx,
            worker,
            prewarmed_model: None,
            prewarm_requested: None,
            active_backend: None,
            progress: None,
            active: None,
            cache: HashMap::new(),
            cache_order: Vec::new(),
            last_error: None,
            pending_calibration: None,
            seq_counter: 1,
        }
    }

    pub fn poll(&mut self) {
        let active_gen = self.generation.load(Ordering::Relaxed);
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                WorkerEvent::Prewarmed { model, backend } => {
                    self.prewarmed_model = Some(model);
                    self.active_backend = Some(backend);
                }
                WorkerEvent::Progress { gen, prog } => {
                    if gen == active_gen {
                        self.progress = Some(prog);
                    }
                }
                WorkerEvent::Done { gen, mut res } => {
                    if gen == active_gen {
                        self.seq_counter = self.seq_counter.wrapping_add(1).max(1);
                        res.seq = RECONSTRUCT_SEQ_BIT | self.seq_counter;
                        self.prewarmed_model = Some(res.model);
                        self.active_backend = Some(res.backend);
                        self.pending_calibration = Some((res.model, res.ms_per_tile));
                        self.progress = None;
                        self.last_error = None;
                        self.insert_cache(res.clone());
                        self.active = Some(res);
                    }
                }
                WorkerEvent::Failed { gen, message } => {
                    if gen == active_gen {
                        self.progress = None;
                        self.last_error = Some(message);
                    }
                }
            }
        }
    }

    fn insert_cache(&mut self, res: ReconstructResult) {
        let key = (res.frame_seq, res.model);
        self.cache.insert(key, res);
        self.cache_order.retain(|&id| id != key);
        self.cache_order.push(key);
        while self.cache_order.len() > MAX_CACHED_RESULTS {
            let old = self.cache_order.remove(0);
            self.cache.remove(&old);
        }
    }

    /// Consumes latest measured `ms_per_tile` calibration for persisting into `AppSettings`.
    pub fn take_calibration(&mut self) -> Option<(AiModelId, f32)> {
        self.pending_calibration.take()
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.last_error.take()
    }

    /// Quietly warms the selected DirectML model session when paused (skips heavy FLUX worker).
    pub fn maybe_prewarm(&mut self, model: AiModelId) {
        if model == AiModelId::FluxImg2Img {
            return;
        }
        if self.busy.load(Ordering::Relaxed)
            || self.prewarmed_model == Some(model)
            || self.prewarm_requested == Some(model)
        {
            return;
        }
        if !is_model_installed(model) {
            return;
        }
        let Some(paths) = model_component_paths(model) else {
            return;
        };
        self.prewarm_requested = Some(model);
        self.queue.post_prewarm(WorkerCommand::Prewarm {
            model,
            model_paths: paths,
        });
    }

    pub fn start(&mut self, frame: VideoFrame, plan: ReconstructPlan) -> Result<(), String> {
        if !is_model_installed(plan.model) {
            return Err("Model not downloaded".into());
        }
        let paths = if plan.model == AiModelId::FluxImg2Img {
            Vec::new()
        } else {
            model_component_paths(plan.model)
                .ok_or_else(|| "Models directory unavailable".to_string())?
        };
        let gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.last_error = None;
        self.progress = None;
        self.busy.store(true, Ordering::SeqCst);
        self.queue.post_run(WorkerCommand::Run {
            gen,
            frame,
            plan,
            model_paths: paths,
        });
        Ok(())
    }

    pub fn cancel(&mut self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.busy.store(false, Ordering::SeqCst);
        self.progress = None;
    }

    pub fn release_memory(&mut self) {
        self.cancel();
        self.prewarmed_model = None;
        self.prewarm_requested = None;
        self.queue.post_release();
    }

    pub fn clear_active(&mut self) {
        self.active = None;
        self.progress = None;
    }

    pub fn clear_all(&mut self) {
        self.cancel();
        self.active = None;
        self.cache.clear();
        self.cache_order.clear();
        self.last_error = None;
        self.prewarm_requested = None;
    }

    pub fn restore_for_frame(&mut self, frame_seq: u64) -> Option<&ReconstructResult> {
        if self
            .active
            .as_ref()
            .is_some_and(|r| r.frame_seq == frame_seq)
        {
            return self.active.as_ref();
        }
        if let Some(key) = self
            .cache_order
            .iter()
            .rev()
            .find(|&&(s, _)| s == frame_seq)
            .copied()
        {
            if let Some(res) = self.cache.get(&key).cloned() {
                self.active = Some(res);
                return self.active.as_ref();
            }
        }
        None
    }

    pub fn restore_for_frame_model(
        &mut self,
        frame_seq: u64,
        model: AiModelId,
    ) -> Option<&ReconstructResult> {
        if let Some(res) = self.cache.get(&(frame_seq, model)).cloned() {
            self.active = Some(res);
            self.active.as_ref()
        } else {
            None
        }
    }

    pub fn has_cached(&self, frame_seq: u64) -> bool {
        self.cache_order.iter().any(|&(s, _)| s == frame_seq)
    }

    pub fn active(&self) -> Option<&ReconstructResult> {
        self.active.as_ref()
    }

    pub fn progress(&self) -> Option<&ReconstructProgress> {
        self.progress.as_ref()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }

    pub fn active_backend(&self) -> Option<&'static str> {
        self.active_backend
    }

    pub fn prewarmed_model(&self) -> Option<AiModelId> {
        self.prewarmed_model
    }

    pub fn shutdown(&mut self) {
        self.cancel();
        self.queue.close();
        self.ctx.request_repaint();
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ReconstructEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct CachedTiledSession {
    model: AiModelId,
    paths: Vec<PathBuf>,
    tile_in: u32,
    session: Session,
    backend: &'static str,
}

enum CachedBackend {
    Tiled(CachedTiledSession),
    Flux(FluxSession),
}

impl CachedBackend {
    fn matches(&mut self, model: AiModelId, paths: &[PathBuf], tile_in: Option<u32>) -> bool {
        match self {
            CachedBackend::Flux(sess) => {
                model == AiModelId::FluxImg2Img && sess.is_alive()
            }
            CachedBackend::Tiled(cs) => {
                cs.model == model
                    && cs.paths.as_slice() == paths
                    && tile_in.is_none_or(|t| cs.tile_in == t)
            }
        }
    }

    fn backend(&self) -> &'static str {
        match self {
            CachedBackend::Flux(_) => "CUDA FLUX.1-dev",
            CachedBackend::Tiled(cs) => cs.backend,
        }
    }
}

fn load_tuned_session(
    model: AiModelId,
    paths: &[PathBuf],
    cancel_check: &dyn Fn() -> bool,
) -> Result<Option<CachedBackend>, String> {
    if model == AiModelId::FluxImg2Img {
        let Some(sess) = FluxSession::spawn(cancel_check)? else {
            return Ok(None);
        };
        return Ok(Some(CachedBackend::Flux(sess)));
    }
    let Some(primary) = paths.first() else {
        return Err("Missing ONNX model path".into());
    };
    let spec = model_spec(model);
    let mut opts = SessionOpts::default();
    if let Some([b, h, w]) = spec.dim_symbols {
        opts.dim_overrides = vec![
            (b.to_string(), 1),
            (h.to_string(), spec.tile_in as i64),
            (w.to_string(), spec.tile_in as i64),
        ];
    }
    let (session, backend) = load_session_with_opts(primary, &opts)?;
    Ok(Some(CachedBackend::Tiled(CachedTiledSession {
        model,
        paths: paths.to_vec(),
        tile_in: spec.tile_in,
        session,
        backend,
    })))
}

fn worker_loop(
    queue: Arc<Queue>,
    generation: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    tx: Sender<WorkerEvent>,
    ctx: egui::Context,
) {
    let mut cached: Option<CachedBackend> = None;
    let idle_timeout = Duration::from_secs(IDLE_RELEASE_SECS);

    loop {
        let Some(cmd) = queue.take_timeout(idle_timeout) else {
            cached = None;
            continue;
        };

        match cmd {
            WorkerCommand::Shutdown => break,
            WorkerCommand::Release => {
                cached = None;
            }
            WorkerCommand::Prewarm { model, model_paths } => {
                let need_reload = cached
                    .as_mut()
                    .map(|c| !c.matches(model, &model_paths, None))
                    .unwrap_or(true);
                if need_reload {
                    // Drop any prior DirectML session BEFORE allocating the next model's VRAM.
                    cached = None;
                    if let Ok(Some(mut cb)) = load_tuned_session(model, &model_paths, &|| false) {
                        match &mut cb {
                            CachedBackend::Flux(_) => {}
                            CachedBackend::Tiled(cs) => {
                                let spec = model_spec(model);
                                let dummy = RgbaImage::new(spec.tile_in, spec.tile_in);
                                let _ = ai_tiling::run_tiled_inference(
                                    &mut cs.session,
                                    &dummy,
                                    [0, 0, spec.tile_in, spec.tile_in],
                                    spec.tile_in,
                                    spec.tile_pad,
                                    &|| false,
                                    None,
                                );
                            }
                        }
                        let backend = cb.backend();
                        cached = Some(cb);
                        let _ = tx.send(WorkerEvent::Prewarmed { model, backend });
                        ctx.request_repaint();
                    }
                }
            }
            WorkerCommand::Run {
                gen,
                frame,
                plan,
                model_paths,
            } => {
                let cancel_check = || generation.load(Ordering::Relaxed) != gen;
                if cancel_check() {
                    continue;
                }

                let Some(full_rgba) = video_frame_to_rgba(&frame) else {
                    let _ = tx.send(WorkerEvent::Failed {
                        gen,
                        message: "Failed to convert video frame to RGBA".into(),
                    });
                    if !cancel_check() {
                        busy.store(false, Ordering::Relaxed);
                    }
                    ctx.request_repaint();
                    continue;
                };

                let [rx, ry, rw, rh] = plan.roi;
                let mut src_roi = image::imageops::crop_imm(&full_rgba, rx, ry, rw, rh).to_image();

                if cancel_check() {
                    continue;
                }

                let t_start = Instant::now();

                // Pre-clean severely low-resolution ROIs before handing to FLUX.1-dev.
                // Release any temporary RealPLKSR DirectML session before loading FLUX VRAM.
                if plan.model == AiModelId::FluxImg2Img {
                    if rw.min(rh) < 480 && is_model_installed(RECONSTRUCT_FAST_MODEL) {
                        if let Some(plksr_path) =
                            model_component_paths(RECONSTRUCT_FAST_MODEL).and_then(|mut p| p.drain(..).next())
                        {
                            // Free any currently cached DirectML/FLUX session first if not RealPLKSR.
                            if !cached
                                .as_mut()
                                .is_some_and(|c| c.matches(RECONSTRUCT_FAST_MODEL, std::slice::from_ref(&plksr_path), None))
                            {
                                cached = None;
                            }
                            if let Ok(Some(CachedBackend::Tiled(mut plksr))) =
                                load_tuned_session(RECONSTRUCT_FAST_MODEL, &[plksr_path], &cancel_check)
                            {
                                let spec = model_spec(RECONSTRUCT_FAST_MODEL);
                                if let Ok(Some((clean, _))) = ai_tiling::run_tiled_inference(
                                    &mut plksr.session,
                                    &src_roi,
                                    [0, 0, src_roi.width(), src_roi.height()],
                                    spec.tile_in,
                                    spec.tile_pad,
                                    &cancel_check,
                                    None,
                                ) {
                                    src_roi = clean;
                                }
                                drop(plksr);
                            }
                        }
                    } else if rw.min(rh) < 720 {
                        src_roi = flux_engine::bilateral_deblock_lowres(&src_roi, 2, 1.5, 22.0);
                    }
                    if cancel_check() {
                        continue;
                    }
                }

                let need_reload = cached
                    .as_mut()
                    .map(|c| !c.matches(plan.model, &model_paths, Some(plan.tile_in)))
                    .unwrap_or(true);
                if need_reload {
                    cached = None;
                    match load_tuned_session(plan.model, &model_paths, &cancel_check) {
                        Ok(Some(cb)) => cached = Some(cb),
                        Ok(None) => continue,
                        Err(e) => {
                            let _ = tx.send(WorkerEvent::Failed { gen, message: e });
                            if !cancel_check() {
                                busy.store(false, Ordering::Relaxed);
                            }
                            ctx.request_repaint();
                            continue;
                        }
                    }
                }

                let tile_t0 = Instant::now();
                let mut on_tile = |done: usize, total: usize, partial: &RgbaImage| {
                    let elapsed = tile_t0.elapsed().as_secs_f32();
                    let per_tile = elapsed / done.max(1) as f32;
                    let eta = per_tile * total.saturating_sub(done) as f32;
                    let _ = tx.send(WorkerEvent::Progress {
                        gen,
                        prog: ReconstructProgress {
                            done,
                            total,
                            eta_secs: eta,
                            stage: plan.tier_tag().to_string(),
                            model: plan.model,
                            roi: plan.roi,
                            partial: Some(Arc::new(partial.clone())),
                        },
                    });
                    ctx.request_repaint();
                };

                match cached.as_mut() {
                    Some(CachedBackend::Flux(sess)) => {
                        let flux_t0 = Instant::now();
                        let mut on_flux_prog =
                            |done: usize, total: usize, stage: &str, partial: Option<RgbaImage>| {
                                let elapsed = flux_t0.elapsed().as_secs_f32();
                                let eta = if done > 0 {
                                    (elapsed / done as f32) * total.saturating_sub(done) as f32
                                } else {
                                    plan.est_secs
                                };
                                let _ = tx.send(WorkerEvent::Progress {
                                    gen,
                                    prog: ReconstructProgress {
                                        done,
                                        total,
                                        eta_secs: eta,
                                        stage: stage.to_string(),
                                        model: plan.model,
                                        roi: plan.roi,
                                        partial: partial.map(Arc::new),
                                    },
                                });
                                ctx.request_repaint();
                            };
                        match sess.run(
                            &src_roi,
                            plan.flux_strength,
                            plan.flux_4k_refine,
                            &cancel_check,
                            Some(&mut on_flux_prog),
                        ) {
                            Ok(Some((out_img, _flux_secs))) => {
                                if !cancel_check() {
                                    let elapsed_secs = t_start.elapsed().as_secs_f32();
                                    let scale = (out_img.width() as f32 / rw.max(1) as f32)
                                        .round()
                                        .max(1.0) as u32;
                                    let _ = tx.send(WorkerEvent::Done {
                                        gen,
                                        res: ReconstructResult {
                                            seq: 0,
                                            frame_seq: frame.seq,
                                            roi: plan.roi,
                                            model: plan.model,
                                            scale,
                                            image: Arc::new(out_img),
                                            elapsed_secs,
                                            ms_per_tile: 0.0,
                                            backend: "CUDA FLUX.1-dev",
                                        },
                                    });
                                }
                            }
                            Ok(None) => {}
                            Err(e) => {
                                cached = None;
                                let _ = tx.send(WorkerEvent::Failed { gen, message: e });
                            }
                        }
                    }
                    Some(CachedBackend::Tiled(cs)) => {
                        let src_img = if plan.pre_scale_dims != [rw, rh] {
                            image::imageops::resize(
                                &src_roi,
                                plan.pre_scale_dims[0],
                                plan.pre_scale_dims[1],
                                FilterType::CatmullRom,
                            )
                        } else {
                            src_roi
                        };
                        let crop = [0, 0, src_img.width(), src_img.height()];
                        match ai_tiling::run_tiled_inference(
                            &mut cs.session,
                            &src_img,
                            crop,
                            plan.tile_in,
                            plan.tile_pad,
                            &cancel_check,
                            Some(&mut on_tile),
                        ) {
                            Ok(Some((out_img, stats))) => {
                                if !cancel_check() {
                                    let elapsed_secs = t_start.elapsed().as_secs_f32();
                                    let ms_per_tile = if stats.tile_count > 1 {
                                        stats.mean_steady_ms
                                    } else {
                                        stats.first_tile_ms
                                    };
                                    let _ = tx.send(WorkerEvent::Done {
                                        gen,
                                        res: ReconstructResult {
                                            seq: 0,
                                            frame_seq: frame.seq,
                                            roi: plan.roi,
                                            model: plan.model,
                                            scale: stats.scale,
                                            image: Arc::new(out_img),
                                            elapsed_secs,
                                            ms_per_tile,
                                            backend: cs.backend,
                                        },
                                    });
                                }
                            }
                            Ok(None) => {}
                            Err(e) => {
                                let _ = tx.send(WorkerEvent::Failed { gen, message: e });
                            }
                        }
                    }
                    None => {}
                }

                if !cancel_check() {
                    busy.store(false, Ordering::Relaxed);
                }
                ctx.request_repaint();
            }
        }
    }
}

/// Encodes `img` as fast PNG on a background thread and sends outcome to `done_tx`.
pub fn save_reconstruct_png_async(
    img: Arc<RgbaImage>,
    path: PathBuf,
    done_tx: Sender<Result<PathBuf, String>>,
    ctx: egui::Context,
) {
    let _ = thread::Builder::new()
        .name("fuw-png-save".into())
        .spawn(move || {
            let res = (|| -> Result<PathBuf, String> {
                let f = File::create(&path).map_err(|e| e.to_string())?;
                let writer = BufWriter::new(f);
                let encoder = PngEncoder::new_with_quality(
                    writer,
                    CompressionType::Fast,
                    PngFilter::Sub,
                );
                encoder
                    .write_image(img.as_raw(), img.width(), img.height(), ColorType::Rgba8.into())
                    .map_err(|e| e.to_string())?;
                Ok(path)
            })();
            let _ = done_tx.send(res);
            ctx.request_repaint();
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_governor_respects_budget_across_resolutions() {
        let s = AppSettings {
            reconstruct_mode: ReconstructMode::Auto,
            reconstruct_budget_secs: 4.0,
            ..Default::default()
        };

        // When FLUX.1-dev is not installed yet, Auto falls back to UltraSharpV2 / RealPLKSR by resolution & budget.
        let p480_roi = plan_reconstruction(854, 480, Some([0, 0, 480, 270]), &s, false);
        assert_eq!(p480_roi.model, RECONSTRUCT_QUALITY_MODEL);
        assert_eq!(p480_roi.pre_scale_dims, [480, 270]);

        let p1080 = plan_reconstruction(1920, 1080, None, &s, false);
        assert_eq!(p1080.model, RECONSTRUCT_FAST_MODEL);
        assert_eq!(p1080.pre_scale_dims, [1920, 1080]);

        let proi = plan_reconstruction(1920, 1080, Some([400, 200, 640, 480]), &s, false);
        assert_eq!(proi.model, RECONSTRUCT_QUALITY_MODEL);
        assert_eq!(proi.pre_scale_dims, [640, 480]);

        let p4k = plan_reconstruction(3840, 2160, None, &s, false);
        assert_eq!(p4k.model, RECONSTRUCT_FAST_MODEL);
        assert!(p4k.pre_scale_dims[0].max(p4k.pre_scale_dims[1]) <= 2048);

        // When FLUX.1-dev is installed, Auto chooses FLUX.1 Img2Img at 4K resolution.
        let p_diff_roi = plan_reconstruction(854, 480, Some([0, 0, 128, 192]), &s, true);
        assert_eq!(p_diff_roi.model, RECONSTRUCT_DIFFUSION_MODEL);
        assert_eq!(p_diff_roi.pre_scale_dims, [2048, 3072]);
        assert!(p_diff_roi.flux_4k_refine);

        let p_diff_1080 = plan_reconstruction(1920, 1080, None, &s, true);
        assert_eq!(p_diff_1080.model, RECONSTRUCT_DIFFUSION_MODEL);
        assert_eq!(p_diff_1080.pre_scale_dims, [3072, 1728]);
    }
}
