//! Asynchronous full-resolution image decoding with ICC-to-sRGB color
//! management, bounded LRU cache, adjacent-item prefetching, and stale-request
//! cancellation.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui::{self, ColorImage};
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageReader, RgbaImage};
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};

use crate::ffmpeg;
use crate::media::FFMPEG_ONLY_IMAGE_EXTENSIONS;

/// Maximum number of fully decoded images kept in the CPU cache.
pub const CACHE_MAX_ITEMS: usize = 3;
/// Maximum total CPU bytes held by the decoded image cache.
pub const CACHE_MAX_BYTES: usize = 48 * 1024 * 1024;
/// Upper bound for frames kept from a single animation.
pub const MAX_ANIMATION_FRAMES: usize = 1000;
/// Maximum total decoded CPU bytes kept for a single animated image.
pub const MAX_ANIMATION_BYTES: usize = 64 * 1024 * 1024;

static NEXT_FRAME_ID: AtomicU64 = AtomicU64::new(1);

fn next_frame_id() -> u64 {
    NEXT_FRAME_ID.fetch_add(1, Ordering::Relaxed)
}

/// A decoded frame in CPU memory.
pub struct DecodedFrame {
    pub image: RgbaImage,
    pub delay: Duration,
}

/// CPU-side decode result.
pub struct DecodedImage {
    pub frames: Vec<DecodedFrame>,
    /// Size of the source image (after EXIF orientation), before any cap.
    pub original_size: [u32; 2],
    pub via_ffmpeg: bool,
    pub icc_converted: bool,
}

/// Cached full-resolution CPU image ready for direct GPU shader rendering.
pub struct LoadedImage {
    pub frames: Vec<Arc<RgbaImage>>,
    pub frame_ids: Vec<u64>,
    pub delays: Vec<Duration>,
    pub total_duration: Duration,
    pub size: [u32; 2],
    pub original_size: [u32; 2],
    pub bytes: usize,
    pub via_ffmpeg: bool,
    pub icc_converted: bool,
}

impl LoadedImage {
    pub fn is_animated(&self) -> bool {
        self.frame_ids.len() > 1
    }

    pub fn has_cpu_pixels(&self) -> bool {
        !self.frames.is_empty()
    }

    pub fn frame_rgba(&self, idx: usize) -> Option<Arc<RgbaImage>> {
        self.frames.get(idx).cloned()
    }

    /// Frame index to show `elapsed` after the animation started (loops).
    pub fn frame_at(&self, elapsed: Duration) -> (usize, Duration) {
        if !self.is_animated() || self.total_duration.is_zero() {
            return (0, Duration::MAX);
        }
        let total = self.total_duration.as_micros().max(1);
        let mut t = elapsed.as_micros() % total;
        for (i, d) in self.delays.iter().enumerate() {
            let dm = d.as_micros();
            if t < dm {
                return (i, Duration::from_micros((dm - t) as u64));
            }
            t -= dm;
        }
        (self.delays.len() - 1, Duration::from_millis(10))
    }
}

fn frame_delay_from_ratio(numer: u32, denom: u32) -> Duration {
    let ms = if denom == 0 {
        0.0
    } else {
        numer as f64 / denom as f64
    };
    let ms = if ms <= 10.0 { 100.0 } else { ms };
    Duration::from_micros((ms * 1000.0) as u64)
}

fn collect_animation<'a>(frames: image::Frames<'a>) -> Result<Vec<DecodedFrame>, String> {
    let mut out = Vec::new();
    let mut total_bytes = 0usize;
    for f in frames {
        let f = f.map_err(|e| e.to_string())?;
        let (n, d) = f.delay().numer_denom_ms();
        let buf = f.into_buffer();
        total_bytes += buf.as_raw().len();
        out.push(DecodedFrame {
            delay: frame_delay_from_ratio(n, d),
            image: buf,
        });
        if out.len() >= MAX_ANIMATION_FRAMES || total_bytes >= MAX_ANIMATION_BYTES {
            break;
        }
    }
    if out.is_empty() {
        return Err("animation has no frames".into());
    }
    Ok(out)
}

