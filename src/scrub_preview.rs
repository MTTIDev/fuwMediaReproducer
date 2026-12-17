//! Hyper-fast, ultra-low-RAM 3-tier video scrub preview engine.
//!
//! * **Tier 0 (Storyboard — 0 ms perceived):** Pre-warmed keyframe snapshots across
//!   the whole timeline (`BTreeMap<u32, TextureHandle>`), decoded in bit-reversed
//!   (van der Corput) order so a coarse timeline overview populates immediately and
//!   refines progressively, with automatic playback back-pressure throttling.
//! * **Tier 1 (Fresh — ~2–15 ms on Windows Media Foundation, fallback FFmpeg):**
//!   In-process hardware-accelerated `MfScrubDecoder` keeps one `IMFSourceReader`
//!   open while scrubbing (auto-released after 12 s idle so playback uses 0 MB),
//!   plus forward-glide skipping `SetCurrentPosition` on small cursor moves.
//! * **Tier 2 (Exact — millisecond precision after 35 ms MF / 100 ms FFmpeg dwell):**
//!   Continues from the active keyframe to the exact frame within half a frame
//!   period of the cursor timestamp.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use image::{ImageFormat, RgbImage};

use crate::ffmpeg::{self, ChildKiller, ManagedChild, ProcessPriority, Watchdog};
use crate::mailbox::LatestSlot;
use crate::mf_scrub::{MfScrubDecoder, MfThreadGuard};
use crate::settings::StoryboardDensity;
use crate::video_player::VideoInfo;

const STORYBOARD_LONG_SIDE: u32 = 160;
const FRESH_LRU_MAX: usize = 24;
const EXACT_LRU_MAX: usize = 16;
const FINE_LRU_MAX: usize = 32;
const TIER2_DWELL_MS_MF: u64 = 35;
const TIER2_DWELL_MS_FFMPEG: u64 = 100;
const TIER0_MAX_WORKERS: usize = 4;
const MF_IDLE_DROP_SECS: u64 = 12;

/// Maps timestamp `t` (seconds) to a 60 Hz (`~16.67 ms`) fine-scrub bucket index.
#[inline]
pub fn fine_bucket_of(t: f64) -> i64 {
    (t.max(0.0) * 60.0).round() as i64
}

/// Which cache tier supplied a preview frame (higher = fresher/more accurate).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PreviewTier {
    Storyboard = 0,
    Fresh = 1,
    Exact = 2,
}

#[derive(Clone)]
pub struct PreviewFrame {
    pub texture: TextureHandle,
    pub tier: PreviewTier,
    pub pts: f64,
    pub size: [u32; 2],
}

#[derive(Debug, Clone, Default)]
pub struct ScrubStats {
    pub engine: &'static str,
    pub storyboard_ready: usize,
    pub storyboard_total: usize,
    pub fresh_cached: usize,
    pub exact_cached: usize,
    pub tier0_hits: u64,
    pub tier1_hits: u64,
    pub tier2_hits: u64,
    pub last_fresh_ms: Option<f32>,
    pub fresh_p50_ms: Option<f32>,
    pub unindexed: bool,
    pub hdr_fallback: bool,
    pub paused_for_playback: bool,
}

/// Returns a bit-reversed permutation of `0..n` so any prefix covers the
/// full timeline evenly without clustering.
pub fn bit_reverse_order(n: usize) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    let pow2 = n.next_power_of_two();
    let bits = pow2.trailing_zeros();
    let mut out = Vec::with_capacity(n);
    for i in 0..pow2 {
        let rev = if bits == 0 {
            0
        } else {
            i.reverse_bits() >> (usize::BITS - bits)
        };
        if rev < n {
            out.push(rev);
        }
    }
    out
}

/// Computes target storyboard anchor count (`N = clamp(next_pow2(dur / step), min, max)`).
pub fn storyboard_count(duration: f64, density: StoryboardDensity) -> usize {
    if !duration.is_finite() || duration <= 0.0 {
        return 0;
    }
    let (step, min_c, max_c) = match density {
        StoryboardDensity::Compact => (20.0, 16usize, 48usize),
        StoryboardDensity::Standard => (10.0, 32usize, 96usize),
        StoryboardDensity::Dense => (5.0, 64usize, 160usize),
    };
    let raw = (duration / step).ceil().max(1.0) as usize;
    raw.next_power_of_two().clamp(min_c, max_c)
}

/// Quantizes `t` into a millisecond-capable seek bucket based on track width in physical px.
pub fn quantize_bucket(t: f64, duration: f64, track_width_px: f32) -> (i64, f64) {
    let dur = duration.max(0.01);
    let clamped_t = t.clamp(0.0, dur);
    let q = (dur / (track_width_px.max(1.0) as f64)).max(0.016);
    let bucket = (clamped_t / q).round() as i64;
    let qt = ((bucket as f64) * q).clamp(0.0, (dur - 0.015).max(0.0));
    (bucket, qt)
}

/// Computes even display-aspect preview dimensions fitting inside `max_long_side`.
pub fn preview_dims(display_w: u32, display_h: u32, max_long_side: u32) -> [u32; 2] {
    let w = display_w.max(2) as f64;
    let h = display_h.max(2) as f64;
    let long = w.max(h);
    let target = max_long_side.max(32) as f64;
    let scale = (target / long).min(1.0);
    let even = |v: f64| -> u32 { (((v * scale) / 2.0).round() as u32 * 2).max(2) };
    [even(w), even(h)]
}

fn hdr_transfer_name(info: &VideoInfo) -> &'static str {
    if info.color_transfer == "arib-std-b67" {
        "arib-std-b67"
    } else {
        "smpte2084"
    }
}

/// Builds a fast raw-`rgb24` single-frame preview `ffmpeg` command.
#[allow(clippy::too_many_arguments)]
pub fn build_preview_ffmpeg_cmd(
    path: &Path,
    t: f64,
    out_w: u32,
    out_h: u32,
    info: &VideoInfo,
    exact: bool,
    skip_nokey: bool,
    priority: ProcessPriority,
    allow_zscale: bool,
) -> Command {
    let mut cmd = ffmpeg::ffmpeg_with(priority);
    if exact {
        cmd.args([
            "-threads",
            "2",
            "-skip_loop_filter",
            "all",
            "-flags2",
            "fast",
        ]);
    } else {
        cmd.args(["-threads", "1"]);
        if skip_nokey {
            cmd.args(["-skip_frame", "nokey"]);
        }
        cmd.args(["-skip_loop_filter", "all", "-flags2", "fast", "-noaccurate_seek"]);
    }
    let seek_t = t.max(0.0);
    cmd.args(["-ss", &format!("{seek_t:.3}")])
        .arg("-i")
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-an",
            "-sn",
            "-dn",
            "-frames:v",
            "1",
            "-fps_mode",
            "passthrough",
        ]);

    let vf = if info.is_hdr && allow_zscale {
        let tin = hdr_transfer_name(info);
        format!(
            "scale={out_w}:{out_h}:flags=bilinear,zscale=pin=bt2020:min=bt2020nc:tin={tin}:rin=tv:t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=pc,format=rgb24"
        )
    } else {
        format!("scale={out_w}:{out_h}:flags=bilinear,format=rgb24")
    };

    cmd.args(["-vf", &vf, "-f", "rawvideo", "-"]);
    cmd
}

type ActiveKillers = Mutex<Vec<(u64, u64, ChildKiller)>>;

fn next_killer_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn push_killer(reg: &ActiveKillers, gen: u64, id: u64, killer: ChildKiller) {
    reg.lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((gen, id, killer));
}

fn remove_killer(reg: &ActiveKillers, id: u64) {
    reg.lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(_, kid, _)| *kid != id);
}

/// Decodes a single `rgb24` frame with watchdog + cancellation support.
pub fn decode_preview_rgb24(
    cmd: Command,
    out_w: u32,
    out_h: u32,
    deadline: Duration,
    cancel_check: &dyn Fn() -> bool,
    active_killers: Option<&ActiveKillers>,
    gen: u64,
) -> Result<Vec<u8>, String> {
    if cancel_check() {
        return Err("canceled".into());
    }
    let expected = (out_w as usize) * (out_h as usize) * 3;
    if expected == 0 {
        return Err("zero preview dimensions".into());
    }

    let (child, mut stdout) = ManagedChild::spawn(cmd).map_err(|e| e.to_string())?;
    let killer = child.killer();
    let kid = next_killer_id();
    if let Some(reg) = active_killers {
        push_killer(reg, gen, kid, killer.clone());
    }
    let _wd = Watchdog::global().arm(deadline, killer);

    let mut buf = vec![0u8; expected];
    let read_res = stdout.read_exact(&mut buf);

    if let Some(reg) = active_killers {
        remove_killer(reg, kid);
    }

    if cancel_check() {
        child.kill();
        return Err("canceled".into());
    }
    if child.was_killed() {
        return Err("preview timed out".into());
    }
    if let Err(e) = read_res {
        return Err(format!("read preview frame: {e}"));
    }
    let _ = child.wait();
    Ok(buf)
}

