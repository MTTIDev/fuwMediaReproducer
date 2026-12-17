//! On-demand thumbnail generation with a bounded GPU texture LRU cache.
//!
//! Only items that are actually visible request thumbnails. Requests live in
//! a LIFO job queue (newest = most relevant while scrolling) and jobs that
//! have not been requested again for a few frames are pruned, which cancels
//! work for items that scrolled out of view.
//!
//! Video thumbnails use our fast single-thread raw-`rgb24` keyframe pipeline
//! and piggyback a duration query so Gallery & Filmstrip can display length
//! chips immediately.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use image::{DynamicImage, RgbImage};

use crate::ffmpeg::{self, ProcessPriority};
use crate::image_loader::{decode_with_ffmpeg, decode_with_image_crate, to_color_image};
use crate::media::{MediaItem, MediaKind, FFMPEG_ONLY_IMAGE_EXTENSIONS};
use crate::scrub_preview::decode_preview_image;
use crate::video_player::{parse_probe_json, VideoInfo};

/// Thumbnail edge length in pixels.
pub const THUMB_SIZE: u32 = 192;
/// Soft maximum of cached thumbnail textures.
pub const THUMB_CACHE_MAX: usize = 80;
/// Image decoding worker threads.
pub const IMAGE_WORKERS: usize = 2;
/// Concurrent `ffmpeg` processes for video thumbnails.
pub const VIDEO_WORKERS: usize = 1;
/// Queued jobs not re-requested within this many frames are dropped.
const STALE_FRAMES: u64 = 20;

#[derive(Clone)]
struct Job {
    path: PathBuf,
    stamp: u64,
}

#[derive(Default)]
struct JobQueue {
    jobs: Mutex<(VecDeque<Job>, bool)>,
    cv: Condvar,
}

impl JobQueue {
    fn push_front(&self, job: Job) {
        let mut g = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        g.0.push_front(job);
        self.cv.notify_one();
    }

    fn pop(&self) -> Option<Job> {
        let mut g = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if g.1 {
                return None;
            }
            if let Some(j) = g.0.pop_front() {
                return Some(j);
            }
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Removes stale jobs and returns their paths.
    fn prune(&self, min_stamp: u64) -> Vec<PathBuf> {
        let mut g = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        let mut removed = Vec::new();
        g.0.retain(|j| {
            if j.stamp < min_stamp {
                removed.push(j.path.clone());
                false
            } else {
                true
            }
        });
        removed
    }

    fn shutdown(&self) {
        let mut g = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        g.1 = true;
        g.0.clear();
        self.cv.notify_all();
    }
}

/// Generates an image thumbnail (≤ `size` px), honouring EXIF orientation.
pub fn make_image_thumbnail(path: &Path, size: u32) -> Result<DynamicImage, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let img = if FFMPEG_ONLY_IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        decode_with_ffmpeg(path, Some(size))?
    } else {
        match decode_with_image_crate(path) {
            Ok(i) => i,
            Err(e) => decode_with_ffmpeg(path, Some(size)).map_err(|_| e)?,
        }
    };
    if img.width().max(img.height()) > size {
        Ok(img.resize(size, size, image::imageops::FilterType::CatmullRom))
    } else {
        Ok(img)
    }
}

fn quick_probe_video_for_thumb(path: &Path) -> Result<VideoInfo, String> {
    let mut cmd = ffmpeg::ffprobe_with(ProcessPriority::BelowNormal);
    cmd.args([
        "-v",
        "quiet",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ])
    .arg(path);
    let out = ffmpeg::run_capture_with_timeout(cmd, Duration::from_secs(3))
        .map_err(|e| format!("ffprobe: {e}"))?;
    parse_probe_json(&String::from_utf8_lossy(&out))
}

fn color_image_to_dynamic(ci: ColorImage) -> Option<DynamicImage> {
    let [wu, hu] = ci.resolution();
    let w = wu as u32;
    let h = hu as u32;
    let mut rgb = Vec::with_capacity(wu * hu * 3);
    for px in ci.pixels() {
        rgb.push(px.r());
        rgb.push(px.g());
        rgb.push(px.b());
    }
    RgbImage::from_raw(w, h, rgb).map(DynamicImage::ImageRgb8)
}