fn try_decode_animation(path: &Path, ext: &str) -> Option<Result<Vec<DecodedFrame>, String>> {
    match ext {
        "gif" => {
            let file = File::open(path).ok()?;
            let dec = image::codecs::gif::GifDecoder::new(BufReader::new(file)).ok()?;
            Some(collect_animation(dec.into_frames()))
        }
        "webp" => {
            let file = File::open(path).ok()?;
            let dec = image::codecs::webp::WebPDecoder::new(BufReader::new(file)).ok()?;
            if !dec.has_animation() {
                return None;
            }
            Some(collect_animation(dec.into_frames()))
        }
        _ => None,
    }
}

/// Converts `rgba` from an embedded RGB ICC profile into standard sRGB row-by-row,
/// avoiding a full-image heap allocation and preserving the alpha channel identically.
pub fn apply_icc_to_srgb(rgba: &mut RgbaImage, icc: &[u8]) -> bool {
    if icc.is_empty() {
        return false;
    }
    let Ok(src_profile) = ColorProfile::new_from_slice(icc) else {
        return false;
    };
    if src_profile.color_space != DataColorSpace::Rgb {
        return false;
    }
    let dst_profile = ColorProfile::new_srgb();
    let Ok(transform) = src_profile.create_transform_8bit(
        Layout::Rgba,
        &dst_profile,
        Layout::Rgba,
        TransformOptions::default(),
    ) else {
        return false;
    };
    let row_len = (rgba.width() as usize) * 4;
    if row_len == 0 {
        return false;
    }
    let mut dst_row = vec![0u8; row_len];
    let raw = rgba.as_mut();
    for row in raw.chunks_exact_mut(row_len) {
        if transform.transform(row, &mut dst_row).is_err() {
            return false;
        }
        let (src_px, _) = row.as_chunks::<4>();
        let (dst_px, _) = dst_row.as_chunks_mut::<4>();
        for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
            d[3] = s[3];
        }
        row.copy_from_slice(&dst_row);
    }
    true
}

/// Decodes a still image with the pure-Rust `image` crate, honouring EXIF
/// orientation and embedded ICC profile. Returns `(image, icc_converted)`.
pub fn decode_with_image_crate_info(path: &Path) -> Result<(DynamicImage, bool), String> {
    let reader = ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let icc = decoder.icc_profile().ok().flatten();
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    img.apply_orientation(orientation);

    if let Some(icc_bytes) = icc {
        let mut rgba = img.to_rgba8();
        let converted = apply_icc_to_srgb(&mut rgba, &icc_bytes);
        return Ok((DynamicImage::ImageRgba8(rgba), converted));
    }

    Ok((img, false))
}

/// Decodes a still image with the pure-Rust `image` crate, honouring EXIF
/// orientation and embedded ICC color profiles.
pub fn decode_with_image_crate(path: &Path) -> Result<DynamicImage, String> {
    decode_with_image_crate_info(path).map(|(img, _)| img)
}

/// Decodes the first frame of any file through the local `ffmpeg`
/// (used for HEIC/HEIF/AVIF/JXL and anything the `image` crate rejects).
pub fn decode_with_ffmpeg(path: &Path, max_side: Option<u32>) -> Result<DynamicImage, String> {
    if !ffmpeg::available() {
        return Err("format unsupported without FFmpeg".into());
    }
    let mut cmd = ffmpeg::ffmpeg();
    cmd.arg("-i").arg(path).args(["-frames:v", "1", "-an", "-sn"]);
    if let Some(m) = max_side {
        cmd.arg("-vf").arg(format!(
            "scale='min({m},iw)':'min({m},ih)':force_original_aspect_ratio=decrease:flags=lanczos"
        ));
    }
    cmd.args(["-f", "image2pipe", "-vcodec", "png", "-"]);
    let bytes = ffmpeg::run_capture(cmd).map_err(|e| format!("ffmpeg: {e}"))?;
    if bytes.is_empty() {
        return Err("ffmpeg produced no frame".into());
    }
    image::load_from_memory(&bytes).map_err(|e| e.to_string())
}

