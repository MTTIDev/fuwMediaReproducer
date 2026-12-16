//! On-demand thumbnail generation with a bounded GPU texture LRU cache.
//!
//! Only items that are actually visible request thumbnails. Requests live in
//! a LIFO job queue (newest = most relevant while scrolling) and jobs that
//! have not been requested again for a few frames are pruned, which cancels
//! work for items that scrolled out of view.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui::{self, TextureHandle, TextureOptions};
use image::DynamicImage;

use crate::ffmpeg;
use crate::image_loader::{decode_with_ffmpeg, decode_with_image_crate, to_color_image};
use crate::media::{MediaItem, MediaKind, FFMPEG_ONLY_IMAGE_EXTENSIONS};

/// Thumbnail edge length in pixels.
pub const THUMB_SIZE: u32 = 320;
/// Soft maximum of cached thumbnail textures.
pub const THUMB_CACHE_MAX: usize = 300;
/// Image decoding worker threads.
pub const IMAGE_WORKERS: usize = 4;
/// Concurrent `ffmpeg` processes for video thumbnails.
pub const VIDEO_WORKERS: usize = 2;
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

/// Generates a video thumbnail via `ffmpeg` (frame at ~1 s, or the first frame).
pub fn make_video_thumbnail(path: &Path, size: u32) -> Result<DynamicImage, String> {
    if !ffmpeg::available() {
        return Err("FFmpeg unavailable".into());
    }
    let run = |seek: Option<&str>| -> Result<DynamicImage, String> {
        let mut cmd = ffmpeg::ffmpeg();
        if let Some(s) = seek {
            cmd.args(["-ss", s]);
        }
        cmd.arg("-i").arg(path).args(["-frames:v", "1", "-an", "-sn", "-vf"]);
        cmd.arg(format!(
            "scale={size}:{size}:force_original_aspect_ratio=decrease:flags=lanczos"
        ));
        cmd.args(["-f", "image2pipe", "-vcodec", "png", "-"]);
        let bytes = ffmpeg::run_capture(cmd).map_err(|e| e.to_string())?;
        if bytes.is_empty() {
            return Err("no frame produced".into());
        }
        image::load_from_memory(&bytes).map_err(|e| e.to_string())
    };
    run(Some("1")).or_else(|_| run(None))
}

struct ThumbResult {
    path: PathBuf,
    texture: Option<TextureHandle>,
}

struct Entry {
    texture: TextureHandle,
    last_used: u64,
}

/// Thumbnail manager owned by the UI thread.
pub struct ThumbnailManager {
    image_queue: Arc<JobQueue>,
    video_queue: Arc<JobQueue>,
    rx: Receiver<ThumbResult>,
    cache: HashMap<PathBuf, Entry>,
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
                    let img = match kind {
                        MediaKind::Image => make_image_thumbnail(&job.path, THUMB_SIZE),
                        MediaKind::Video => make_video_thumbnail(&job.path, THUMB_SIZE),
                    };
                    let texture = img.ok().map(|img| {
                        let rgba = img.to_rgba8();
                        ctx.load_texture(
                            format!("thumb:{}", job.path.display()),
                            to_color_image(&rgba),
                            TextureOptions::LINEAR,
                        )
                    });
                    if tx
                        .send(ThumbResult {
                            path: job.path,
                            texture,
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
        spawn_workers("img", IMAGE_WORKERS, &image_queue, &tx, ctx, MediaKind::Image);
        spawn_workers("vid", VIDEO_WORKERS, &video_queue, &tx, ctx, MediaKind::Video);
        Self {
            image_queue,
            video_queue,
            rx,
            cache: HashMap::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            frame: 0,
            video_enabled,
        }
    }

    /// Call once at the start of every UI frame.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        while let Ok(res) = self.rx.try_recv() {
            self.pending.remove(&res.path);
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

    fn evict(&mut self) {
        if self.cache.len() <= THUMB_CACHE_MAX {
            return;
        }
        let mut entries: Vec<(u64, PathBuf)> = self
            .cache
            .iter()
            .filter(|(_, e)| e.last_used + 2 < self.frame) // never evict visible ones
            .map(|(p, e)| (e.last_used, p.clone()))
            .collect();
        entries.sort_by_key(|(t, _)| *t);
        let excess = self.cache.len() - THUMB_CACHE_MAX;
        for (_, p) in entries.into_iter().take(excess) {
            self.cache.remove(&p);
        }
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

    pub fn has_failed(&self, path: &Path) -> bool {
        self.failed.contains(path)
    }

    pub fn forget(&mut self, path: &Path) {
        self.cache.remove(path);
        self.failed.remove(path);
    }

    pub fn clear(&mut self) {
        self.image_queue.prune(u64::MAX);
        self.video_queue.prune(u64::MAX);
        self.cache.clear();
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