/// Fast video thumbnail + duration extraction (in-process Media Foundation first, FFmpeg fallback).
pub fn make_video_thumbnail_with_duration(
    path: &Path,
    size: u32,
) -> Result<(ColorImage, Option<f64>), String> {
    if let Some((ci, dur)) = crate::mf_scrub::mf_decode_thumbnail(path, size) {
        return Ok((ci, dur));
    }
    if !ffmpeg::available() {
        return Err("FFmpeg unavailable".into());
    }
    let info = quick_probe_video_for_thumb(path)?;
    let seek_t = if info.duration > 3.0 {
        (info.duration * 0.1).clamp(1.0, 5.0)
    } else if info.duration > 0.5 {
        0.5
    } else {
        0.0
    };
    let (ci, _) = decode_preview_image(
        path,
        seek_t,
        size,
        &info,
        false,
        ProcessPriority::BelowNormal,
        info.is_hdr,
        Duration::from_secs(4),
    )
    .or_else(|_| {
        decode_preview_image(
            path,
            0.0,
            size,
            &info,
            false,
            ProcessPriority::BelowNormal,
            false,
            Duration::from_secs(4),
        )
    })?;
    let dur = (info.duration.is_finite() && info.duration > 0.0).then_some(info.duration);
    Ok((ci, dur))
}

/// Generates a video thumbnail via fast raw `rgb24` keyframe seek.
pub fn make_video_thumbnail(path: &Path, size: u32) -> Result<DynamicImage, String> {
    let (ci, _) = make_video_thumbnail_with_duration(path, size)?;
    color_image_to_dynamic(ci).ok_or_else(|| "failed to build DynamicImage".into())
}

struct ThumbResult {
    path: PathBuf,
    texture: Option<TextureHandle>,
    duration: Option<f64>,
}

struct Entry {
    texture: TextureHandle,
    last_used: u64,
}

/// Thumbnail manager owned by the UI thread with lazy worker creation.
pub struct ThumbnailManager {
    ctx: egui::Context,
    image_queue: Arc<JobQueue>,
    video_queue: Arc<JobQueue>,
    tx: Sender<ThumbResult>,
    rx: Receiver<ThumbResult>,
    workers_started: bool,
    cache: HashMap<PathBuf, Entry>,
    durations: HashMap<PathBuf, f64>,
    pending: HashSet<PathBuf>,
    failed: HashSet<PathBuf>,
    frame: u64,
    video_enabled: bool,
}

fn spawn_workers(
    name: &str,
    count: usize,
    queue: &Arc<JobQueue>,
    tx: &Sender<ThumbResult>,
    ctx: &egui::Context,
    kind: MediaKind,
) {
    for i in 0..count {
        let queue = queue.clone();
        let tx = tx.clone();
        let ctx = ctx.clone();
        thread::Builder::new()
            .name(format!("fuw-thumb-{name}-{i}"))
            .spawn(move || {
                while let Some(job) = queue.pop() {
                    let (texture, duration) = match kind {
                        MediaKind::Image => {
                            let tex = make_image_thumbnail(&job.path, THUMB_SIZE).ok().map(|img| {
                                let rgba = img.to_rgba8();
                                ctx.load_texture(
                                    format!("thumb:{}", job.path.display()),
                                    to_color_image(&rgba),
                                    TextureOptions::LINEAR,
                                )
                            });
                            (tex, None)
                        }
                        MediaKind::Video => {
                            match make_video_thumbnail_with_duration(&job.path, THUMB_SIZE) {
                                Ok((ci, dur)) => {
                                    let tex = ctx.load_texture(
                                        format!("thumb:{}", job.path.display()),
                                        ci,
                                        TextureOptions::LINEAR,
                                    );
                                    (Some(tex), dur)
                                }
                                Err(_) => (None, None),
                            }
                        }
                    };
                    if tx
                        .send(ThumbResult {
                            path: job.path,
                            texture,
                            duration,
                        })
                        .is_err()
                    {
                        break;
                    }
                    ctx.request_repaint();
                }
            })
            .expect("failed to spawn thumbnail worker");
    }
}