fn downscale_to(img: DynamicImage, max_side: u32) -> DynamicImage {
    if img.width().max(img.height()) > max_side {
        img.resize(max_side, max_side, image::imageops::FilterType::Lanczos3)
    } else {
        img
    }
}

/// Fully decodes a file into CPU frames (still or animated), only downscaling
/// if an axis exceeds `max_side` (the GPU's `GL_MAX_TEXTURE_SIZE`).
pub fn decode_file(path: &Path, max_side: u32) -> Result<DecodedImage, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    if let Some(Ok(mut frames)) = try_decode_animation(path, &ext) {
        let original_size = [frames[0].image.width(), frames[0].image.height()];
        if frames.len() > 1 {
            if original_size[0].max(original_size[1]) > max_side {
                for f in &mut frames {
                    let img = DynamicImage::ImageRgba8(std::mem::take(&mut f.image));
                    f.image = downscale_to(img, max_side).to_rgba8();
                }
            }
            return Ok(DecodedImage {
                frames,
                original_size,
                via_ffmpeg: false,
                icc_converted: false,
            });
        }
    }

    let (img, via_ffmpeg, icc_converted) = if FFMPEG_ONLY_IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        (decode_with_ffmpeg(path, None)?, true, false)
    } else {
        match decode_with_image_crate_info(path) {
            Ok((img, icc)) => (img, false, icc),
            Err(e) => match decode_with_ffmpeg(path, None) {
                Ok(img) => (img, true, false),
                Err(_) => return Err(e),
            },
        }
    };
    let original_size = [img.width(), img.height()];
    let img = downscale_to(img, max_side);
    Ok(DecodedImage {
        frames: vec![DecodedFrame {
            image: img.to_rgba8(),
            delay: Duration::ZERO,
        }],
        original_size,
        via_ffmpeg,
        icc_converted,
    })
}

/// Converts an RGBA buffer into an `egui::ColorImage` (used for thumbnails / fallback).
pub fn to_color_image(img: &RgbaImage) -> ColorImage {
    ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw())
}

fn into_loaded(decoded: DecodedImage) -> LoadedImage {
    let mut frames = Vec::with_capacity(decoded.frames.len());
    let mut frame_ids = Vec::with_capacity(decoded.frames.len());
    let mut delays = Vec::with_capacity(decoded.frames.len());
    let mut bytes = 0usize;
    let mut size = [0u32, 0u32];

    for f in decoded.frames {
        size = [f.image.width(), f.image.height()];
        bytes += (size[0] as usize) * (size[1] as usize) * 4;
        frames.push(Arc::new(f.image));
        frame_ids.push(next_frame_id());
        delays.push(f.delay);
    }

    LoadedImage {
        total_duration: delays.iter().sum(),
        frames,
        frame_ids,
        delays,
        size,
        original_size: decoded.original_size,
        bytes,
        via_ffmpeg: decoded.via_ffmpeg,
        icc_converted: decoded.icc_converted,
    }
}

struct Request {
    path: PathBuf,
    generation: u64,
}

enum LoadResult {
    Ok(PathBuf, LoadedImage),
    Err(PathBuf, String),
}

/// Loads, caches and prefetches full-resolution images with lazy worker threads.
pub struct ImageLoader {
    ctx: egui::Context,
    workers_count: usize,
    max_side: u32,
    tx: Sender<Request>,
    req_rx: Option<Receiver<Request>>,
    res_tx: Sender<LoadResult>,
    rx: Receiver<LoadResult>,
    generation: Arc<AtomicU64>,
    cache: HashMap<PathBuf, Arc<LoadedImage>>,
    lru: VecDeque<PathBuf>,
    bytes: usize,
    pending: HashSet<PathBuf>,
    errors: HashMap<PathBuf, String>,
}

