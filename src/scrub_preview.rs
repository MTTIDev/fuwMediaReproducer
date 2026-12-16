//! Hyper-fast 3-tier video scrub preview engine.
//!
//! * **Tier 0 (Storyboard — 0 ms perceived)**: Pre-warmed keyframe snapshots across
//!   the whole timeline (`BTreeMap<u32, TextureHandle>`), decoded in bit-reversed
//!   (van der Corput) order at `BELOW_NORMAL_PRIORITY_CLASS` with automatic
//!   playback back-pressure throttling so 4K playback never stutters.
//! * **Tier 1 (Fresh — ~42–100 ms)**: 2 latest-wins workers decoding the nearest
//!   keyframe at quantized track buckets (`LRU 48`), using single-threaded fast
//!   keyframe seek + raw `rgb24` pipe.
//! * **Tier 2 (Exact — ~210 ms)**: 1 cancellable dwell worker (triggers after the
//!   cursor stays within ±1 bucket for 250 ms) that performs frame-accurate decode
//!   and is killed immediately if the cursor moves away.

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
use sha2::{Digest, Sha256};

use crate::ffmpeg::{self, ChildKiller, ManagedChild, ProcessPriority, Watchdog};
use crate::mailbox::LatestSlot;
use crate::settings::StoryboardDensity;
use crate::video_player::VideoInfo;

const STORYBOARD_LONG_SIDE: u32 = 192;
const FRESH_LRU_MAX: usize = 48;
const EXACT_LRU_MAX: usize = 24;
const TIER2_DWELL_MS: u64 = 250;
const TIER0_MAX_WORKERS: usize = 4;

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
        StoryboardDensity::Compact => (20.0, 16usize, 64usize),
        StoryboardDensity::Standard => (10.0, 32usize, 256usize),
        StoryboardDensity::Dense => (5.0, 64usize, 256usize),
    };
    let raw = (duration / step).ceil().max(1.0) as usize;
    raw.next_power_of_two().clamp(min_c, max_c)
}

