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
use std::path::{Path, PathBuf};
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
    is_model_installed_at, load_session_with_opts, model_path, model_spec, SessionOpts,
};
use crate::settings::{AiModelId, AppSettings, ReconstructMode};
use crate::video_ai::video_frame_to_rgba;
use crate::video_player::VideoFrame;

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
}

impl ReconstructPlan {
    pub fn tier_tag(&self) -> &'static str {
        match self.model {
            AiModelId::UltraSharpV2_4x => "Quality (UltraSharp V2 · DAT2)",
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

/// Plans model selection, ROI, optional mild downscale, and tile estimate for a paused frame.
pub fn plan_reconstruction(
    frame_w: u32,
    frame_h: u32,
    zoomed_roi: Option<[u32; 4]>,
    settings: &AppSettings,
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
        }
    };

    match settings.reconstruct_mode {
        ReconstructMode::Quality => {
            let dims = even_capped_dims(rw, rh, max_in_long);
            return make_plan(RECONSTRUCT_QUALITY_MODEL, dims, ms_quality);
        }
        ReconstructMode::Fast => {
            let dims = even_capped_dims(rw, rh, max_in_long);
            return make_plan(RECONSTRUCT_FAST_MODEL, dims, ms_fast);
        }
        ReconstructMode::Auto => {}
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
    pub model: AiModelId,
    pub roi: [u32; 4],
    pub partial: Arc<RgbaImage>,
}

enum WorkerCommand {
    Prewarm {
        model: AiModelId,
        model_path: PathBuf,
    },
    Run {
        gen: u64,
        frame: VideoFrame,
        plan: ReconstructPlan,
        model_path: PathBuf,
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
    cache: HashMap<u64, ReconstructResult>,
    cache_order: Vec<u64>,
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
        let fseq = res.frame_seq;
        self.cache.insert(fseq, res);
        self.cache_order.retain(|&id| id != fseq);
        self.cache_order.push(fseq);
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

    /// Quietly warms the selected model session when paused (only if installed on disk).
    pub fn maybe_prewarm(&mut self, model: AiModelId) {
        if self.busy.load(Ordering::Relaxed)
            || self.prewarmed_model == Some(model)
            || self.prewarm_requested == Some(model)
        {
            return;
        }
        let Some(path) = model_path(model) else {
            return;
        };
        if !is_model_installed_at(&path) {
            return;
        }
        self.prewarm_requested = Some(model);
        self.queue.post_prewarm(WorkerCommand::Prewarm {
            model,
            model_path: path,
        });
    }

    pub fn start(&mut self, frame: VideoFrame, plan: ReconstructPlan) -> Result<(), String> {
        let Some(path) = model_path(plan.model) else {
            return Err("Models directory unavailable".into());
        };
        if !is_model_installed_at(&path) {
            return Err("Model not downloaded".into());
        }
        let gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.last_error = None;
        self.progress = None;
        self.busy.store(true, Ordering::SeqCst);
        self.queue.post_run(WorkerCommand::Run {
            gen,
            frame,
            plan,
            model_path: path,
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
        if let Some(res) = self.cache.get(&frame_seq).cloned() {
            self.active = Some(res);
            self.active.as_ref()
        } else {
            None
        }
    }

    pub fn has_cached(&self, frame_seq: u64) -> bool {
        self.cache.contains_key(&frame_seq)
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

struct CachedSession {
    model: AiModelId,
    path: PathBuf,
    tile_in: u32,
    session: Session,
    backend: &'static str,
}

fn load_tuned_session(model: AiModelId, model_path: &Path) -> Result<CachedSession, String> {
    let spec = model_spec(model);
    let mut opts = SessionOpts::default();
    if let Some([b, h, w]) = spec.dim_symbols {
        opts.dim_overrides = vec![
            (b.to_string(), 1),
            (h.to_string(), spec.tile_in as i64),
            (w.to_string(), spec.tile_in as i64),
        ];
    }
    let (session, backend) = load_session_with_opts(model_path, &opts)?;
    Ok(CachedSession {
        model,
        path: model_path.to_path_buf(),
        tile_in: spec.tile_in,
        session,
        backend,
    })
}

fn worker_loop(
    queue: Arc<Queue>,
    generation: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    tx: Sender<WorkerEvent>,
    ctx: egui::Context,
) {
    let mut cached: Option<CachedSession> = None;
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
            WorkerCommand::Prewarm { model, model_path } => {
                let need_reload = cached
                    .as_ref()
                    .map(|c| c.model != model || c.path != model_path)
                    .unwrap_or(true);
                if need_reload {
                    cached = None;
                    if let Ok(mut cs) = load_tuned_session(model, &model_path) {
                        // One tiny dummy pass to compile DirectML fused kernels ahead of click.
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
                        let backend = cs.backend;
                        cached = Some(cs);
                        let _ = tx.send(WorkerEvent::Prewarmed { model, backend });
                        ctx.request_repaint();
                    }
                }
            }
            WorkerCommand::Run {
                gen,
                frame,
                plan,
                model_path,
            } => {
                let cancel_check = || generation.load(Ordering::Relaxed) != gen;
                if cancel_check() {
                    continue;
                }

                let need_reload = cached
                    .as_ref()
                    .map(|c| {
                        c.model != plan.model
                            || c.path != model_path
                            || c.tile_in != plan.tile_in
                    })
                    .unwrap_or(true);
                if need_reload {
                    cached = None;
                    match load_tuned_session(plan.model, &model_path) {
                        Ok(cs) => cached = Some(cs),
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

                let t_start = Instant::now();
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
                let mut src_img = image::imageops::crop_imm(&full_rgba, rx, ry, rw, rh).to_image();
                if plan.pre_scale_dims != [rw, rh] {
                    src_img = image::imageops::resize(
                        &src_img,
                        plan.pre_scale_dims[0],
                        plan.pre_scale_dims[1],
                        FilterType::CatmullRom,
                    );
                }

                if cancel_check() {
                    continue;
                }

                if let Some(cs) = cached.as_mut() {
                    let crop = [0, 0, src_img.width(), src_img.height()];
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
                                model: plan.model,
                                roi: plan.roi,
                                partial: Arc::new(partial.clone()),
                            },
                        });
                        ctx.request_repaint();
                    };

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

        let p480_roi = plan_reconstruction(854, 480, Some([0, 0, 480, 270]), &s);
        assert_eq!(p480_roi.model, RECONSTRUCT_QUALITY_MODEL);
        assert_eq!(p480_roi.pre_scale_dims, [480, 270]);

        // 1080p full frame exceeds 4s with Quality DAT2 priors (390 ms/tile @ 256²), so Auto switches cleanly to Fast RealPLKSR (252 ms/tile @ 512²).
        let p1080 = plan_reconstruction(1920, 1080, None, &s);
        assert_eq!(p1080.model, RECONSTRUCT_FAST_MODEL);
        assert_eq!(p1080.pre_scale_dims, [1920, 1080]);

        // Zoomed ROI into 1080p uses Quality DAT2 at native crop!
        let proi = plan_reconstruction(1920, 1080, Some([400, 200, 640, 480]), &s);
        assert_eq!(proi.model, RECONSTRUCT_QUALITY_MODEL);
        assert_eq!(proi.pre_scale_dims, [640, 480]);

        // 4K full frame caps long side <= 2048 px so 4x output stays <= 8192 px.
        let p4k = plan_reconstruction(3840, 2160, None, &s);
        assert_eq!(p4k.model, RECONSTRUCT_FAST_MODEL);
        assert!(p4k.pre_scale_dims[0].max(p4k.pre_scale_dims[1]) <= 2048);
    }
}