/// High-level single-frame FFmpeg preview decoder (HDR / non-MF fallback & bench).
#[allow(clippy::too_many_arguments)]
pub fn decode_preview_image(
    path: &Path,
    t: f64,
    max_long_side: u32,
    info: &VideoInfo,
    exact: bool,
    priority: ProcessPriority,
    allow_zscale: bool,
    timeout: Duration,
) -> Result<(ColorImage, bool), String> {
    let [w, h] = preview_dims(info.width, info.height, max_long_side);
    let never = || false;
    let try_one = |seek_t: f64, skip_nokey: bool, zscale: bool| {
        let cmd =
            build_preview_ffmpeg_cmd(path, seek_t, w, h, info, exact, skip_nokey, priority, zscale);
        decode_preview_rgb24(cmd, w, h, timeout, &never, None, 0)
    };

    let mut hdr_fb = false;
    let rgb = match try_one(t, true, allow_zscale) {
        Ok(b) => b,
        Err(_) if t > 1.2 => match try_one((t - 1.0).max(0.0), true, allow_zscale) {
            Ok(b) => b,
            Err(_) => match try_one(t, false, allow_zscale) {
                Ok(b) => b,
                Err(e) => {
                    if info.is_hdr && allow_zscale {
                        hdr_fb = true;
                        try_one(t, false, false).map_err(|_| e)?
                    } else {
                        return Err(e);
                    }
                }
            },
        },
        Err(e) => {
            if !exact {
                match try_one(t, false, allow_zscale) {
                    Ok(b) => b,
                    Err(e2) => {
                        if info.is_hdr && allow_zscale {
                            hdr_fb = true;
                            try_one(t, false, false).map_err(|_| e2)?
                        } else {
                            return Err(e);
                        }
                    }
                }
            } else if info.is_hdr && allow_zscale {
                hdr_fb = true;
                try_one(t, false, false).map_err(|_| e)?
            } else {
                return Err(e);
            }
        }
    };

    let ci = ColorImage::from_rgb([w as usize, h as usize], &rgb);
    Ok((ci, hdr_fb))
}

/// Probes keyframe packet timestamps in batched `ffprobe -read_intervals` calls.
pub fn probe_keyframe_pts_batch(
    path: &Path,
    times: &[f64],
    priority: ProcessPriority,
    timeout: Duration,
) -> Result<Vec<f64>, String> {
    if times.is_empty() {
        return Ok(Vec::new());
    }
    let mut intervals = String::with_capacity(times.len() * 14);
    for (idx, t) in times.iter().enumerate() {
        if idx > 0 {
            intervals.push(',');
        }
        let _ = write!(&mut intervals, "{:.3}%+#1", t.max(0.0));
    }

    let mut cmd = ffmpeg::ffprobe_with(priority);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-read_intervals",
        &intervals,
        "-show_entries",
        "packet=pts_time,flags",
        "-of",
        "csv=p=0",
    ])
    .arg(path);

    let out = ffmpeg::run_capture_with_timeout(cmd, timeout).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out);
    let mut pts_list = Vec::with_capacity(times.len());
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let first_col = trimmed.split(',').next().unwrap_or("");
        if let Ok(pts) = first_col.trim().parse::<f64>() {
            if pts.is_finite() && pts >= 0.0 {
                pts_list.push(pts);
            }
        }
    }
    Ok(pts_list)
}

#[derive(Clone)]
struct Tier0Job {
    gen: u64,
    pts: f64,
    path: PathBuf,
    info: VideoInfo,
    dims: [u32; 2],
    cache_dir: Option<PathBuf>,
}

struct SchedulerInner {
    queue: VecDeque<Tier0Job>,
    gen: u64,
    in_flight: usize,
    max_concurrent: usize,
    shutdown: bool,
}

struct Tier0Scheduler {
    lock: Mutex<SchedulerInner>,
    cv: Condvar,
}