/// Quantizes `t` into a stable seek bucket based on track width in physical px.
pub fn quantize_bucket(t: f64, duration: f64, track_width_px: f32) -> (i64, f64) {
    let dur = duration.max(0.01);
    let clamped_t = t.clamp(0.0, dur);
    let q = (dur / (track_width_px.max(1.0) as f64)).max(0.25);
    let bucket = (clamped_t / q).round() as i64;
    let qt = ((bucket as f64) * q).clamp(0.0, (dur - 0.02).max(0.0));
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
///
/// Keyframe mode passes `-threads 1 -skip_frame nokey -skip_loop_filter all -flags2 fast
/// -noaccurate_seek` before `-ss`, scaling HDR before `zscale` + Hable tone mapping.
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
    if info.sar_corrected {
        // Pre-scale works smoothly on display aspect if SAR is folded in after autorotate.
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
/// Never holds the child mutex while blocked reading `stdout`.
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

/// High-level single-frame preview decoder (handles EOF retry, intra-refresh fallback,
/// and HDR `zscale` fallback cleanly).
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
/// Returns one resolved timestamp per input anchor (or stops early on timeout).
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
    path: PathBuf,
    info: VideoInfo,
    long_side: u32,
}

enum ScrubEvent {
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
}

struct CachedTex {
    texture: TextureHandle,
    pts: f64,
    size: [u32; 2],
    last_used: u64,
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
    let mut h = Sha256::new();
    h.update(path.to_string_lossy().as_bytes());
    h.update(meta.len().to_le_bytes());
    h.update(mtime.to_le_bytes());
    h.update(dims[0].to_le_bytes());
    h.update(dims[1].to_le_bytes());
    h.update((info.duration * 1000.0).round().to_bits().to_le_bytes());
    let digest = h.finalize();
    let mut hex = String::with_capacity(24);
    for b in &digest[..12] {
        let _ = write!(&mut hex, "{b:02x}");
    }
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

/// Manages 3-tier non-blocking scrub preview generation and caching.
pub struct ScrubPreviewManager {
    ctx: egui::Context,
    generation: Arc<AtomicU64>,
    tier0_sched: Arc<Tier0Scheduler>,
    tier1_slot: Arc<LatestSlot<FreshJob>>,
    tier1_in_flight: Arc<Mutex<HashSet<(u64, i64)>>>,
    tier2_slot: Arc<LatestSlot<FreshJob>>,
    tier2_killer: Arc<Mutex<Option<(u64, ChildKiller)>>>,
    active_killers: Arc<ActiveKillers>,
    rx: Receiver<ScrubEvent>,
    tx: Sender<ScrubEvent>,
    workers: Vec<JoinHandle<()>>,

    current_path: Option<PathBuf>,
    current_info: Option<VideoInfo>,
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
    use_stamp: u64,

    dwell_bucket: Option<(i64, Instant)>,
    last_tier2_req_bucket: Option<i64>,

    stats: ScrubStats,
    fresh_latencies: VecDeque<f32>,
}

impl ScrubPreviewManager {
    pub fn new(ctx: &egui::Context) -> Self {
        let generation = Arc::new(AtomicU64::new(0));
        let tier0_sched = Arc::new(Tier0Scheduler::new());
        let tier1_slot = Arc::new(LatestSlot::new());
        let tier1_in_flight = Arc::new(Mutex::new(HashSet::new()));
        let tier2_slot = Arc::new(LatestSlot::new());
        let tier2_killer = Arc::new(Mutex::new(None));
        let active_killers = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = unbounded();
        let mut workers = Vec::new();

        // 4 Tier-0 background storyboard workers.
        for idx in 0..TIER0_MAX_WORKERS {
            let sched = tier0_sched.clone();
            let gen_ref = generation.clone();
            let active_k = active_killers.clone();
            let ev_tx = tx.clone();
            let ui_ctx = ctx.clone();
            if let Ok(h) = thread::Builder::new()
                .name(format!("fuw-scrub-t0-{idx}"))
                .spawn(move || {
                    tier0_worker_loop(sched, gen_ref, active_k, ev_tx, ui_ctx);
                })
            {
                workers.push(h);
            }
        }

        // 2 Tier-1 fresh keyframe workers.
        for idx in 0..2 {
            let slot = tier1_slot.clone();
            let in_f = tier1_in_flight.clone();
            let gen_ref = generation.clone();
            let active_k = active_killers.clone();
            let ev_tx = tx.clone();
            let ui_ctx = ctx.clone();
            if let Ok(h) = thread::Builder::new()
                .name(format!("fuw-scrub-t1-{idx}"))
                .spawn(move || {
                    tier1_worker_loop(slot, in_f, gen_ref, active_k, ev_tx, ui_ctx);
                })
            {
                workers.push(h);
            }
        }

        // 1 Tier-2 exact dwell worker.
        {
            let slot = tier2_slot.clone();
            let gen_ref = generation.clone();
            let t2_k = tier2_killer.clone();
            let ev_tx = tx.clone();
            let ui_ctx = ctx.clone();
            if let Ok(h) = thread::Builder::new()
                .name("fuw-scrub-t2".into())
                .spawn(move || {
                    tier2_worker_loop(slot, gen_ref, t2_k, ev_tx, ui_ctx);
                })
            {
                workers.push(h);
            }
        }

        Self {
            ctx: ctx.clone(),
            generation,
            tier0_sched,
            tier1_slot,
            tier1_in_flight,
            tier2_slot,
            tier2_killer,
            active_killers,
            rx,
            tx,
            workers,
            current_path: None,
            current_info: None,
            opened_at: Instant::now(),
            tier0_delay: Duration::from_millis(1500),
            tier0_started: false,
            low_queue_since: None,
            healthy_queue_since: None,
            paused_for_playback: false,
            storyboard: BTreeMap::new(),
            storyboard_dims: [STORYBOARD_LONG_SIDE, 108],
            storyboard_total: 0,
            fresh_lru: HashMap::new(),
            exact_lru: HashMap::new(),
            use_stamp: 0,
            dwell_bucket: None,
            last_tier2_req_bucket: None,
            stats: ScrubStats::default(),
            fresh_latencies: VecDeque::new(),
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
            Duration::from_millis(1500),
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
        if !ffmpeg::available() || info.duration <= 0.0 || info.width == 0 || info.height == 0 {
            return;
        }
        let gen = self.generation.load(Ordering::SeqCst);
        let n = storyboard_count(info.duration, density);
        let dims = preview_dims(info.width, info.height, STORYBOARD_LONG_SIDE);

        self.current_path = Some(path.clone());
        self.current_info = Some(info.clone());
        self.opened_at = opened_at;
        self.tier0_delay = tier0_delay;
        self.tier0_started = tier0_delay.is_zero();
        self.storyboard_dims = dims;
        self.storyboard_total = n;
        self.stats.storyboard_total = n;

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
                    path,
                    info_cl,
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
        self.tier0_started = false;
        self.low_queue_since = None;
        self.healthy_queue_since = None;
        self.paused_for_playback = false;
        self.storyboard.clear();
        self.storyboard_total = 0;
        self.fresh_lru.clear();
        self.exact_lru.clear();
        self.dwell_bucket = None;
        self.last_tier2_req_bucket = None;
        self.stats = ScrubStats::default();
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
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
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
                    if elapsed_ms > 1000.0 {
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
                .map(|ff| now.duration_since(ff) >= Duration::from_millis(500))
                .unwrap_or(false);
            if ready_open && (ready_frame || now.duration_since(self.opened_at) >= Duration::from_secs(3)) {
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
        } else if scrubbing || self.stats.fresh_p50_ms.is_some_and(|p| p > 250.0) {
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

    /// Looks up the best available preview tier for timestamp `t` and queues Tier 1
    /// (and Tier 2 after dwelling 250 ms) asynchronously.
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
        let (bucket, qt) = quantize_bucket(t, dur, track_width_px);
        let long_side = card_long_side_px.clamp(256, 480);

        // Dwell tracker for Tier 2 exact seek.
        let now = Instant::now();
        let mut cancel_tier2 = false;
        match self.dwell_bucket {
            Some((prev_b, since)) if (bucket - prev_b).abs() <= 1 => {
                if now.duration_since(since) >= Duration::from_millis(TIER2_DWELL_MS)
                    && self.last_tier2_req_bucket != Some(bucket)
                    && !self.exact_lru.contains_key(&bucket)
                {
                    let already_close = self
                        .fresh_lru
                        .get(&bucket)
                        .is_some_and(|e| (e.pts - t).abs() <= 0.15);
                    if !already_close {
                        self.last_tier2_req_bucket = Some(bucket);
                        self.tier2_slot.post(FreshJob {
                            gen,
                            bucket,
                            t: t.clamp(0.0, (dur - 0.02).max(0.0)),
                            path: path.clone(),
                            info: info.clone(),
                            long_side,
                        });
                    }
                }
            }
            Some(_) => {
                cancel_tier2 = true;
                self.dwell_bucket = Some((bucket, now));
                self.last_tier2_req_bucket = None;
            }
            None => {
                self.dwell_bucket = Some((bucket, now));
                self.last_tier2_req_bucket = None;
            }
        }
        if cancel_tier2 {
            self.kill_tier2();
        }

        // Queue Tier 1 if not cached in fresh_lru or already in-flight for this bucket.
        if !self.fresh_lru.contains_key(&bucket) {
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
                    path,
                    info,
                    long_side,
                });
            }
        }

        // Return best available tier: Exact -> Fresh -> Storyboard floor/nearest.
        self.use_stamp += 1;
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
        // Check adjacent fresh bucket before falling back to storyboard.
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

        let target_ms = (t.clamp(0.0, dur) * 1000.0).round() as u32;
        if let Some((&pts_ms, tex)) = self
            .storyboard
            .range(..=target_ms)
            .next_back()
            .or_else(|| self.storyboard.iter().next())
        {
            self.stats.tier0_hits += 1;
            let sz = tex.resolution();
            return Some(PreviewFrame {
                texture: tex.clone(),
                tier: PreviewTier::Storyboard,
                pts: pts_ms as f64 / 1000.0,
                size: [sz[0] as u32, sz[1] as u32],
            });
        }

        None
    }

    pub fn end_hover(&mut self) {
        self.dwell_bucket = None;
        self.last_tier2_req_bucket = None;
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

#[allow(clippy::too_many_arguments)]
fn plan_storyboard(
    gen: u64,
    gen_ref: Arc<AtomicU64>,
    path: PathBuf,
    info: VideoInfo,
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

    // Optional disk QOI hydration (disabled by default for privacy).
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
                        if let Some((ci, _size)) = try_load_qoi_disk(dir, pts_ms) {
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

    // Batch 1 (first 32 anchors): probe real keyframe PTS + detect unindexed files.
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
        {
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

        let run_one = |seek_t: f64, skip_nokey: bool, zscale: bool| {
            let cmd = build_preview_ffmpeg_cmd(
                &job.path,
                seek_t,
                w,
                h,
                &job.info,
                false,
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
        let res = match run_one(job.t, true, job.info.is_hdr) {
            Ok(rgb) => Ok(rgb),
            Err(_) if !cancel_check() && job.t > 1.2 => {
                actual_t = (job.t - 1.0).max(0.0);
                run_one(actual_t, true, job.info.is_hdr)
            }
            Err(_) if !cancel_check() => run_one(job.t, false, job.info.is_hdr).or_else(|e| {
                if job.info.is_hdr && !cancel_check() {
                    hdr_fb = true;
                    run_one(job.t, false, false).map_err(|_| e)
                } else {
                    Err(e)
                }
            }),
            Err(e) => Err(e),
        };

        in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);

        if let Ok(rgb) = res {
            if !cancel_check() {
                let ci = ColorImage::from_rgb([w as usize, h as usize], &rgb);
                let tex = ctx.load_texture(
                    format!("scrub-t1-{}-{}", job.gen, job.bucket),
                    ci,
                    TextureOptions::LINEAR,
                );
                let _ = tx.send(ScrubEvent::Tier1 {
                    gen: job.gen,
                    bucket: job.bucket,
                    pts: actual_t,
                    texture: tex,
                    size: [w, h],
                    elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
                    hdr_fallback: hdr_fb,
                });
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
        assert_eq!(storyboard_count(3600.0, StoryboardDensity::Standard), 256);
        assert_eq!(storyboard_count(180.0, StoryboardDensity::Standard), 32);
        assert_eq!(storyboard_count(3600.0, StoryboardDensity::Compact), 64);
        assert_eq!(storyboard_count(0.0, StoryboardDensity::Standard), 0);

        let (b1, q1) = quantize_bucket(10.1, 3600.0, 900.0);
        let (b2, q2) = quantize_bucket(10.9, 3600.0, 900.0);
        // Step is max(3600 / 900 = 4.0s, 0.25s) -> both 10.1 and 10.9 quantize to bucket 3 (12.0s)
        assert_eq!(b1, b2);
        assert!((q1 - q2).abs() < 1e-6);

        assert_eq!(preview_dims(3840, 2160, 192), [192, 108]);
        assert_eq!(preview_dims(1080, 1920, 200), [112, 200]);
    }
}