impl ThumbnailManager {
    pub fn new(ctx: &egui::Context, video_enabled: bool) -> Self {
        let image_queue = Arc::new(JobQueue::default());
        let video_queue = Arc::new(JobQueue::default());
        let (tx, rx) = unbounded();
        Self {
            ctx: ctx.clone(),
            image_queue,
            video_queue,
            tx,
            rx,
            workers_started: false,
            cache: HashMap::new(),
            durations: HashMap::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            frame: 0,
            video_enabled,
        }
    }

    fn ensure_workers_started(&mut self) {
        if self.workers_started {
            return;
        }
        self.workers_started = true;
        spawn_workers("img", IMAGE_WORKERS, &self.image_queue, &self.tx, &self.ctx, MediaKind::Image);
        spawn_workers("vid", VIDEO_WORKERS, &self.video_queue, &self.tx, &self.ctx, MediaKind::Video);
    }

    /// Call once at the start of every UI frame.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        while let Ok(res) = self.rx.try_recv() {
            self.pending.remove(&res.path);
            if let Some(dur) = res.duration {
                self.durations.insert(res.path.clone(), dur);
            }
            match res.texture {
                Some(texture) => {
                    self.cache.insert(
                        res.path,
                        Entry {
                            texture,
                            last_used: self.frame,
                        },
                    );
                }
                None => {
                    self.failed.insert(res.path);
                }
            }
        }
        // Cancel queued work for items that are no longer visible.
        let min = self.frame.saturating_sub(STALE_FRAMES);
        for p in self.image_queue.prune(min) {
            self.pending.remove(&p);
        }
        for p in self.video_queue.prune(min) {
            self.pending.remove(&p);
        }
        self.evict();
    }

    /// Trims cached GPU thumbnail textures down to at most `max_items` LRU entries.
    pub fn trim_to(&mut self, max_items: usize) {
        if max_items == 0 {
            self.cache.clear();
            return;
        }
        if self.cache.len() <= max_items {
            return;
        }
        let mut entries: Vec<(u64, PathBuf)> = self
            .cache
            .iter()
            .filter(|(_, e)| e.last_used + 2 < self.frame)
            .map(|(p, e)| (e.last_used, p.clone()))
            .collect();
        entries.sort_by_key(|(t, _)| *t);
        let excess = self.cache.len() - max_items;
        for (_, p) in entries.into_iter().take(excess) {
            self.cache.remove(&p);
        }
    }

    fn evict(&mut self) {
        self.trim_to(THUMB_CACHE_MAX);
    }

    /// Returns the thumbnail if ready; otherwise schedules it (visible items only).
    pub fn get(&mut self, item: &MediaItem) -> Option<TextureHandle> {
        if let Some(e) = self.cache.get_mut(&item.path) {
            e.last_used = self.frame;
            return Some(e.texture.clone());
        }
        if self.pending.contains(&item.path) || self.failed.contains(&item.path) {
            return None;
        }
        self.ensure_workers_started();
        let job = Job {
            path: item.path.clone(),
            stamp: self.frame,
        };
        match item.kind {
            MediaKind::Image => self.image_queue.push_front(job),
            MediaKind::Video => {
                if !self.video_enabled {
                    return None;
                }
                self.video_queue.push_front(job)
            }
        }
        self.pending.insert(item.path.clone());
        None
    }

    /// Returns the cached duration in seconds if already probed for this video.
    pub fn duration(&self, path: &Path) -> Option<f64> {
        self.durations.get(path).copied()
    }

    /// Allows updating known duration (e.g., when a video is opened in the player).
    pub fn set_duration(&mut self, path: &Path, duration: f64) {
        if duration.is_finite() && duration > 0.0 {
            self.durations.insert(path.to_path_buf(), duration);
        }
    }

    pub fn has_failed(&self, path: &Path) -> bool {
        self.failed.contains(path)
    }

    pub fn forget(&mut self, path: &Path) {
        self.cache.remove(path);
        self.durations.remove(path);
        self.failed.remove(path);
    }

    pub fn clear(&mut self) {
        self.image_queue.prune(u64::MAX);
        self.video_queue.prune(u64::MAX);
        self.cache.clear();
        self.durations.clear();
        self.pending.clear();
        self.failed.clear();
    }

    pub fn cached_count(&self) -> usize {
        self.cache.len()
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }
}

impl Drop for ThumbnailManager {
    fn drop(&mut self) {
        self.image_queue.shutdown();
        self.video_queue.shutdown();
    }
}