impl Tier0Scheduler {
    fn new() -> Self {
        Self {
            lock: Mutex::new(SchedulerInner {
                queue: VecDeque::new(),
                gen: 0,
                in_flight: 0,
                max_concurrent: 0,
                shutdown: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn reset(&self, new_gen: u64, max_concurrent: usize) {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        g.gen = new_gen;
        g.queue.clear();
        g.max_concurrent = max_concurrent;
        self.cv.notify_all();
    }

    fn set_max_concurrent(&self, max_c: usize) {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if g.max_concurrent != max_c {
            g.max_concurrent = max_c;
            self.cv.notify_all();
        }
    }

    fn wait_allowed_for(&self, gen: u64) -> Option<usize> {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if g.shutdown || g.gen != gen {
                return None;
            }
            if g.max_concurrent > 0 {
                return Some(g.max_concurrent);
            }
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn push_batch(&self, gen: u64, jobs: Vec<Tier0Job>) {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if g.shutdown || g.gen != gen {
            return;
        }
        g.queue.extend(jobs);
        self.cv.notify_all();
    }

    fn take_blocking(&self) -> Option<Tier0Job> {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if g.shutdown {
                return None;
            }
            if g.in_flight < g.max_concurrent {
                if let Some(job) = g.queue.pop_front() {
                    if job.gen == g.gen {
                        g.in_flight += 1;
                        return Some(job);
                    }
                    continue;
                }
            }
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn finish_one(&self) {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        g.in_flight = g.in_flight.saturating_sub(1);
        self.cv.notify_all();
    }

    fn close(&self) {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        g.shutdown = true;
        g.queue.clear();
        self.cv.notify_all();
    }
}

#[derive(Clone)]
struct FreshJob {
    gen: u64,
    bucket: i64,
    t: f64,
    exact: bool,
    is_fine: bool,
    path: PathBuf,
    info: VideoInfo,
    long_side: u32,
}

enum ScrubEvent {
    Engine {
        gen: u64,
        engine: &'static str,
    },
    Tier0 {
        gen: u64,
        pts_ms: u32,
        texture: TextureHandle,
        hdr_fallback: bool,
    },
    Tier0Total {
        gen: u64,
        total: usize,
        unindexed: bool,
    },
    Tier1 {
        gen: u64,
        bucket: i64,
        pts: f64,
        texture: TextureHandle,
        size: [u32; 2],
        elapsed_ms: f32,
        hdr_fallback: bool,
    },
    Tier2 {
        gen: u64,
        bucket: i64,
        pts: f64,
        texture: TextureHandle,
        size: [u32; 2],
        hdr_fallback: bool,
    },
    Fine {
        gen: u64,
        bucket: i64,
        pts: f64,
        texture: TextureHandle,
        size: [u32; 2],
        elapsed_ms: f32,
    },
}

struct CachedTex {
    texture: TextureHandle,
    pts: f64,
    size: [u32; 2],
    last_used: u64,
}

fn fnv1a_128_hex(parts: &[&[u8]]) -> String {
    let mut h1 = 0xcbf2_9ce4_8422_2325u64;
    let mut h2 = 0xaf63_bd4c_8601_b7dfu64;
    for chunk in parts {
        for &b in *chunk {
            h1 ^= b as u64;
            h1 = h1.wrapping_mul(0x0100_0000_01b3);
            h2 ^= (b as u64).wrapping_add(0x9e37);
            h2 = h2.wrapping_mul(0x0100_0000_01b3);
        }
        h1 ^= 0xff;
        h2 ^= 0xff;
    }
    let mut hex = String::with_capacity(24);
    let _ = write!(&mut hex, "{h1:016x}{:08x}", (h2 >> 32) as u32);
    hex
}

fn cache_dir_for_video(path: &Path, info: &VideoInfo, dims: [u32; 2]) -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_CACHE_HOME"))
        .or_else(|| std::env::var_os("HOME"))?;
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let len_b = meta.len().to_le_bytes();
    let mt_b = mtime.to_le_bytes();
    let d0_b = dims[0].to_le_bytes();
    let d1_b = dims[1].to_le_bytes();
    let dur_b = (info.duration * 1000.0).round().to_bits().to_le_bytes();
    let p_str = path.to_string_lossy();
    let hex = fnv1a_128_hex(&[p_str.as_bytes(), &len_b, &mt_b, &d0_b, &d1_b, &dur_b]);
    Some(
        PathBuf::from(base)
            .join("fuwMediaReproducer")
            .join("scrub_cache")
            .join(hex),
    )
}

fn try_load_qoi_disk(cache_dir: &Path, pts_ms: u32) -> Option<(ColorImage, [u32; 2])> {
    let file = cache_dir.join(format!("{pts_ms}.qoi"));
    let bytes = fs::read(file).ok()?;
    let img = image::load_from_memory_with_format(&bytes, ImageFormat::Qoi).ok()?;
    let rgb = img.to_rgb8();
    let (w, h) = rgb.dimensions();
    Some((
        ColorImage::from_rgb([w as usize, h as usize], rgb.as_raw()),
        [w, h],
    ))
}

fn save_qoi_disk(cache_dir: &Path, pts_ms: u32, w: u32, h: u32, rgb: &[u8]) {
    if fs::create_dir_all(cache_dir).is_err() {
        return;
    }
    if let Some(img) = RgbImage::from_raw(w, h, rgb.to_vec()) {
        let tmp = cache_dir.join(format!("{pts_ms}.qoi.tmp"));
        let dst = cache_dir.join(format!("{pts_ms}.qoi"));
        if img.save_with_format(&tmp, ImageFormat::Qoi).is_ok() {
            let _ = fs::rename(&tmp, &dst);
        } else {
            let _ = fs::remove_file(&tmp);
        }
    }
}

/// Manages 3-tier non-blocking scrub preview generation and caching with lazy threads.
pub struct ScrubPreviewManager {
    ctx: egui::Context,
    generation: Arc<AtomicU64>,
    mf_failed_gen: Arc<AtomicU64>,
    tier0_sched: Arc<Tier0Scheduler>,
    mf_slot: Arc<LatestSlot<FreshJob>>,
    tier1_slot: Arc<LatestSlot<FreshJob>>,
    tier1_in_flight: Arc<Mutex<HashSet<(u64, i64)>>>,
    tier2_slot: Arc<LatestSlot<FreshJob>>,
    tier2_killer: Arc<Mutex<Option<(u64, ChildKiller)>>>,
    active_killers: Arc<ActiveKillers>,
    rx: Receiver<ScrubEvent>,
    tx: Sender<ScrubEvent>,
    mf_worker_started: bool,
    ffmpeg_workers_started: bool,
    workers: Vec<JoinHandle<()>>,

    current_path: Option<PathBuf>,
    current_info: Option<VideoInfo>,
    using_mf: bool,
    opened_at: Instant,
    tier0_delay: Duration,
    tier0_started: bool,
    low_queue_since: Option<Instant>,
    healthy_queue_since: Option<Instant>,
    paused_for_playback: bool,

    storyboard: BTreeMap<u32, TextureHandle>,
    storyboard_dims: [u32; 2],
    storyboard_total: usize,
    fresh_lru: HashMap<i64, CachedTex>,
    exact_lru: HashMap<i64, CachedTex>,
    fine_lru: HashMap<i64, CachedTex>,
    use_stamp: u64,

    dwell_anchor: Option<(i64, f64, Instant)>,
    last_tier2_req: Option<(i64, f64)>,
    last_fine_req: Option<(u64, i64)>,

    stats: ScrubStats,
    fresh_latencies: VecDeque<f32>,
}

impl ScrubPreviewManager {
    /// Constructs manager with ZERO spawned background threads until a video opens.
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = unbounded();
        Self {
            ctx: ctx.clone(),
            generation: Arc::new(AtomicU64::new(0)),
            mf_failed_gen: Arc::new(AtomicU64::new(0)),
            tier0_sched: Arc::new(Tier0Scheduler::new()),
            mf_slot: Arc::new(LatestSlot::new()),
            tier1_slot: Arc::new(LatestSlot::new()),
            tier1_in_flight: Arc::new(Mutex::new(HashSet::new())),
            tier2_slot: Arc::new(LatestSlot::new()),
            tier2_killer: Arc::new(Mutex::new(None)),
            active_killers: Arc::new(Mutex::new(Vec::new())),
            rx,
            tx,
            mf_worker_started: false,
            ffmpeg_workers_started: false,
            workers: Vec::new(),
            current_path: None,
            current_info: None,
            using_mf: false,
            opened_at: Instant::now(),
            tier0_delay: Duration::from_millis(150),
            tier0_started: false,
            low_queue_since: None,
            healthy_queue_since: None,
            paused_for_playback: false,
            storyboard: BTreeMap::new(),
            storyboard_dims: [STORYBOARD_LONG_SIDE, 90],
            storyboard_total: 0,
            fresh_lru: HashMap::new(),
            exact_lru: HashMap::new(),
            fine_lru: HashMap::new(),
            use_stamp: 0,
            dwell_anchor: None,
            last_tier2_req: None,
            last_fine_req: None,
            stats: ScrubStats {
                engine: "—",
                ..ScrubStats::default()
            },
            fresh_latencies: VecDeque::new(),
        }
    }

    fn ensure_mf_worker_started(&mut self) {
        if self.mf_worker_started {
            return;
        }
        self.mf_worker_started = true;
        let slot = self.mf_slot.clone();
        let gen_ref = self.generation.clone();
        let mf_failed = self.mf_failed_gen.clone();
        let fallback_t1 = self.tier1_slot.clone();
        let fallback_t2 = self.tier2_slot.clone();
        let ev_tx = self.tx.clone();
        let ui_ctx = self.ctx.clone();
        if let Ok(h) = thread::Builder::new()
            .name("fuw-scrub-mf".into())
            .spawn(move || {
                mf_hover_worker_loop(
                    slot,
                    gen_ref,
                    mf_failed,
                    fallback_t1,
                    fallback_t2,
                    ev_tx,
                    ui_ctx,
                );
            })
        {
            self.workers.push(h);
        }
    }

    fn ensure_ffmpeg_workers_started(&mut self) {
        if self.ffmpeg_workers_started {
            return;
        }
        self.ffmpeg_workers_started = true;

        for idx in 0..TIER0_MAX_WORKERS {
            let sched = self.tier0_sched.clone();
            let gen_ref = self.generation.clone();
            let active_k = self.active_killers.clone();
            let ev_tx = self.tx.clone();
            let ui_ctx = self.ctx.clone();
            if let Ok(h) = thread::Builder::new()
                .name(format!("fuw-scrub-t0-{idx}"))
                .spawn(move || {
                    tier0_worker_loop(sched, gen_ref, active_k, ev_tx, ui_ctx);
                })
            {
                self.workers.push(h);
            }
        }

        for idx in 0..2 {
            let slot = self.tier1_slot.clone();
            let in_f = self.tier1_in_flight.clone();
            let gen_ref = self.generation.clone();
            let active_k = self.active_killers.clone();
            let ev_tx = self.tx.clone();
            let ui_ctx = self.ctx.clone();
            if let Ok(h) = thread::Builder::new()
                .name(format!("fuw-scrub-t1-{idx}"))
                .spawn(move || {
                    tier1_worker_loop(slot, in_f, gen_ref, active_k, ev_tx, ui_ctx);
                })
            {
                self.workers.push(h);
            }
        }

        {
            let slot = self.tier2_slot.clone();
            let gen_ref = self.generation.clone();
            let t2_k = self.tier2_killer.clone();
            let ev_tx = self.tx.clone();
            let ui_ctx = self.ctx.clone();
            if let Ok(h) = thread::Builder::new()
                .name("fuw-scrub-t2".into())
                .spawn(move || {
                    tier2_worker_loop(slot, gen_ref, t2_k, ev_tx, ui_ctx);
                })
            {
                self.workers.push(h);
            }
        }
    }

    pub fn open_video(
        &mut self,
        path: PathBuf,
        info: &VideoInfo,
        opened_at: Instant,
        density: StoryboardDensity,
        disk_cache: bool,
    ) {
        self.open_video_with_delay(
            path,
            info,
            opened_at,
            density,
            disk_cache,
            Duration::from_millis(150),
        );
    }

    pub fn open_video_with_delay(
        &mut self,
        path: PathBuf,
        info: &VideoInfo,
        opened_at: Instant,
        density: StoryboardDensity,
        disk_cache: bool,
        tier0_delay: Duration,
    ) {
        self.clear();
        if info.duration <= 0.0 || info.width == 0 || info.height == 0 {
            return;
        }
        let want_mf = cfg!(windows) && !info.is_hdr;
        if !want_mf && !ffmpeg::available() {
            return;
        }

        let gen = self.generation.load(Ordering::SeqCst);
        let n = storyboard_count(info.duration, density);
        let dims = preview_dims(info.width, info.height, STORYBOARD_LONG_SIDE);

        self.current_path = Some(path.clone());
        self.current_info = Some(info.clone());
        self.using_mf = want_mf;
        self.opened_at = opened_at;
        self.tier0_delay = tier0_delay;
        self.tier0_started = tier0_delay.is_zero();
        self.storyboard_dims = dims;
        self.storyboard_total = n;
        self.stats.storyboard_total = n;
        self.stats.engine = if want_mf { "MF" } else { "FFmpeg" };

        if want_mf {
            self.ensure_mf_worker_started();
        }
        if !want_mf || ffmpeg::available() {
            // Keep FFmpeg threads lazy until either needed now (HDR) or MF fails.
            if !want_mf {
                self.ensure_ffmpeg_workers_started();
            }
        }

        if tier0_delay.is_zero() {
            self.tier0_sched.reset(gen, 4);
        } else {
            self.tier0_sched.reset(gen, 0);
        }

        let cache_dir = if disk_cache {
            cache_dir_for_video(&path, info, dims)
        } else {
            None
        };

        let gen_ref = self.generation.clone();
        let mf_failed = self.mf_failed_gen.clone();
        let sched = self.tier0_sched.clone();
        let active_k = self.active_killers.clone();
        let ev_tx = self.tx.clone();
        let ui_ctx = self.ctx.clone();
        let info_cl = info.clone();
        let _ = thread::Builder::new()
            .name("fuw-scrub-plan".into())
            .spawn(move || {
                plan_storyboard(
                    gen,
                    gen_ref,
                    mf_failed,
                    path,
                    info_cl,
                    want_mf,
                    n,
                    dims,
                    cache_dir,
                    sched,
                    active_k,
                    ev_tx,
                    ui_ctx,
                );
            });
    }

    /// Cancels all in-flight work for the current video and frees GPU textures.
    pub fn clear(&mut self) {
        let new_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.tier0_sched.reset(new_gen, 0);
        self.mf_slot.clear();
        self.tier1_slot.clear();
        self.tier2_slot.clear();
        self.tier1_in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();

        if let Some((_, killer)) = self
            .tier2_killer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            killer.kill();
        }
        let killers: Vec<ChildKiller> = self
            .active_killers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .map(|(_, _, k)| k)
            .collect();
        for k in killers {
            k.kill();
        }

        self.current_path = None;
        self.current_info = None;
        self.using_mf = false;
        self.tier0_started = false;
        self.low_queue_since = None;
        self.healthy_queue_since = None;
        self.paused_for_playback = false;
        self.storyboard.clear();
        self.storyboard_total = 0;
        self.fresh_lru.clear();
        self.exact_lru.clear();
        self.fine_lru.clear();
        self.dwell_anchor = None;
        self.last_tier2_req = None;
        self.last_fine_req = None;
        self.stats = ScrubStats {
            engine: "—",
            ..ScrubStats::default()
        };
        self.fresh_latencies.clear();
    }

    /// Advances worker results and enforces startup delay + playback back-pressure.
    pub fn poll(
        &mut self,
        playing: bool,
        scrubbing: bool,
        first_frame_at: Option<Instant>,
        queue_len: usize,
    ) {
        let active_gen = self.generation.load(Ordering::Relaxed);
        if self.using_mf && self.mf_failed_gen.load(Ordering::Relaxed) == active_gen {
            self.using_mf = false;
            self.stats.engine = "FFmpeg";
            if ffmpeg::available() {
                self.ensure_ffmpeg_workers_started();
            }
        }

        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                ScrubEvent::Engine { gen, engine } if gen == active_gen => {
                    self.stats.engine = engine;
                    if engine == "FFmpeg" {
                        self.using_mf = false;
                        if ffmpeg::available() {
                            self.ensure_ffmpeg_workers_started();
                        }
                    }
                }
                ScrubEvent::Tier0 {
                    gen,
                    pts_ms,
                    texture,
                    hdr_fallback,
                } if gen == active_gen => {
                    self.storyboard.insert(pts_ms, texture);
                    self.stats.storyboard_ready = self.storyboard.len();
                    if hdr_fallback {
                        self.stats.hdr_fallback = true;
                    }
                }
                ScrubEvent::Tier0Total {
                    gen,
                    total,
                    unindexed,
                } if gen == active_gen => {
                    self.storyboard_total = total;
                    self.stats.storyboard_total = total;
                    if unindexed {
                        self.stats.unindexed = true;
                    }
                }
                ScrubEvent::Tier1 {
                    gen,
                    bucket,
                    pts,
                    texture,
                    size,
                    elapsed_ms,
                    hdr_fallback,
                } if gen == active_gen => {
                    self.use_stamp += 1;
                    self.fresh_lru.insert(
                        bucket,
                        CachedTex {
                            texture,
                            pts,
                            size,
                            last_used: self.use_stamp,
                        },
                    );
                    self.evict_fresh();
                    self.record_fresh_latency(elapsed_ms);
                    if elapsed_ms > 1000.0 && !self.using_mf {
                        self.stats.unindexed = true;
                    }
                    if hdr_fallback {
                        self.stats.hdr_fallback = true;
                    }
                    self.stats.fresh_cached = self.fresh_lru.len();
                }
                ScrubEvent::Tier2 {
                    gen,
                    bucket,
                    pts,
                    texture,
                    size,
                    hdr_fallback,
                } if gen == active_gen => {
                    self.use_stamp += 1;
                    self.exact_lru.insert(
                        bucket,
                        CachedTex {
                            texture,
                            pts,
                            size,
                            last_used: self.use_stamp,
                        },
                    );
                    self.evict_exact();
                    if hdr_fallback {
                        self.stats.hdr_fallback = true;
                    }
                    self.stats.exact_cached = self.exact_lru.len();
                }
                ScrubEvent::Fine {
                    gen,
                    bucket,
                    pts,
                    texture,
                    size,
                    elapsed_ms,
                } if gen == active_gen => {
                    self.use_stamp += 1;
                    self.fine_lru.insert(
                        bucket,
                        CachedTex {
                            texture,
                            pts,
                            size,
                            last_used: self.use_stamp,
                        },
                    );
                    self.evict_fine();
                    self.record_fresh_latency(elapsed_ms);
                }
                _ => {}
            }
        }

        if self.current_info.is_none() {
            return;
        }

        let now = Instant::now();
        if !self.tier0_started {
            let ready_open = now.duration_since(self.opened_at) >= self.tier0_delay;
            let ready_frame = first_frame_at
                .map(|ff| now.duration_since(ff) >= Duration::from_millis(80))
                .unwrap_or(false);
            if ready_open && (ready_frame || now.duration_since(self.opened_at) >= Duration::from_secs(2)) {
                self.tier0_started = true;
            } else {
                self.tier0_sched.set_max_concurrent(0);
                return;
            }
        }

        if playing {
            if queue_len < 2 {
                self.healthy_queue_since = None;
                let low_since = *self.low_queue_since.get_or_insert(now);
                if now.duration_since(low_since) >= Duration::from_millis(100) {
                    self.paused_for_playback = true;
                }
            } else {
                self.low_queue_since = None;
                let healthy_since = *self.healthy_queue_since.get_or_insert(now);
                if self.paused_for_playback
                    && now.duration_since(healthy_since) >= Duration::from_secs(1)
                {
                    self.paused_for_playback = false;
                }
            }
        } else {
            self.low_queue_since = None;
            self.healthy_queue_since = None;
            self.paused_for_playback = false;
        }
        self.stats.paused_for_playback = self.paused_for_playback;

        let max_c = if self.paused_for_playback {
            0
        } else if scrubbing || (!self.using_mf && self.stats.fresh_p50_ms.is_some_and(|p| p > 250.0)) {
            1
        } else if playing {
            2
        } else {
            4
        };
        self.tier0_sched.set_max_concurrent(max_c);
    }

    fn record_fresh_latency(&mut self, ms: f32) {
        self.stats.last_fresh_ms = Some(ms);
        self.fresh_latencies.push_back(ms);
        while self.fresh_latencies.len() > 25 {
            self.fresh_latencies.pop_front();
        }
        let mut sorted: Vec<f32> = self.fresh_latencies.iter().copied().collect();
        sorted.sort_by(|a, b| a.total_cmp(b));
        if !sorted.is_empty() {
            self.stats.fresh_p50_ms = Some(sorted[sorted.len() / 2]);
        }
    }

    fn evict_fresh(&mut self) {
        while self.fresh_lru.len() > FRESH_LRU_MAX {
            if let Some(oldest) = self
                .fresh_lru
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| *k)
            {
                self.fresh_lru.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn evict_exact(&mut self) {
        while self.exact_lru.len() > EXACT_LRU_MAX {
            if let Some(oldest) = self
                .exact_lru
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| *k)
            {
                self.exact_lru.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn evict_fine(&mut self) {
        while self.fine_lru.len() > FINE_LRU_MAX {
            if let Some(oldest) = self
                .fine_lru
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| *k)
            {
                self.fine_lru.remove(&oldest);
            } else {
                break;
            }
        }
    }

    /// Looks up the best available preview tier for timestamp `t` and queues Tier 1
    /// (and Tier 2 after dwelling 35 ms MF / 100 ms FFmpeg).
    pub fn request(
        &mut self,
        t: f64,
        track_width_px: f32,
        card_long_side_px: u32,
    ) -> Option<PreviewFrame> {
        let path = self.current_path.as_ref()?.clone();
        let info = self.current_info.as_ref()?.clone();
        let dur = info.duration;
        if dur <= 0.0 {
            return None;
        }
        let gen = self.generation.load(Ordering::Relaxed);
        let active_mf =
            self.using_mf && self.mf_failed_gen.load(Ordering::Relaxed) != gen;
        let (bucket, qt) = quantize_bucket(t, dur, track_width_px);
        let clamped_t = t.clamp(0.0, (dur - 0.015).max(0.0));
        let long_side = card_long_side_px.clamp(220, 480);

        let dwell_ms = if active_mf {
            TIER2_DWELL_MS_MF
        } else {
            TIER2_DWELL_MS_FFMPEG
        };
        let now = Instant::now();
        let mut cancel_tier2 = false;
        let mut posted_exact = false;

        match self.dwell_anchor {
            Some((prev_b, prev_t, since))
                if (bucket - prev_b).abs() <= 1 && (clamped_t - prev_t).abs() <= 0.08 =>
            {
                let already_exact = self
                    .exact_lru
                    .get(&bucket)
                    .is_some_and(|e| (e.pts - clamped_t).abs() <= 0.035);
                let already_fresh = self
                    .fresh_lru
                    .get(&bucket)
                    .is_some_and(|e| (e.pts - clamped_t).abs() <= 0.025);
                let same_req = self
                    .last_tier2_req
                    .is_some_and(|(rb, rt)| rb == bucket && (rt - clamped_t).abs() <= 0.035);

                if now.duration_since(since) >= Duration::from_millis(dwell_ms)
                    && !same_req
                    && !already_exact
                    && !already_fresh
                {
                    self.last_tier2_req = Some((bucket, clamped_t));
                    let job = FreshJob {
                        gen,
                        bucket,
                        t: clamped_t,
                        exact: true,
                        is_fine: false,
                        path: path.clone(),
                        info: info.clone(),
                        long_side,
                    };
                    if active_mf {
                        self.mf_slot.post(job);
                        posted_exact = true;
                    } else if ffmpeg::available() {
                        self.ensure_ffmpeg_workers_started();
                        self.tier2_slot.post(job);
                        posted_exact = true;
                    }
                }
            }
            Some(_) => {
                cancel_tier2 = true;
                self.dwell_anchor = Some((bucket, clamped_t, now));
                self.last_tier2_req = None;
            }
            None => {
                self.dwell_anchor = Some((bucket, clamped_t, now));
                self.last_tier2_req = None;
            }
        }
        if cancel_tier2 && !active_mf {
            self.kill_tier2();
        }

        // Queue fast Tier 1 if bucket isn't cached (and we didn't just queue an exact job for it).
        if !posted_exact && !self.fresh_lru.contains_key(&bucket) {
            if active_mf {
                self.mf_slot.post(FreshJob {
                    gen,
                    bucket,
                    t: qt,
                    exact: false,
                    is_fine: false,
                    path,
                    info,
                    long_side,
                });
            } else if ffmpeg::available() {
                self.ensure_ffmpeg_workers_started();
                let inflight = self
                    .tier1_in_flight
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&(gen, bucket));
                if !inflight {
                    self.tier1_slot.post(FreshJob {
                        gen,
                        bucket,
                        t: qt,
                        exact: false,
                        is_fine: false,
                        path,
                        info,
                        long_side,
                    });
                }
            }
        }

        // Return best available tier: closest among Exact / Fresh -> nearest adjacent Fresh -> closest Storyboard.
        self.use_stamp += 1;
        let exact_hit = self.exact_lru.get(&bucket).map(|e| (e.pts - clamped_t).abs());
        let fresh_hit = self.fresh_lru.get(&bucket).map(|e| (e.pts - clamped_t).abs());
        if let (Some(ee), Some(fe)) = (exact_hit, fresh_hit) {
            if fe + 0.02 < ee {
                if let Some(e) = self.fresh_lru.get_mut(&bucket) {
                    e.last_used = self.use_stamp;
                    self.stats.tier1_hits += 1;
                    return Some(PreviewFrame {
                        texture: e.texture.clone(),
                        tier: PreviewTier::Fresh,
                        pts: e.pts,
                        size: e.size,
                    });
                }
            }
        }
        if let Some(e) = self.exact_lru.get_mut(&bucket) {
            e.last_used = self.use_stamp;
            self.stats.tier2_hits += 1;
            return Some(PreviewFrame {
                texture: e.texture.clone(),
                tier: PreviewTier::Exact,
                pts: e.pts,
                size: e.size,
            });
        }
        if let Some(e) = self.fresh_lru.get_mut(&bucket) {
            e.last_used = self.use_stamp;
            self.stats.tier1_hits += 1;
            return Some(PreviewFrame {
                texture: e.texture.clone(),
                tier: PreviewTier::Fresh,
                pts: e.pts,
                size: e.size,
            });
        }
        for adj in [bucket - 1, bucket + 1] {
            if let Some(e) = self.fresh_lru.get(&adj) {
                return Some(PreviewFrame {
                    texture: e.texture.clone(),
                    tier: PreviewTier::Fresh,
                    pts: e.pts,
                    size: e.size,
                });
            }
        }

        let target_ms = (clamped_t * 1000.0).round() as u32;
        if let Some((pts_ms, tex)) = self
            .nearest_storyboard(target_ms)
            .map(|(pm, tex)| (pm, tex.clone()))
        {
            self.stats.tier0_hits += 1;
            let sz = tex.resolution();
            return Some(PreviewFrame {
                texture: tex,
                tier: PreviewTier::Storyboard,
                pts: pts_ms as f64 / 1000.0,
                size: [sz[0] as u32, sz[1] as u32],
            });
        }

        None
    }

    fn nearest_storyboard(&self, target_ms: u32) -> Option<(u32, &TextureHandle)> {
        let floor = self.storyboard.range(..=target_ms).next_back();
        let ceil = self.storyboard.range(target_ms..).next();
        match (floor, ceil) {
            (Some((&pm1, t1)), Some((&pm2, t2))) => {
                if target_ms.saturating_sub(pm1) <= pm2.saturating_sub(target_ms) {
                    Some((pm1, t1))
                } else {
                    Some((pm2, t2))
                }
            }
            (Some((&pm, t)), None) | (None, Some((&pm, t))) => Some((pm, t)),
            (None, None) => None,
        }
    }

    /// Precision millisecond-by-millisecond scrub request for slow hold-and-drag across
    /// the video canvas or seek bar (60 Hz / `~16.7 ms` bucket granularity).
    pub fn request_fine_scrub(&mut self, t: f64, long_side_px: u32) -> Option<PreviewFrame> {
        let path = self.current_path.as_ref()?.clone();
        let info = self.current_info.as_ref()?.clone();
        let dur = info.duration;
        if dur <= 0.0 {
            return None;
        }
        let gen = self.generation.load(Ordering::Relaxed);
        let active_mf =
            self.using_mf && self.mf_failed_gen.load(Ordering::Relaxed) != gen;
        let clamped_t = t.clamp(0.0, (dur - 0.015).max(0.0));
        let fb = fine_bucket_of(clamped_t);
        let long_side = long_side_px.clamp(220, 960);

        let already_cached = self
            .fine_lru
            .get(&fb)
            .is_some_and(|e| (e.pts - clamped_t).abs() <= 0.022);
        if !already_cached && self.last_fine_req != Some((gen, fb)) {
            self.last_fine_req = Some((gen, fb));
            let job = FreshJob {
                gen,
                bucket: fb,
                t: clamped_t,
                exact: active_mf,
                is_fine: true,
                path,
                info,
                long_side,
            };
            if active_mf {
                self.mf_slot.post(job);
            } else if ffmpeg::available() {
                self.ensure_ffmpeg_workers_started();
                self.tier1_slot.post(job);
            }
        }

        self.use_stamp += 1;
        if let Some(e) = self.fine_lru.get_mut(&fb) {
            e.last_used = self.use_stamp;
            self.stats.tier2_hits += 1;
            return Some(PreviewFrame {
                texture: e.texture.clone(),
                tier: PreviewTier::Exact,
                pts: e.pts,
                size: e.size,
            });
        }

        if let Some((best_k, best_err)) = self
            .fine_lru
            .iter()
            .filter(|(&k, _)| (k - fb).abs() <= 10)
            .map(|(&k, e)| (k, (e.pts - clamped_t).abs()))
            .min_by(|a, b| a.1.total_cmp(&b.1))
        {
            if let Some(e) = self.fine_lru.get_mut(&best_k) {
                e.last_used = self.use_stamp;
                let tier = if best_err <= 0.035 {
                    self.stats.tier2_hits += 1;
                    PreviewTier::Exact
                } else {
                    self.stats.tier1_hits += 1;
                    PreviewTier::Fresh
                };
                return Some(PreviewFrame {
                    texture: e.texture.clone(),
                    tier,
                    pts: e.pts,
                    size: e.size,
                });
            }
        }

        if let Some((_, e)) = self
            .exact_lru
            .iter()
            .min_by(|a, b| (a.1.pts - clamped_t).abs().total_cmp(&(b.1.pts - clamped_t).abs()))
        {
            if (e.pts - clamped_t).abs() <= 0.25 {
                return Some(PreviewFrame {
                    texture: e.texture.clone(),
                    tier: PreviewTier::Exact,
                    pts: e.pts,
                    size: e.size,
                });
            }
        }
        if let Some((_, e)) = self
            .fresh_lru
            .iter()
            .min_by(|a, b| (a.1.pts - clamped_t).abs().total_cmp(&(b.1.pts - clamped_t).abs()))
        {
            if (e.pts - clamped_t).abs() <= 0.50 {
                return Some(PreviewFrame {
                    texture: e.texture.clone(),
                    tier: PreviewTier::Fresh,
                    pts: e.pts,
                    size: e.size,
                });
            }
        }

        let target_ms = (clamped_t * 1000.0).round() as u32;
        if let Some((pts_ms, tex)) = self
            .nearest_storyboard(target_ms)
            .map(|(pm, tex)| (pm, tex.clone()))
        {
            self.stats.tier0_hits += 1;
            let sz = tex.resolution();
            return Some(PreviewFrame {
                texture: tex,
                tier: PreviewTier::Storyboard,
                pts: pts_ms as f64 / 1000.0,
                size: [sz[0] as u32, sz[1] as u32],
            });
        }

        None
    }

    pub fn end_hover(&mut self) {
        self.dwell_anchor = None;
        self.last_tier2_req = None;
        self.last_fine_req = None;
        self.fine_lru.clear();
        self.tier2_slot.clear();
        self.kill_tier2();
    }

    fn kill_tier2(&self) {
        if let Some((_, killer)) = self
            .tier2_killer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            killer.kill();
        }
    }

    pub fn stats(&self) -> ScrubStats {
        self.stats.clone()
    }

    pub fn storyboard_fraction(&self) -> f32 {
        if self.storyboard_total == 0 {
            return 0.0;
        }
        (self.storyboard.len() as f32 / self.storyboard_total as f32).clamp(0.0, 1.0)
    }

    pub fn shutdown(&mut self) {
        self.clear();
        self.tier0_sched.close();
        self.mf_slot.close();
        self.tier1_slot.close();
        self.tier2_slot.close();
        for h in self.workers.drain(..) {
            let _ = h.join();
        }
    }
}

impl Drop for ScrubPreviewManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn mf_hover_worker_loop(
    slot: Arc<LatestSlot<FreshJob>>,
    generation: Arc<AtomicU64>,
    mf_failed: Arc<AtomicU64>,
    fallback_t1: Arc<LatestSlot<FreshJob>>,
    fallback_t2: Arc<LatestSlot<FreshJob>>,
    tx: Sender<ScrubEvent>,
    ctx: egui::Context,
) {
    let _guard = MfThreadGuard::new().ok();
    let mut cached_dec: Option<(u64, PathBuf, MfScrubDecoder, Instant)> = None;

    while let Some(opt_job) = slot.take_blocking_timeout(Duration::from_secs(2)) {
        let active_gen = generation.load(Ordering::Relaxed);
        if let Some((cg, _, _, last_used)) = &cached_dec {
            if *cg != active_gen || last_used.elapsed() > Duration::from_secs(MF_IDLE_DROP_SECS) {
                cached_dec = None;
            }
        }
        let Some(job) = opt_job else {
            continue;
        };
        if generation.load(Ordering::Relaxed) != job.gen
            || mf_failed.load(Ordering::Relaxed) == job.gen
        {
            continue;
        }

        let t0 = Instant::now();
        let need_open = cached_dec
            .as_ref()
            .is_none_or(|(cg, cp, _, _)| *cg != job.gen || cp != &job.path);
        if need_open {
            cached_dec = None;
            match MfScrubDecoder::open(&job.path) {
                Ok(dec) => {
                    cached_dec = Some((job.gen, job.path.clone(), dec, Instant::now()));
                }
                Err(_) => {
                    mf_failed.store(job.gen, Ordering::Relaxed);
                    let _ = tx.send(ScrubEvent::Engine {
                        gen: job.gen,
                        engine: "FFmpeg",
                    });
                    if job.exact {
                        fallback_t2.post(job);
                    } else {
                        fallback_t1.post(job);
                    }
                    ctx.request_repaint();
                    continue;
                }
            }
        }

        let Some((_, _, dec, last_used)) = cached_dec.as_mut() else {
            continue;
        };
        *last_used = Instant::now();

        let cancel_check = || {
            generation.load(Ordering::Relaxed) != job.gen || slot.has_pending()
        };

        match dec.decode_at(job.t, job.long_side, job.exact, &cancel_check) {
            Ok(frame) => {
                if generation.load(Ordering::Relaxed) != job.gen {
                    continue;
                }
                let ci = ColorImage::from_rgb(
                    [frame.width as usize, frame.height as usize],
                    &frame.rgb,
                );
                let tag = if job.is_fine {
                    "fine"
                } else if job.exact {
                    "t2"
                } else {
                    "t1"
                };
                let tex = ctx.load_texture(
                    format!("scrub-mf-{tag}-{}-{}", job.gen, job.bucket),
                    ci,
                    TextureOptions::LINEAR,
                );
                if job.is_fine {
                    let _ = tx.send(ScrubEvent::Fine {
                        gen: job.gen,
                        bucket: job.bucket,
                        pts: frame.pts,
                        texture: tex,
                        size: [frame.width, frame.height],
                        elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
                    });
                } else if job.exact {
                    let _ = tx.send(ScrubEvent::Tier2 {
                        gen: job.gen,
                        bucket: job.bucket,
                        pts: frame.pts,
                        texture: tex,
                        size: [frame.width, frame.height],
                        hdr_fallback: false,
                    });
                } else {
                    let _ = tx.send(ScrubEvent::Tier1 {
                        gen: job.gen,
                        bucket: job.bucket,
                        pts: frame.pts,
                        texture: tex,
                        size: [frame.width, frame.height],
                        elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
                        hdr_fallback: false,
                    });
                }
                ctx.request_repaint();
            }
            Err(e) if e == "canceled" => {}
            Err(_) => {
                cached_dec = None;
                mf_failed.store(job.gen, Ordering::Relaxed);
                let _ = tx.send(ScrubEvent::Engine {
                    gen: job.gen,
                    engine: "FFmpeg",
                });
                if job.exact {
                    fallback_t2.post(job);
                } else {
                    fallback_t1.post(job);
                }
                ctx.request_repaint();
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_storyboard(
    gen: u64,
    gen_ref: Arc<AtomicU64>,
    mf_failed: Arc<AtomicU64>,
    path: PathBuf,
    info: VideoInfo,
    want_mf: bool,
    n: usize,
    dims: [u32; 2],
    cache_dir: Option<PathBuf>,
    sched: Arc<Tier0Scheduler>,
    active_killers: Arc<ActiveKillers>,
    tx: Sender<ScrubEvent>,
    ctx: egui::Context,
) {
    if n == 0 || gen_ref.load(Ordering::Relaxed) != gen {
        return;
    }
    let dur = info.duration;
    let max_t = (dur - 0.15).max(0.0);
    let anchors: Vec<f64> = bit_reverse_order(n)
        .into_iter()
        .map(|idx| {
            if n <= 1 {
                0.0
            } else {
                (idx as f64 / (n - 1) as f64) * max_t
            }
        })
        .collect();

    let mut cached_buckets: HashSet<u32> = HashSet::new();
    if let Some(dir) = &cache_dir {
        if let Ok(entries) = fs::read_dir(dir) {
            for ent in entries.flatten() {
                if gen_ref.load(Ordering::Relaxed) != gen {
                    return;
                }
                let p = ent.path();
                if p.extension().and_then(|e| e.to_str()) == Some("qoi") {
                    if let Some(pts_ms) = p
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .and_then(|s| s.parse::<u32>().ok())
                    {
                        if let Some((ci, _)) = try_load_qoi_disk(dir, pts_ms) {
                            let tex = ctx.load_texture(
                                format!("scrub-t0-{gen}-{pts_ms}"),
                                ci,
                                TextureOptions::LINEAR,
                            );
                            let _ = tx.send(ScrubEvent::Tier0 {
                                gen,
                                pts_ms,
                                texture: tex,
                                hdr_fallback: false,
                            });
                            cached_buckets.insert(pts_ms / 150);
                        }
                    }
                }
            }
            ctx.request_repaint();
        }
    }

    // Fast in-process Media Foundation storyboard filling on Windows for SDR videos.
    if want_mf && mf_failed.load(Ordering::Relaxed) != gen {
        if let Ok(_guard) = MfThreadGuard::new() {
            if let Ok(mut dec) = MfScrubDecoder::open(&path) {
                let mut seen = cached_buckets.clone();
                let mut count = seen.len();
                let _ = tx.send(ScrubEvent::Tier0Total {
                    gen,
                    total: n.max(count),
                    unindexed: false,
                });
                let mut failed_decode = false;
                for &t in &anchors {
                    let Some(_max_c) = sched.wait_allowed_for(gen) else {
                        return;
                    };
                    if gen_ref.load(Ordering::Relaxed) != gen {
                        return;
                    }
                    let cancel_check = || gen_ref.load(Ordering::Relaxed) != gen;
                    match dec.decode_at(t, STORYBOARD_LONG_SIDE, false, &cancel_check) {
                        Ok(frame) => {
                            let pts_ms = (frame.pts.max(0.0) * 1000.0).round() as u32;
                            if seen.insert(pts_ms / 150) {
                                count += 1;
                                if let Some(dir) = &cache_dir {
                                    save_qoi_disk(
                                        dir,
                                        pts_ms,
                                        frame.width,
                                        frame.height,
                                        &frame.rgb,
                                    );
                                }
                                let ci = ColorImage::from_rgb(
                                    [frame.width as usize, frame.height as usize],
                                    &frame.rgb,
                                );
                                let tex = ctx.load_texture(
                                    format!("scrub-t0-{gen}-{pts_ms}"),
                                    ci,
                                    TextureOptions::LINEAR,
                                );
                                let _ = tx.send(ScrubEvent::Tier0 {
                                    gen,
                                    pts_ms,
                                    texture: tex,
                                    hdr_fallback: false,
                                });
                                ctx.request_repaint();
                            }
                        }
                        Err(_) => {
                            failed_decode = true;
                            break;
                        }
                    }
                }
                if !failed_decode {
                    if gen_ref.load(Ordering::Relaxed) == gen {
                        let _ = tx.send(ScrubEvent::Tier0Total {
                            gen,
                            total: count.max(1),
                            unindexed: false,
                        });
                        ctx.request_repaint();
                    }
                    return;
                }
            }
        }
        mf_failed.store(gen, Ordering::Relaxed);
        let _ = tx.send(ScrubEvent::Engine {
            gen,
            engine: "FFmpeg",
        });
        ctx.request_repaint();
    }

    if !ffmpeg::available() {
        return;
    }

    // FFmpeg fallback path (HDR10 or unsupported MF container): probe keyframe map + schedule Tier-0 workers.
    let split = anchors.len().min(32);
    let batch1 = &anchors[..split];
    let t0 = Instant::now();
    let res1 = probe_keyframe_pts_batch(
        &path,
        batch1,
        ProcessPriority::BelowNormal,
        Duration::from_millis(2000),
    );
    let elapsed1 = t0.elapsed();

    if gen_ref.load(Ordering::Relaxed) != gen {
        return;
    }

    let unindexed = match &res1 {
        Ok(pts) => elapsed1 > Duration::from_millis(1500) || (batch1.len() > 2 && pts.is_empty()),
        Err(_) => true,
    };

    if unindexed {
        let _ = tx.send(ScrubEvent::Tier0Total {
            gen,
            total: n,
            unindexed: true,
        });
        run_unindexed_sequential_pass(
            gen,
            &gen_ref,
            &path,
            &info,
            n,
            dims,
            cache_dir.as_deref(),
            &active_killers,
            &tx,
            &ctx,
        );
        return;
    }

    let mut seen_pts_q: HashSet<u32> = cached_buckets;
    let collect_unique = |resolved: Vec<f64>, seen: &mut HashSet<u32>| -> Vec<Tier0Job> {
        let mut jobs = Vec::with_capacity(resolved.len());
        for pts in resolved {
            let q = ((pts * 1000.0).round() as u32) / 150;
            if seen.insert(q) {
                jobs.push(Tier0Job {
                    gen,
                    pts,
                    path: path.clone(),
                    info: info.clone(),
                    dims,
                    cache_dir: cache_dir.clone(),
                });
            }
        }
        jobs
    };

    let jobs1 = collect_unique(res1.unwrap_or_default(), &mut seen_pts_q);
    let mut total_scheduled = seen_pts_q.len().max(1);
    sched.push_batch(gen, jobs1);

    for chunk in anchors[split..].chunks(64) {
        if gen_ref.load(Ordering::Relaxed) != gen {
            return;
        }
        let Ok(pts_vec) = probe_keyframe_pts_batch(
            &path,
            chunk,
            ProcessPriority::BelowNormal,
            Duration::from_millis(2500),
        ) else {
            break;
        };
        let jobs = collect_unique(pts_vec, &mut seen_pts_q);
        total_scheduled = seen_pts_q.len().max(1);
        sched.push_batch(gen, jobs);
    }

    if gen_ref.load(Ordering::Relaxed) == gen {
        let _ = tx.send(ScrubEvent::Tier0Total {
            gen,
            total: total_scheduled,
            unindexed: false,
        });
        ctx.request_repaint();
    }
}

#[allow(clippy::too_many_arguments)]
fn run_unindexed_sequential_pass(
    gen: u64,
    gen_ref: &Arc<AtomicU64>,
    path: &Path,
    info: &VideoInfo,
    n: usize,
    dims: [u32; 2],
    cache_dir: Option<&Path>,
    active_killers: &Arc<ActiveKillers>,
    tx: &Sender<ScrubEvent>,
    ctx: &egui::Context,
) {
    let step = (info.duration / (n.max(1) as f64)).max(1.0);
    let [w, h] = dims;
    let frame_bytes = (w as usize) * (h as usize) * 3;
    let mut cmd = ffmpeg::silent_command_with("ffmpeg", ProcessPriority::BelowNormal);
    cmd.args([
        "-hide_banner",
        "-nostdin",
        "-loglevel",
        "info",
        "-threads",
        "1",
        "-skip_frame",
        "nokey",
        "-i",
    ])
    .arg(path)
    .args([
        "-map",
        "0:v:0",
        "-an",
        "-sn",
        "-dn",
        "-fps_mode",
        "passthrough",
        "-vf",
        &format!(
            "select='isnan(prev_selected_t)+gte(t-prev_selected_t,{step:.2})',showinfo,scale={w}:{h}:flags=bilinear,format=rgb24"
        ),
        "-f",
        "rawvideo",
        "-",
    ]);

    let Ok((child, mut stdout, stderr)) = ManagedChild::spawn_with_stderr(cmd) else {
        return;
    };
    let killer = child.killer();
    let kid = next_killer_id();
    push_killer(active_killers, gen, kid, killer.clone());
    let _wd = Watchdog::global().arm(Duration::from_secs(90), killer);

    let (pts_tx, pts_rx) = unbounded::<f64>();
    let stderr_thread = thread::Builder::new()
        .name("fuw-scrub-showinfo".into())
        .spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                if let Some(after) = line.split("pts_time:").nth(1) {
                    let num_str: String = after
                        .chars()
                        .take_while(|c| c.is_ascii_digit() || *c == '.')
                        .collect();
                    if let Ok(pts) = num_str.parse::<f64>() {
                        let _ = pts_tx.send(pts);
                    }
                }
            }
        })
        .ok();

    let mut frame_idx = 0usize;
    let mut buf = vec![0u8; frame_bytes];
    while gen_ref.load(Ordering::Relaxed) == gen {
        if stdout.read_exact(&mut buf).is_err() {
            break;
        }
        let pts = pts_rx.try_recv().unwrap_or(frame_idx as f64 * step);
        let pts_ms = (pts.max(0.0) * 1000.0).round() as u32;
        if let Some(dir) = cache_dir {
            save_qoi_disk(dir, pts_ms, w, h, &buf);
        }
        let ci = ColorImage::from_rgb([w as usize, h as usize], &buf);
        let tex = ctx.load_texture(format!("scrub-t0-{gen}-{pts_ms}"), ci, TextureOptions::LINEAR);
        let _ = tx.send(ScrubEvent::Tier0 {
            gen,
            pts_ms,
            texture: tex,
            hdr_fallback: info.is_hdr,
        });
        ctx.request_repaint();
        frame_idx += 1;
    }
    child.kill();
    remove_killer(active_killers, kid);
    if let Some(h) = stderr_thread {
        let _ = h.join();
    }
}

fn tier0_worker_loop(
    sched: Arc<Tier0Scheduler>,
    generation: Arc<AtomicU64>,
    active_killers: Arc<ActiveKillers>,
    tx: Sender<ScrubEvent>,
    ctx: egui::Context,
) {
    while let Some(job) = sched.take_blocking() {
        let cancel_check = || generation.load(Ordering::Relaxed) != job.gen;
        if !cancel_check() {
            let [w, h] = job.dims;
            let pts_ms = (job.pts.max(0.0) * 1000.0).round() as u32;

            let try_decode = |zscale: bool| {
                let cmd = build_preview_ffmpeg_cmd(
                    &job.path,
                    job.pts,
                    w,
                    h,
                    &job.info,
                    false,
                    true,
                    ProcessPriority::BelowNormal,
                    zscale,
                );
                decode_preview_rgb24(
                    cmd,
                    w,
                    h,
                    Duration::from_secs(4),
                    &cancel_check,
                    Some(&active_killers),
                    job.gen,
                )
            };

            let mut hdr_fb = false;
            let rgb_res = match try_decode(job.info.is_hdr) {
                Ok(rgb) => Ok(rgb),
                Err(e) if job.info.is_hdr && !cancel_check() => {
                    hdr_fb = true;
                    try_decode(false).map_err(|_| e)
                }
                Err(e) => Err(e),
            };

            if let Ok(rgb) = rgb_res {
                if !cancel_check() {
                    if let Some(dir) = &job.cache_dir {
                        save_qoi_disk(dir, pts_ms, w, h, &rgb);
                    }
                    let ci = ColorImage::from_rgb([w as usize, h as usize], &rgb);
                    let tex = ctx.load_texture(
                        format!("scrub-t0-{}-{pts_ms}", job.gen),
                        ci,
                        TextureOptions::LINEAR,
                    );
                    let _ = tx.send(ScrubEvent::Tier0 {
                        gen: job.gen,
                        pts_ms,
                        texture: tex,
                        hdr_fallback: hdr_fb,
                    });
                    ctx.request_repaint();
                }
            }
        }
        sched.finish_one();
    }
}

fn tier1_worker_loop(
    slot: Arc<LatestSlot<FreshJob>>,
    in_flight: Arc<Mutex<HashSet<(u64, i64)>>>,
    generation: Arc<AtomicU64>,
    active_killers: Arc<ActiveKillers>,
    tx: Sender<ScrubEvent>,
    ctx: egui::Context,
) {
    while let Some(job) = slot.take_blocking() {
        let key = (job.gen, job.bucket);
        if !job.is_fine {
            let mut g = in_flight.lock().unwrap_or_else(|e| e.into_inner());
            if generation.load(Ordering::Relaxed) != job.gen || !g.insert(key) {
                continue;
            }
        }

        let t0 = Instant::now();
        let [w, h] = preview_dims(job.info.width, job.info.height, job.long_side);
        let cancel_check = || generation.load(Ordering::Relaxed) != job.gen;
        let timeout = if job.info.is_hdr {
            Duration::from_millis(2500)
        } else {
            Duration::from_millis(1500)
        };

        let run_one = |seek_t: f64, skip_nokey: bool, exact_seek: bool, zscale: bool| {
            let cmd = build_preview_ffmpeg_cmd(
                &job.path,
                seek_t,
                w,
                h,
                &job.info,
                exact_seek,
                skip_nokey,
                ProcessPriority::Normal,
                zscale,
            );
            decode_preview_rgb24(
                cmd,
                w,
                h,
                timeout,
                &cancel_check,
                Some(&active_killers),
                job.gen,
            )
        };

        let mut hdr_fb = false;
        let mut actual_t = job.t;
        let res = if job.is_fine {
            run_one(job.t, false, true, job.info.is_hdr).or_else(|e| {
                if job.info.is_hdr && !cancel_check() {
                    hdr_fb = true;
                    run_one(job.t, false, true, false).map_err(|_| e)
                } else {
                    Err(e)
                }
            })
        } else {
            match run_one(job.t, true, false, job.info.is_hdr) {
                Ok(rgb) => Ok(rgb),
                Err(_) if !cancel_check() && job.t > 1.2 => {
                    actual_t = (job.t - 1.0).max(0.0);
                    run_one(actual_t, true, false, job.info.is_hdr)
                }
                Err(_) if !cancel_check() => run_one(job.t, false, false, job.info.is_hdr)
                    .or_else(|e| {
                        if job.info.is_hdr && !cancel_check() {
                            hdr_fb = true;
                            run_one(job.t, false, false, false).map_err(|_| e)
                        } else {
                            Err(e)
                        }
                    }),
                Err(e) => Err(e),
            }
        };

        if !job.is_fine {
            in_flight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }

        if let Ok(rgb) = res {
            if !cancel_check() {
                let ci = ColorImage::from_rgb([w as usize, h as usize], &rgb);
                let tag = if job.is_fine { "fine" } else { "t1" };
                let tex = ctx.load_texture(
                    format!("scrub-{tag}-{}-{}", job.gen, job.bucket),
                    ci,
                    TextureOptions::LINEAR,
                );
                if job.is_fine {
                    let _ = tx.send(ScrubEvent::Fine {
                        gen: job.gen,
                        bucket: job.bucket,
                        pts: actual_t,
                        texture: tex,
                        size: [w, h],
                        elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
                    });
                } else {
                    let _ = tx.send(ScrubEvent::Tier1 {
                        gen: job.gen,
                        bucket: job.bucket,
                        pts: actual_t,
                        texture: tex,
                        size: [w, h],
                        elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
                        hdr_fallback: hdr_fb,
                    });
                }
                ctx.request_repaint();
            }
        }
    }
}

fn tier2_worker_loop(
    slot: Arc<LatestSlot<FreshJob>>,
    generation: Arc<AtomicU64>,
    tier2_killer: Arc<Mutex<Option<(u64, ChildKiller)>>>,
    tx: Sender<ScrubEvent>,
    ctx: egui::Context,
) {
    while let Some(job) = slot.take_blocking() {
        let cancel_check = || generation.load(Ordering::Relaxed) != job.gen;
        if cancel_check() {
            continue;
        }
        let [w, h] = preview_dims(job.info.width, job.info.height, job.long_side);
        let expected = (w as usize) * (h as usize) * 3;
        let mut hdr_fb = false;

        let try_exact = |zscale: bool| -> Result<Vec<u8>, String> {
            let cmd = build_preview_ffmpeg_cmd(
                &job.path,
                job.t,
                w,
                h,
                &job.info,
                true,
                false,
                ProcessPriority::Normal,
                zscale,
            );
            let (child, mut stdout) = ManagedChild::spawn(cmd).map_err(|e| e.to_string())?;
            let killer = child.killer();
            *tier2_killer.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((job.gen, killer.clone()));
            let _wd = Watchdog::global().arm(Duration::from_secs(5), killer.clone());
            let mut buf = vec![0u8; expected];
            let res = stdout.read_exact(&mut buf);
            {
                let mut g = tier2_killer.lock().unwrap_or_else(|e| e.into_inner());
                if g.as_ref().is_some_and(|(kg, _)| *kg == job.gen) {
                    *g = None;
                }
            }
            if cancel_check() || killer.was_killed() {
                child.kill();
                return Err("canceled".into());
            }
            res.map_err(|e| e.to_string())?;
            let _ = child.wait();
            Ok(buf)
        };

        let res = match try_exact(job.info.is_hdr) {
            Ok(rgb) => Ok(rgb),
            Err(e) if job.info.is_hdr && !cancel_check() && e != "canceled" => {
                hdr_fb = true;
                try_exact(false)
            }
            Err(e) => Err(e),
        };

        if let Ok(rgb) = res {
            if !cancel_check() {
                let ci = ColorImage::from_rgb([w as usize, h as usize], &rgb);
                let tex = ctx.load_texture(
                    format!("scrub-t2-{}-{}", job.gen, job.bucket),
                    ci,
                    TextureOptions::LINEAR,
                );
                let _ = tx.send(ScrubEvent::Tier2 {
                    gen: job.gen,
                    bucket: job.bucket,
                    pts: job.t,
                    texture: tex,
                    size: [w, h],
                    hdr_fallback: hdr_fb,
                });
                ctx.request_repaint();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_reverse_covers_all_indices_evenly() {
        let ord = bit_reverse_order(32);
        assert_eq!(ord.len(), 32);
        assert_eq!(ord[0], 0);
        assert_eq!(ord[1], 16);
        assert_eq!(ord[2], 8);
        assert_eq!(ord[3], 24);

        let mut seen = ord.clone();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 32);

        let non_p2 = bit_reverse_order(10);
        assert_eq!(non_p2.len(), 10);
        assert!(non_p2.iter().all(|&i| i < 10));
    }

    #[test]
    fn storyboard_count_and_bucket_math() {
        assert_eq!(storyboard_count(3600.0, StoryboardDensity::Standard), 96);
        assert_eq!(storyboard_count(180.0, StoryboardDensity::Standard), 32);
        assert_eq!(storyboard_count(3600.0, StoryboardDensity::Compact), 48);
        assert_eq!(storyboard_count(0.0, StoryboardDensity::Standard), 0);

        let (b1, q1) = quantize_bucket(10.1, 3600.0, 900.0);
        let (b2, q2) = quantize_bucket(10.9, 3600.0, 900.0);
        assert_eq!(b1, b2);
        assert!((q1 - q2).abs() < 1e-6);

        // Short clips support millisecond-scale (~16 ms) quantization precision.
        let (ba, _) = quantize_bucket(1.000, 10.0, 900.0);
        let (bb, _) = quantize_bucket(1.020, 10.0, 900.0);
        assert_ne!(ba, bb);

        assert_eq!(preview_dims(3840, 2160, 160), [160, 90]);
        assert_eq!(preview_dims(1080, 1920, 200), [112, 200]);
    }

    #[test]
    fn fine_bucket_resolves_millisecond_steps_and_clears_on_end() {
        assert_eq!(fine_bucket_of(0.0), 0);
        assert_ne!(fine_bucket_of(1.000), fine_bucket_of(1.020));
        let ctx = egui::Context::default();
        let mut mgr = ScrubPreviewManager::new(&ctx);
        let tex = ctx.load_texture("t", ColorImage::example(), TextureOptions::LINEAR);
        mgr.fine_lru.insert(
            fine_bucket_of(1.25),
            CachedTex {
                texture: tex,
                pts: 1.25,
                size: [64, 64],
                last_used: 1,
            },
        );
        mgr.end_hover();
        assert!(mgr.fine_lru.is_empty());
        assert_eq!(mgr.last_fine_req, None);
    }
}
