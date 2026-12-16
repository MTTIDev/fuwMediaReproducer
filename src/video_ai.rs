//! Real-time local ONNX video restoration & super-resolution worker.
//!
//! Runs single-dispatch GPU (`DirectML`, CPU fallback) inference over incoming
//! decoded video frames from a single-slot latest-frame mailbox so audio and
//! video clocks never stall.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Instant;

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui;
use image::RgbaImage;
use ort::session::Session;
use ort::value::TensorRef;

use crate::ai_upscaler::{load_session, reflect_index};
use crate::mailbox::LatestSlot;
use crate::settings::AiModelId;
use crate::video_player::{ColorMatrix, ColorRange, FrameFormat, VideoFrame};

/// Orientation-independent resolution caps for comfortable real-time AI inference.
pub fn can_run_realtime(w: u32, h: u32, scale: u32) -> bool {
    if w == 0 || h == 0 {
        return false;
    }
    let long = w.max(h);
    let short = w.min(h);
    match scale {
        0 => false,
        1 => long <= 1920 && short <= 1080,
        2 => long <= 1280 && short <= 720,
        _ => long <= 640 && short <= 480,
    }
}

#[inline]
fn matrix_coeffs(matrix: ColorMatrix) -> (f32, f32, f32, f32) {
    let (kr, kb) = match matrix {
        ColorMatrix::Bt601 => (0.2990_f32, 0.1140_f32),
        ColorMatrix::Bt709 => (0.2126_f32, 0.0722_f32),
        ColorMatrix::Bt2020 => (0.2627_f32, 0.0593_f32),
    };
    let kg = 1.0 - kr - kb;
    let r_cr = 2.0 * (1.0 - kr);
    let b_cb = 2.0 * (1.0 - kb);
    let g_cb = 2.0 * kb * (1.0 - kb) / kg;
    let g_cr = 2.0 * kr * (1.0 - kr) / kg;
    (r_cr, b_cb, g_cb, g_cr)
}

#[inline]
fn yuv_to_rgb_unit(
    y_u8: u8,
    u_u8: u8,
    v_u8: u8,
    full_range: bool,
    coeffs: (f32, f32, f32, f32),
) -> [f32; 3] {
    let y_raw = y_u8 as f32 / 255.0;
    let u_raw = u_u8 as f32 / 255.0;
    let v_raw = v_u8 as f32 / 255.0;

    let (y, cb, cr) = if full_range {
        (y_raw, u_raw - 128.0 / 255.0, v_raw - 128.0 / 255.0)
    } else {
        (
            (y_raw - 16.0 / 255.0) * (255.0 / 219.0),
            (u_raw - 128.0 / 255.0) * (255.0 / 224.0),
            (v_raw - 128.0 / 255.0) * (255.0 / 224.0),
        )
    };
    let (r_cr, b_cb, g_cb, g_cr) = coeffs;
    [
        (y + r_cr * cr).clamp(0.0, 1.0),
        (y - g_cb * cb - g_cr * cr).clamp(0.0, 1.0),
        (y + b_cb * cb).clamp(0.0, 1.0),
    ]
}

