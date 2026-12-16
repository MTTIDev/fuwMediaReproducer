//! Asynchronous full-resolution image decoding with a bounded LRU cache,
//! adjacent-item prefetching and stale-request cancellation.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageReader, RgbaImage};

use crate::ffmpeg;
use crate::media::FFMPEG_ONLY_IMAGE_EXTENSIONS;

/// Maximum number of fully decoded images kept in the cache.
pub const CACHE_MAX_ITEMS: usize = 16;
/// Maximum total (GPU) bytes held by the cache.
pub const CACHE_MAX_BYTES: usize = 384 * 1024 * 1024;
/// Upper bound for frames kept from a single animation.
pub const MAX_ANIMATION_FRAMES: usize = 1000;

/// A decoded frame in CPU memory.
pub struct DecodedFrame {
    pub image: RgbaImage,
    pub delay: Duration,
}

/// CPU-side decode result.
pub struct DecodedImage {
    pub frames: Vec<DecodedFrame>,
    /// Size of the source image (after EXIF orientation), before any downscale.
    pub original_size: [u32; 2],
    pub via_ffmpeg: bool,
}

/// GPU-side cached image.
pub struct LoadedImage {
    pub textures: Vec<TextureHandle>,
    pub delays: Vec<Duration>,
    pub total_duration: Duration,
    pub texture_size: [usize; 2],
    pub original_size: [u32; 2],
    pub bytes: usize,
    pub via_ffmpeg: bool,
}

impl LoadedImage {
    pub fn is_animated(&self) -> bool {
        self.textures.len() > 1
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
    let ms = if denom == 0 { 0.0 } else { numer as f64 / denom as f64 };
    // Browsers clamp tiny delays to 100 ms; do the same for <= 10 ms.
    let ms = if ms <= 10.0 { 100.0 } else { ms };
    Duration::from_micros((ms * 1000.0) as u64)
}

fn collect_animation<'a>(
    frames: image::Frames<'a>,
) -> Result<Vec<DecodedFrame>, String> {
    let mut out = Vec::new();
    for f in frames {
        let f = f.map_err(|e| e.to_string())?;
        let (n, d) = f.delay().numer_denom_ms();
        out.push(DecodedFrame {
            delay: frame_delay_from_ratio(n, d),
            image: f.into_buffer(),
        });
        if out.len() >= MAX_ANIMATION_FRAMES {
            break;
        }
    }
    if out.is_empty() {
        return Err("animación sin fotogramas".into());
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

/// Decodes a still image with the pure-Rust `image` crate, honouring EXIF orientation.
pub fn decode_with_image_crate(path: &Path) -> Result<DynamicImage, String> {
    let reader = ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// Decodes the first frame of any file through the local `ffmpeg`
/// (used for HEIC/HEIF/AVIF/JXL and anything the `image` crate rejects).
pub fn decode_with_ffmpeg(path: &Path, max_side: Option<u32>) -> Result<DynamicImage, String> {
    if !ffmpeg::available() {
        return Err("formato no soportado sin FFmpeg".into());
    }
    let mut cmd = ffmpeg::ffmpeg();
    cmd.arg("-i").arg(path).args(["-frames:v", "1", "-an", "-sn"]);
    if let Some(m) = max_side {
        cmd.arg("-vf").arg(format!(
            "scale='min({m},iw)':'min({m},ih)':force_original_aspect_ratio=decrease"
        ));
    }
    cmd.args(["-f", "image2pipe", "-vcodec", "png", "-"]);
    let bytes = ffmpeg::run_capture(cmd).map_err(|e| format!("ffmpeg: {e}"))?;
    if bytes.is_empty() {
        return Err("ffmpeg no produjo ningún fotograma".into());
    }
    image::load_from_memory(&bytes).map_err(|e| e.to_string())
}

fn downscale_to(img: DynamicImage, max_side: u32) -> DynamicImage {
    if img.width().max(img.height()) > max_side {
        img.resize(max_side, max_side, image::imageops::FilterType::Triangle)
    } else {
        img
    }
}

/// Fully decodes a file into CPU frames (still or animated), limiting the
/// texture size to `max_side`.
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
            });
        }
    }

    let (img, via_ffmpeg) = if FFMPEG_ONLY_IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        (decode_with_ffmpeg(path, None)?, true)
    } else {
        match decode_with_image_crate(path) {
            Ok(img) => (img, false),
            Err(e) => match decode_with_ffmpeg(path, None) {
                Ok(img) => (img, true),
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
    })
}

/// Converts an RGBA buffer into an egui image.
pub fn to_color_image(img: &RgbaImage) -> ColorImage {
    ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw())
}

fn upload(ctx: &egui::Context, path: &Path, decoded: DecodedImage) -> LoadedImage {
    let opts = TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
    let name = path.to_string_lossy();
    let mut textures = Vec::with_capacity(decoded.frames.len());
    let mut delays = Vec::with_capacity(decoded.frames.len());
    let mut bytes = 0usize;
    let mut texture_size = [0, 0];
    for (i, f) in decoded.frames.iter().enumerate() {
        texture_size = [f.image.width() as usize, f.image.height() as usize];
        bytes += texture_size[0] * texture_size[1] * 4;
        textures.push(ctx.load_texture(format!("{name}#{i}"), to_color_image(&f.image), opts));
        delays.push(f.delay);
    }
    LoadedImage {
        total_duration: delays.iter().sum(),
        textures,
        delays,
        texture_size,
        original_size: decoded.original_size,
        bytes,
        via_ffmpeg: decoded.via_ffmpeg,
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

/// Loads, caches and prefetches full-resolution images in the background.
pub struct ImageLoader {
    tx: Sender<Request>,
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
        let generation = Arc::new(AtomicU64::new(0));
        for i in 0..workers.max(1) {
            let req_rx = req_rx.clone();
            let res_tx = res_tx.clone();
            let generation = generation.clone();
            let ctx = ctx.clone();
            thread::Builder::new()
                .name(format!("lumen-img-{i}"))
                .spawn(move || {
                    while let Ok(req) = req_rx.recv() {
                        // Stale request (user already navigated elsewhere): skip.
                        if req.generation != generation.load(Ordering::SeqCst) {
                            continue;
                        }
                        let res = match decode_file(&req.path, max_side) {
                            Ok(d) => LoadResult::Ok(req.path.clone(), upload(&ctx, &req.path, d)),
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
        Self {
            tx,
            rx,
            generation,
            cache: HashMap::new(),
            lru: VecDeque::new(),
            bytes: 0,
            pending: HashSet::new(),
            errors: HashMap::new(),
        }
    }

    /// Requests `current` with the highest priority plus prefetch of
    /// `neighbors`. Bumps the generation so queued stale requests are dropped.
    pub fn request(&mut self, current: &Path, neighbors: &[PathBuf]) {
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