impl ImageLoader {
    pub fn new(ctx: &egui::Context, workers: usize, max_side: u32) -> Self {
        let (tx, req_rx) = unbounded::<Request>();
        let (res_tx, rx) = unbounded::<LoadResult>();
        Self {
            ctx: ctx.clone(),
            workers_count: workers.max(1),
            max_side,
            tx,
            req_rx: Some(req_rx),
            res_tx,
            rx,
            generation: Arc::new(AtomicU64::new(0)),
            cache: HashMap::new(),
            lru: VecDeque::new(),
            bytes: 0,
            pending: HashSet::new(),
            errors: HashMap::new(),
        }
    }

    fn ensure_workers_started(&mut self) {
        let Some(req_rx) = self.req_rx.take() else {
            return;
        };
        let max_side = self.max_side;
        for i in 0..self.workers_count {
            let req_rx = req_rx.clone();
            let res_tx = self.res_tx.clone();
            let generation = self.generation.clone();
            let ctx = self.ctx.clone();
            thread::Builder::new()
                .name(format!("fuw-img-{i}"))
                .spawn(move || {
                    while let Ok(req) = req_rx.recv() {
                        if req.generation != generation.load(Ordering::SeqCst) {
                            continue;
                        }
                        let res = match decode_file(&req.path, max_side) {
                            Ok(d) => LoadResult::Ok(req.path.clone(), into_loaded(d)),
                            Err(e) => LoadResult::Err(req.path, e),
                        };
                        if res_tx.send(res).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                })
                .expect("failed to spawn image worker");
        }
    }

    /// Injects an externally decoded image (e.g., pre-window double-click decode).
    pub fn inject_decoded(&mut self, path: PathBuf, res: Result<DecodedImage, String>) {
        self.pending.remove(&path);
        match res {
            Ok(d) => {
                let loaded = into_loaded(d);
                if let Some(old) = self.cache.remove(&path) {
                    self.bytes -= old.bytes;
                    self.lru.retain(|p| p != &path);
                }
                self.bytes += loaded.bytes;
                self.cache.insert(path.clone(), Arc::new(loaded));
                self.lru.push_back(path.clone());
                self.evict(&path);
            }
            Err(e) => {
                self.errors.insert(path, e);
            }
        }
    }

    /// Drops CPU RGBA pixels for a static image once uploaded to GPU texture, keeping metadata.
    pub fn release_cpu_pixels(&mut self, path: &Path) {
        let Some(existing) = self.cache.get(path).cloned() else {
            return;
        };
        if existing.is_animated() || !existing.has_cpu_pixels() {
            return;
        }
        let freed = existing.bytes;
        let slim = Arc::new(LoadedImage {
            frames: Vec::new(),
            frame_ids: existing.frame_ids.clone(),
            delays: existing.delays.clone(),
            total_duration: existing.total_duration,
            size: existing.size,
            original_size: existing.original_size,
            bytes: 0,
            via_ffmpeg: existing.via_ffmpeg,
            icc_converted: existing.icc_converted,
        });
        self.bytes = self.bytes.saturating_sub(freed);
        self.cache.insert(path.to_path_buf(), slim);
    }

    /// Requests `current` with the highest priority plus prefetch of
    /// `neighbors`. Bumps the generation so queued stale requests are dropped.
    pub fn request(&mut self, current: &Path, neighbors: &[PathBuf]) {
        self.ensure_workers_started();
        let gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.pending.clear();
        let mut want: Vec<&Path> = vec![current];
        want.extend(neighbors.iter().map(|p| p.as_path()));
        for p in want {
            if self.cache.contains_key(p) || self.errors.contains_key(p) || self.pending.contains(p) {
                continue;
            }
            self.pending.insert(p.to_path_buf());
            let _ = self.tx.send(Request {
                path: p.to_path_buf(),
                generation: gen,
            });
        }
        self.touch(current);
    }

    fn touch(&mut self, path: &Path) {
        if let Some(pos) = self.lru.iter().position(|p| p == path) {
            let p = self.lru.remove(pos).expect("position is valid");
            self.lru.push_back(p);
        }
    }

    /// Drains finished decodes into the cache. Call once per frame.
    pub fn poll(&mut self, protect: &Path) {
        while let Ok(res) = self.rx.try_recv() {
            match res {
                LoadResult::Ok(path, img) => {
                    self.pending.remove(&path);
                    if let Some(old) = self.cache.remove(&path) {
                        self.bytes -= old.bytes;
                        self.lru.retain(|p| p != &path);
                    }
                    self.bytes += img.bytes;
                    self.cache.insert(path.clone(), Arc::new(img));
                    self.lru.push_back(path);
                }
                LoadResult::Err(path, e) => {
                    self.pending.remove(&path);
                    self.errors.insert(path, e);
                }
            }
        }
        self.touch(protect);
        self.evict(protect);
    }

    fn evict(&mut self, protect: &Path) {
        while (self.cache.len() > CACHE_MAX_ITEMS || self.bytes > CACHE_MAX_BYTES)
            && self.lru.len() > 1
        {
            let Some(idx) = self.lru.iter().position(|p| p != protect) else {
                break;
            };
            let victim = self.lru.remove(idx).expect("index is valid");
            if let Some(img) = self.cache.remove(&victim) {
                self.bytes -= img.bytes;
            }
        }
    }

    pub fn get(&self, path: &Path) -> Option<Arc<LoadedImage>> {
        self.cache.get(path).cloned()
    }

    pub fn error(&self, path: &Path) -> Option<&str> {
        self.errors.get(path).map(|s| s.as_str())
    }

    pub fn is_pending(&self, path: &Path) -> bool {
        self.pending.contains(path)
    }

    /// Forgets a path (e.g. after it was deleted).
    pub fn forget(&mut self, path: &Path) {
        if let Some(img) = self.cache.remove(path) {
            self.bytes -= img.bytes;
        }
        self.lru.retain(|p| p != path);
        self.pending.remove(path);
        self.errors.remove(path);
    }

    /// Drops everything (new folder opened).
    pub fn clear(&mut self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.cache.clear();
        self.lru.clear();
        self.bytes = 0;
        self.pending.clear();
        self.errors.clear();
    }

    pub fn cached_count(&self) -> usize {
        self.cache.len()
    }

    pub fn cached_bytes(&self) -> usize {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn icc_transform_preserves_alpha_and_handles_invalid() {
        let mut img = RgbaImage::from_pixel(4, 4, Rgba([200, 50, 30, 123]));
        assert!(!apply_icc_to_srgb(&mut img, b"not an icc profile"));
        assert_eq!(img.get_pixel(0, 0).0, [200, 50, 30, 123]);

        let p3 = ColorProfile::new_display_p3();
        if let Ok(icc_bytes) = p3.encode() {
            assert!(apply_icc_to_srgb(&mut img, &icc_bytes));
            assert_eq!(img.get_pixel(0, 0).0[3], 123);
        }
    }

    #[test]
    fn release_cpu_pixels_zeros_bytes_and_preserves_metadata() {
        let ctx = egui::Context::default();
        let mut loader = ImageLoader::new(&ctx, 1, 4096);
        let path = PathBuf::from("sample.png");
        let dec = DecodedImage {
            frames: vec![DecodedFrame {
                image: RgbaImage::new(100, 80),
                delay: Duration::ZERO,
            }],
            original_size: [100, 80],
            via_ffmpeg: false,
            icc_converted: true,
        };
        loader.inject_decoded(path.clone(), Ok(dec));
        assert_eq!(loader.cached_bytes(), 100 * 80 * 4);

        let before = loader.get(&path).unwrap();
        let orig_id = before.frame_ids[0];
        assert!(before.has_cpu_pixels());

        loader.release_cpu_pixels(&path);
        assert_eq!(loader.cached_bytes(), 0);
        let after = loader.get(&path).unwrap();
        assert!(!after.has_cpu_pixels());
        assert_eq!(after.frame_ids[0], orig_id);
        assert_eq!(after.original_size, [100, 80]);
        assert_eq!(after.size, [100, 80]);
        assert!(after.icc_converted);
    }
}