#[inline]
fn sample_chroma_bilinear(plane: &[u8], cw: usize, ch: usize, cx_f: f32, cy_f: f32) -> u8 {
    let max_x = cw - 1;
    let max_y = ch - 1;
    let cx = cx_f.clamp(0.0, max_x as f32);
    let cy = cy_f.clamp(0.0, max_y as f32);
    let x0 = cx.floor() as usize;
    let y0 = cy.floor() as usize;
    let x1 = (x0 + 1).min(max_x);
    let y1 = (y0 + 1).min(max_y);
    let fx = cx - x0 as f32;
    let fy = cy - y0 as f32;

    let r0 = y0 * cw;
    let r1 = y1 * cw;
    let p00 = plane[r0 + x0] as f32;
    let p10 = plane[r0 + x1] as f32;
    let p01 = plane[r1 + x0] as f32;
    let p11 = plane[r1 + x1] as f32;
    let top = p00 + (p10 - p00) * fx;
    let bot = p01 + (p11 - p01) * fx;
    (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8
}

#[inline]
fn fill_row_rgb(
    frame: &VideoFrame,
    y: u32,
    full_range: bool,
    coeffs: (f32, f32, f32, f32),
    mut write_px: impl FnMut(u32, [f32; 3]),
) {
    let w = frame.width;
    let wu = w as usize;
    match frame.format {
        FrameFormat::Rgba => {
            let row = y as usize * wu * 4;
            for x in 0..w {
                let i = row + x as usize * 4;
                write_px(
                    x,
                    [
                        frame.data[i] as f32 / 255.0,
                        frame.data[i + 1] as f32 / 255.0,
                        frame.data[i + 2] as f32 / 255.0,
                    ],
                );
            }
        }
        FrameFormat::Yuv444p => {
            let plane = wu * frame.height as usize;
            let y_p = &frame.data[..plane];
            let u_p = &frame.data[plane..plane * 2];
            let v_p = &frame.data[plane * 2..plane * 3];
            let row = y as usize * wu;
            for x in 0..w {
                let i = row + x as usize;
                write_px(
                    x,
                    yuv_to_rgb_unit(y_p[i], u_p[i], v_p[i], full_range, coeffs),
                );
            }
        }
        FrameFormat::Yuv420p => {
            let cwu = (w / 2).max(1) as usize;
            let chu = (frame.height / 2).max(1) as usize;
            let y_len = wu * frame.height as usize;
            let c_len = cwu * chu;
            let y_p = &frame.data[..y_len];
            let u_p = &frame.data[y_len..y_len + c_len];
            let v_p = &frame.data[y_len + c_len..y_len + c_len * 2];
            let y_row = y as usize * wu;
            // MPEG-2 / H.264 / H.265 left-cosited 4:2:0 chroma siting (matches GPU shader).
            let cy_f = (y as f32 + 0.5) * 0.5 - 0.5;
            for x in 0..w {
                let cx_f = (x as f32) * 0.5;
                let u = sample_chroma_bilinear(u_p, cwu, chu, cx_f, cy_f);
                let v = sample_chroma_bilinear(v_p, cwu, chu, cx_f, cy_f);
                write_px(
                    x,
                    yuv_to_rgb_unit(y_p[y_row + x as usize], u, v, full_range, coeffs),
                );
            }
        }
    }
}

fn validate_frame_buffer(frame: &VideoFrame) -> Result<(), String> {
    if frame.width == 0 || frame.height == 0 {
        return Err("empty video frame".into());
    }
    let expected = frame.format.byte_len(frame.width, frame.height);
    if frame.data.len() != expected {
        return Err(format!(
            "unexpected frame buffer length: {} != {expected}",
            frame.data.len()
        ));
    }
    Ok(())
}

/// Converts a decoded `VideoFrame` into an RGBA8 image using bilinear chroma
/// upsampling and scoped multi-core row stripes on HD/4K frames.
pub fn video_frame_to_rgba(frame: &VideoFrame) -> Option<RgbaImage> {
    validate_frame_buffer(frame).ok()?;
    let w = frame.width;
    let h = frame.height;
    if frame.format == FrameFormat::Rgba {
        return RgbaImage::from_raw(w, h, frame.data.as_ref().clone());
    }
    let full_range = frame.range == ColorRange::Full;
    let coeffs = matrix_coeffs(frame.matrix);
    let row_bytes = (w as usize) * 4;
    let mut raw = vec![255u8; row_bytes * (h as usize)];

    let workers = if h >= 256 {
        thread::available_parallelism()
            .map(|n| n.get().clamp(2, 8))
            .unwrap_or(4)
    } else {
        1
    };

    if workers <= 1 {
        for y in 0..h {
            let dst_row = &mut raw[y as usize * row_bytes..(y as usize + 1) * row_bytes];
            fill_row_rgb(frame, y, full_range, coeffs, |x, rgb| {
                let d = x as usize * 4;
                dst_row[d] = (rgb[0] * 255.0).round() as u8;
                dst_row[d + 1] = (rgb[1] * 255.0).round() as u8;
                dst_row[d + 2] = (rgb[2] * 255.0).round() as u8;
            });
        }
    } else {
        let rows_per_band = (h as usize).div_ceil(workers);
        let chunk_bytes = rows_per_band * row_bytes;
        thread::scope(|s| {
            for (band_idx, band) in raw.chunks_mut(chunk_bytes).enumerate() {
                let y_start = (band_idx * rows_per_band) as u32;
                let band_rows = (band.len() / row_bytes) as u32;
                s.spawn(move || {
                    for dy in 0..band_rows {
                        let y = y_start + dy;
                        let dst_row = &mut band[dy as usize * row_bytes..(dy as usize + 1) * row_bytes];
                        fill_row_rgb(frame, y, full_range, coeffs, |x, rgb| {
                            let d = x as usize * 4;
                            dst_row[d] = (rgb[0] * 255.0).round() as u8;
                            dst_row[d + 1] = (rgb[1] * 255.0).round() as u8;
                            dst_row[d + 2] = (rgb[2] * 255.0).round() as u8;
                        });
                    }
                });
            }
        });
    }

    RgbaImage::from_raw(w, h, raw)
}

/// Converts `frame` directly into NCHW `[1, 3, pad_h, pad_w]` FP32 `[0.0..1.0]`
/// where `(pad_w, pad_h)` are rounded up to multiples of 16 via reflect padding.
pub fn video_frame_to_nchw_f32(
    frame: &VideoFrame,
    out_buf: &mut Vec<f32>,
) -> Result<(u32, u32), String> {
    validate_frame_buffer(frame)?;
    let w = frame.width;
    let h = frame.height;
    let pad_w = w.div_ceil(16) * 16;
    let pad_h = h.div_ceil(16) * 16;
    let pwu = pad_w as usize;
    let phu = pad_h as usize;
    let plane = pwu * phu;
    out_buf.resize(plane * 3, 0.0);

    let full_range = frame.range == ColorRange::Full;
    let coeffs = matrix_coeffs(frame.matrix);

    {
        let (r_plane, rest) = out_buf.split_at_mut(plane);
        let (g_plane, b_plane) = rest.split_at_mut(plane);
        for y in 0..h {
            let row_off = y as usize * pwu;
            fill_row_rgb(frame, y, full_range, coeffs, |x, rgb| {
                let idx = row_off + x as usize;
                r_plane[idx] = rgb[0];
                g_plane[idx] = rgb[1];
                b_plane[idx] = rgb[2];
            });
        }
    }

    if pad_w > w {
        for c in 0..3usize {
            let base = c * plane;
            for y in 0..h as usize {
                let row = base + y * pwu;
                for x in w..pad_w {
                    let rx = reflect_index(x as i32, w as i32) as usize;
                    out_buf[row + x as usize] = out_buf[row + rx];
                }
            }
        }
    }

    if pad_h > h {
        for c in 0..3usize {
            let base = c * plane;
            for y in h..pad_h {
                let ry = reflect_index(y as i32, h as i32) as usize;
                let dst_row = base + y as usize * pwu;
                let src_row = base + ry * pwu;
                out_buf.copy_within(src_row..src_row + pwu, dst_row);
            }
        }
    }

    Ok((pad_w, pad_h))
}

/// Runs a single ONNX Runtime pass over one decoded `VideoFrame`.
pub fn upscale_video_frame_with_session(
    session: &mut Session,
    frame: &VideoFrame,
    input_buf: &mut Vec<f32>,
) -> Result<(RgbaImage, u32), String> {
    let (pad_w, pad_h) = video_frame_to_nchw_f32(frame, input_buf)?;
    let tensor = TensorRef::from_array_view((
        [1usize, 3, pad_h as usize, pad_w as usize],
        input_buf.as_slice(),
    ))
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
        return Err(format!("Unexpected ONNX video output shape: {dims:?}"));
    }
    let out_h = dims[2] as u32;
    let out_w = dims[3] as u32;
    let scale = out_h / pad_h;
    if scale == 0 || scale * pad_h != out_h || scale * pad_w != out_w {
        return Err(format!(
            "Unexpected ONNX video output dimensions: {out_w}x{out_h} for {pad_w}x{pad_h}"
        ));
    }

    let dst_w = frame.width * scale;
    let dst_h = frame.height * scale;
    let out_plane = (out_w as usize) * (out_h as usize);
    let out_wu = out_w as usize;
    let mut raw = vec![255u8; (dst_w as usize) * (dst_h as usize) * 4];

    for y in 0..dst_h as usize {
        let src_row = y * out_wu;
        let dst_row = y * (dst_w as usize) * 4;
        for x in 0..dst_w as usize {
            let si = src_row + x;
            let di = dst_row + x * 4;
            raw[di] = (out_data[si].clamp(0.0, 1.0) * 255.0).round() as u8;
            raw[di + 1] = (out_data[out_plane + si].clamp(0.0, 1.0) * 255.0).round() as u8;
            raw[di + 2] = (out_data[2 * out_plane + si].clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }

    let img = RgbaImage::from_raw(dst_w, dst_h, raw)
        .ok_or_else(|| "failed to assemble output RgbaImage".to_string())?;
    Ok((img, scale))
}

/// Synchronously runs ONNX restoration / super-resolution on a `VideoFrame`.
pub fn upscale_video_frame_with_model(
    model_path: &Path,
    frame: &VideoFrame,
) -> Result<(RgbaImage, u32, &'static str, f32), String> {
    let (mut session, backend) = load_session(model_path)?;
    let mut buf = Vec::new();
    let t0 = Instant::now();
    let (img, scale) = upscale_video_frame_with_session(&mut session, frame, &mut buf)?;
    let ms = t0.elapsed().as_secs_f32() * 1000.0;
    Ok((img, scale, backend, ms))
}

#[derive(Clone)]
pub struct VideoAiResult {
    pub seq: u64,
    pub source_seq: u64,
    pub model: AiModelId,
    pub scale: u32,
    pub image: Arc<RgbaImage>,
    pub backend: &'static str,
    pub infer_ms: f32,
}

struct VideoAiJob {
    gen: u64,
    model: AiModelId,
    model_path: PathBuf,
    frame: VideoFrame,
}

type Mailbox = LatestSlot<VideoAiJob>;

enum WorkerEvent {
    Done(VideoAiResult),
    Failed { gen: u64, message: String },
}

/// Asynchronous real-time ONNX frame enhancer backed by a single-slot mailbox.
pub struct VideoAiUpscaler {
    ctx: egui::Context,
    mailbox: Arc<Mailbox>,
    generation: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    event_rx: Receiver<WorkerEvent>,
    worker: Option<JoinHandle<()>>,

    current: Option<VideoAiResult>,
    active_backend: Option<&'static str>,
    last_ms: Option<f32>,
    last_error: Option<String>,
    seq_counter: u64,
}

impl VideoAiUpscaler {
    pub fn new(ctx: &egui::Context) -> Self {
        let mailbox = Arc::new(Mailbox::new());
        let generation = Arc::new(AtomicU64::new(0));
        let busy = Arc::new(AtomicBool::new(false));
        let (tx, rx) = unbounded();

        let mb = mailbox.clone();
        let gen_ref = generation.clone();
        let busy_ref = busy.clone();
        let ui_ctx = ctx.clone();

        let worker = thread::Builder::new()
            .name("fuw-video-ai".into())
            .spawn(move || video_worker_loop(mb, gen_ref, busy_ref, tx, ui_ctx))
            .ok();

        Self {
            ctx: ctx.clone(),
            mailbox,
            generation,
            busy,
            event_rx: rx,
            worker,
            current: None,
            active_backend: None,
            last_ms: None,
            last_error: None,
            seq_counter: 0,
        }
    }

    pub fn poll(&mut self) {
        let active_gen = self.generation.load(Ordering::Relaxed);
        while let Ok(ev) = self.event_rx.try_recv() {
            match ev {
                WorkerEvent::Done(mut res) => {
                    self.seq_counter = self.seq_counter.wrapping_add(1);
                    res.seq = self.seq_counter;
                    self.active_backend = Some(res.backend);
                    self.last_ms = Some(res.infer_ms);
                    self.last_error = None;
                    self.current = Some(res);
                }
                WorkerEvent::Failed { gen, message } => {
                    if gen == active_gen {
                        self.last_error = Some(message);
                    }
                }
            }
        }
    }

    pub fn submit_frame(&mut self, frame: VideoFrame, model: AiModelId, model_path: PathBuf) {
        let gen = self.generation.load(Ordering::Relaxed);
        self.last_error = None;
        self.busy.store(true, Ordering::Relaxed);
        self.mailbox.post(VideoAiJob {
            gen,
            model,
            model_path,
            frame,
        });
    }

    pub fn clear(&mut self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.busy.store(false, Ordering::Relaxed);
        self.current = None;
        self.last_ms = None;
        self.last_error = None;
    }

    pub fn current_result(&self) -> Option<&VideoAiResult> {
        self.current.as_ref()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }

    pub fn active_backend(&self) -> Option<&'static str> {
        self.active_backend
    }

    pub fn last_ms(&self) -> Option<f32> {
        self.last_ms
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn shutdown(&mut self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.mailbox.close();
        self.ctx.request_repaint();
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for VideoAiUpscaler {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct CachedVideoSession {
    model: AiModelId,
    path: PathBuf,
    session: Session,
    backend: &'static str,
}

fn video_worker_loop(
    mailbox: Arc<Mailbox>,
    generation: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    tx: Sender<WorkerEvent>,
    ctx: egui::Context,
) {
    let mut cached: Option<CachedVideoSession> = None;
    let mut input_buf: Vec<f32> = Vec::new();

    while let Some(job) = mailbox.take_blocking() {
        if generation.load(Ordering::Relaxed) != job.gen {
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
                    cached = Some(CachedVideoSession {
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
            let t0 = Instant::now();
            match upscale_video_frame_with_session(&mut cs.session, &job.frame, &mut input_buf) {
                Ok((img, scale)) => {
                    if generation.load(Ordering::Relaxed) == job.gen {
                        let _ = tx.send(WorkerEvent::Done(VideoAiResult {
                            seq: 0,
                            source_seq: job.frame.seq,
                            model: job.model,
                            scale,
                            image: Arc::new(img),
                            backend: cs.backend,
                            infer_ms: t0.elapsed().as_secs_f32() * 1000.0,
                        }));
                    }
                }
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
    fn resolution_caps_handle_landscape_and_portrait() {
        assert!(can_run_realtime(1920, 1080, 1));
        assert!(can_run_realtime(1080, 1920, 1));
        assert!(!can_run_realtime(1920, 1080, 2));

        assert!(can_run_realtime(1280, 720, 2));
        assert!(can_run_realtime(720, 1280, 2));
        assert!(!can_run_realtime(1280, 720, 4));

        assert!(can_run_realtime(640, 480, 4));
        assert!(can_run_realtime(480, 640, 4));
        assert!(!can_run_realtime(0, 480, 2));
    }

    #[test]
    fn yuv_conversion_and_padding() {
        // 6x4 limited-range BT.709 frame: left half black (Y=16), right half white (Y=235), U=V=128.
        let w = 6u32;
        let h = 4u32;
        let cw = 3usize;
        let ch = 2usize;
        let mut data = vec![16u8; (w * h) as usize + cw * ch * 2];
        for y in 0..h as usize {
            for x in 3..w as usize {
                data[y * w as usize + x] = 235;
            }
        }
        for b in &mut data[(w * h) as usize..] {
            *b = 128;
        }
        let frame = VideoFrame {
            seq: 1,
            pts: 0.0,
            width: w,
            height: h,
            format: FrameFormat::Yuv420p,
            matrix: ColorMatrix::Bt709,
            range: ColorRange::Limited,
            data: Arc::new(data),
        };

        let mut buf = Vec::new();
        let (pw, ph) = video_frame_to_nchw_f32(&frame, &mut buf).unwrap();
        assert_eq!((pw, ph), (16, 16));
        assert_eq!(buf.len(), 16 * 16 * 3);
        assert!(buf[0] < 0.02);
        assert!(buf[5] > 0.98);
        // Right reflect padding should pull from white columns near x=5.
        assert!(buf[6] > 0.98);

        let rgba = video_frame_to_rgba(&frame).unwrap();
        assert_eq!((rgba.width(), rgba.height()), (6, 4));
        assert!(rgba.get_pixel(0, 0)[0] < 5);
        assert!(rgba.get_pixel(5, 3)[0] > 250);
    }

    #[test]
    fn yuv420_bilinear_chroma_no_staircase() {
        // 6x4 uniform luma (Y=126), chroma col 0 is U=64/V=128, col 1 is U=192/V=128, col 2 is U=192.
        // Under nearest neighbor, luma x=1 stayed equal to col 0 (staircase); under bilinear
        // left-cosited chroma siting, luma x=1 must blend smoothly between col 0 and col 1.
        let w = 6u32;
        let h = 4u32;
        let y_len = (w * h) as usize;
        let cw = 3usize;
        let ch = 2usize;
        let mut data = vec![126u8; y_len + cw * ch * 2];
        for row in 0..ch {
            data[y_len + row * cw] = 64;
            data[y_len + row * cw + 1] = 192;
            data[y_len + row * cw + 2] = 192;
        }
        for v in &mut data[y_len + cw * ch..] {
            *v = 128;
        }
        let frame = VideoFrame {
            seq: 2,
            pts: 0.0,
            width: w,
            height: h,
            format: FrameFormat::Yuv420p,
            matrix: ColorMatrix::Bt709,
            range: ColorRange::Limited,
            data: Arc::new(data),
        };
        let rgba = video_frame_to_rgba(&frame).unwrap();
        let b0 = rgba.get_pixel(0, 0)[2];
        let b1 = rgba.get_pixel(1, 0)[2];
        let b2 = rgba.get_pixel(2, 0)[2];
        assert!(b0 < b1 && b1 < b2, "expected smooth bilinear transition: {b0} < {b1} < {b2}");
    }
}
