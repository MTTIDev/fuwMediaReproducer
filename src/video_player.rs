//! Local `ffmpeg` + `ffprobe` + `rodio` synchronised video player.
//!
//! * Video: an `ffmpeg` child decodes native-resolution planar `yuv420p` /
//!   `yuv444p` (or `rgba` for alpha streams) up to 4K (`4096` px) into a
//!   bounded channel — preserving exact colorimetry (BT.601 / BT.709 /
//!   BT.2020) and TV/Full range so our OpenGL shader performs Catmull-Rom
//!   chroma upsampling and color conversion on the GPU. HDR10/HLG streams are
//!   tone-mapped to SDR BT.709 via `zscale` + Hable.
//! * Audio: a second `ffmpeg` child outputs 48 kHz stereo `f32le` PCM
//!   (with `atempo` for speed changes) streamed into a custom
//!   [`rodio::Source`] played on a [`rodio::Player`].
//! * A master clock (audio sample consumption when audio is present, wall
//!   clock otherwise) drives frame presentation; late frames are dropped.
//! * Every child process is killed and reaped on `stop()` / `Drop`.

use std::io::Read;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::process::ChildStdout;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, SendTimeoutError, Sender, TryRecvError};
use eframe::egui;

use crate::ffmpeg::{self, ManagedChild};
use crate::i18n::Language;

/// Longest side of decoded video frames (supports native 1080p, 1440p, and 4K UHD).
pub const MAX_VIDEO_SIDE: u32 = 4096;
/// PCM sample rate produced by the audio decoder.
pub const AUDIO_RATE: u32 = 48_000;
/// PCM channel count produced by the audio decoder.
pub const AUDIO_CHANNELS: u16 = 2;
/// Available playback speeds.
pub const SPEEDS: [f32; 4] = [0.5, 1.0, 1.5, 2.0];

static NEXT_VIDEO_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_video_seq() -> u64 {
    NEXT_VIDEO_SEQ.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorMatrix {
    Bt601 = 0,
    #[default]
    Bt709 = 1,
    Bt2020 = 2,
}

impl ColorMatrix {
    pub fn label(self) -> &'static str {
        match self {
            ColorMatrix::Bt601 => "BT.601",
            ColorMatrix::Bt709 => "BT.709",
            ColorMatrix::Bt2020 => "BT.2020",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorRange {
    #[default]
    Limited = 0,
    Full = 1,
}

impl ColorRange {
    pub fn label(self, lang: Language) -> &'static str {
        match (self, lang) {
            (ColorRange::Limited, Language::En) => "Limited (TV)",
            (ColorRange::Limited, Language::Es) => "Limitado (TV)",
            (ColorRange::Full, Language::En) => "Full (PC)",
            (ColorRange::Full, Language::Es) => "Completo (PC)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FrameFormat {
    #[default]
    Yuv420p,
    Yuv444p,
    Rgba,
}

impl FrameFormat {
    pub fn ffmpeg_pix_fmt(self) -> &'static str {
        match self {
            FrameFormat::Yuv420p => "yuv420p",
            FrameFormat::Yuv444p => "yuv444p",
            FrameFormat::Rgba => "rgba",
        }
    }

    pub fn label(self) -> &'static str {
        self.ffmpeg_pix_fmt()
    }

    pub fn byte_len(self, w: u32, h: u32) -> usize {
        let px = (w as usize) * (h as usize);
        match self {
            FrameFormat::Yuv420p => {
                let cw = (w / 2).max(1) as usize;
                let ch = (h / 2).max(1) as usize;
                px + cw * ch * 2
            }
            FrameFormat::Yuv444p => px * 3,
            FrameFormat::Rgba => px * 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct VideoInfo {
    pub duration: f64,
    /// Display width (after container rotation metadata).
    pub width: u32,
    /// Display height (after container rotation metadata).
    pub height: u32,
    pub fps: f64,
    pub video_codec: String,
    pub audio_codec: Option<String>,
    pub has_audio: bool,
    pub format_name: String,
    pub bit_rate: Option<u64>,
    pub pix_fmt: String,
    pub color_space: String,
    pub color_transfer: String,
    pub color_primaries: String,
    pub color_range: String,
    pub matrix: ColorMatrix,
    pub range: ColorRange,
    pub is_hdr: bool,
    pub sar_corrected: bool,
    pub decode_format: FrameFormat,
}

fn parse_sar(s: &str) -> Option<(u32, u32)> {
    let mut it = s.split(':');
    let n: u32 = it.next()?.trim().parse().ok()?;
    let d: u32 = it.next()?.trim().parse().ok()?;
    if n == 0 || d == 0 || n == d {
        return None;
    }
    Some((n, d))
}

fn parse_rate(s: &str) -> Option<f64> {
    let mut it = s.split('/');
    let n: f64 = it.next()?.trim().parse().ok()?;
    let d: f64 = it.next().map(|d| d.trim().parse().ok()).unwrap_or(Some(1.0))?;
    if d == 0.0 {
        return None;
    }
    let r = n / d;
    (r.is_finite() && r > 0.0).then_some(r)
}

fn infer_matrix(color_space: &str, color_primaries: &str, w: u32, h: u32) -> ColorMatrix {
    match color_space {
        "bt709" => ColorMatrix::Bt709,
        "smpte170m" | "bt470bg" | "bt470m" | "fcc" | "smpte240m" => ColorMatrix::Bt601,
        "bt2020nc" | "bt2020c" | "bt2020" => ColorMatrix::Bt2020,
        _ => match color_primaries {
            "bt709" => ColorMatrix::Bt709,
            "smpte170m" | "bt470bg" | "bt470m" => ColorMatrix::Bt601,
            "bt2020" => ColorMatrix::Bt2020,
            _ => {
                if h < 720 && w < 1280 {
                    ColorMatrix::Bt601
                } else {
                    ColorMatrix::Bt709
                }
            }
        },
    }
}

fn choose_decode_format(pix_fmt: &str, is_hdr: bool) -> FrameFormat {
    if is_hdr {
        return FrameFormat::Yuv420p;
    }
    if pix_fmt.starts_with("yuva")
        || matches!(
            pix_fmt,
            "rgba" | "bgra" | "argb" | "abgr" | "rgba64le" | "pal8" | "ya8"
        )
    {
        FrameFormat::Rgba
    } else if pix_fmt.contains("444")
        || pix_fmt.starts_with("gbrp")
        || matches!(pix_fmt, "rgb24" | "bgr24" | "rgb48le")
    {
        FrameFormat::Yuv444p
    } else {
        FrameFormat::Yuv420p
    }
}

/// Parses `ffprobe -print_format json -show_format -show_streams` output.
pub fn parse_probe_json(json: &str) -> Result<VideoInfo, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let streams = v["streams"].as_array().cloned().unwrap_or_default();
    let video = streams
        .iter()
        .find(|s| {
            s["codec_type"] == "video" && s["disposition"]["attached_pic"].as_i64().unwrap_or(0) == 0
        })
        .ok_or("file does not contain a video stream")?;
    let audio = streams.iter().find(|s| s["codec_type"] == "audio");

    let mut width = video["width"].as_u64().unwrap_or(0) as u32;
    let mut height = video["height"].as_u64().unwrap_or(0) as u32;
    if width == 0 || height == 0 {
        return Err("unknown video dimensions".into());
    }

    // Apply non-square Sample Aspect Ratio (SAR) before rotation swap so display
    // dimensions reflect the true visual aspect ratio (e.g., anamorphic 720x480 16:9).
    let sar_corrected = if let Some((sn, sd)) = video["sample_aspect_ratio"]
        .as_str()
        .and_then(parse_sar)
    {
        let ratio = sn as f64 / sd as f64;
        if ratio > 1.005 {
            width = (((width as f64 * ratio) / 2.0).round() as u32 * 2).max(2);
            true
        } else if ratio < 0.995 {
            height = (((height as f64 / ratio) / 2.0).round() as u32 * 2).max(2);
            true
        } else {
            false
        }
    } else {
        false
    };

    // Rotation from side data (modern ffmpeg) or the legacy `rotate` tag.
    let mut rotation = video["tags"]["rotate"]
        .as_str()
        .and_then(|r| r.parse::<i64>().ok())
        .unwrap_or(0);
    if let Some(sd) = video["side_data_list"].as_array() {
        for d in sd {
            if let Some(r) = d["rotation"].as_i64() {
                rotation = r;
            } else if let Some(r) = d["rotation"].as_f64() {
                rotation = r as i64;
            }
        }
    }
    if rotation.rem_euclid(180) == 90 {
        std::mem::swap(&mut width, &mut height);
    }

    let fps = ["avg_frame_rate", "r_frame_rate"]
        .iter()
        .filter_map(|k| video[*k].as_str().and_then(parse_rate))
        .find(|r| *r >= 1.0 && *r <= 240.0)
        .unwrap_or(30.0);

    let num = |x: &serde_json::Value| -> Option<f64> {
        x.as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .or_else(|| x.as_f64())
    };
    let duration = num(&v["format"]["duration"])
        .or_else(|| num(&video["duration"]))
        .filter(|d| d.is_finite() && *d > 0.0)
        .unwrap_or(0.0);

    let pix_fmt = video["pix_fmt"]
        .as_str()
        .unwrap_or("yuv420p")
        .to_ascii_lowercase();
    let color_space = video["color_space"].as_str().unwrap_or("").to_ascii_lowercase();
    let color_transfer = video["color_transfer"]
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    let color_primaries = video["color_primaries"]
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    let color_range = video["color_range"].as_str().unwrap_or("").to_ascii_lowercase();

    let is_hdr = matches!(color_transfer.as_str(), "smpte2084" | "arib-std-b67");
    let decode_format = choose_decode_format(&pix_fmt, is_hdr);
    let range = if is_hdr {
        ColorRange::Limited
    } else if color_range == "pc" || color_range == "jpeg" || pix_fmt.starts_with("yuvj") {
        ColorRange::Full
    } else {
        ColorRange::Limited
    };
    let matrix = if is_hdr {
        ColorMatrix::Bt709
    } else {
        infer_matrix(&color_space, &color_primaries, width, height)
    };

    Ok(VideoInfo {
        duration,
        width,
        height,
        fps,
        video_codec: video["codec_name"].as_str().unwrap_or("?").to_string(),
        audio_codec: audio.and_then(|a| a["codec_name"].as_str().map(str::to_string)),
        has_audio: audio.is_some(),
        format_name: v["format"]["format_long_name"]
            .as_str()
            .or_else(|| v["format"]["format_name"].as_str())
            .unwrap_or("")
            .to_string(),
        bit_rate: v["format"]["bit_rate"].as_str().and_then(|s| s.parse().ok()),
        pix_fmt,
        color_space,
        color_transfer,
        color_primaries,
        color_range,
        matrix,
        range,
        is_hdr,
        sar_corrected,
        decode_format,
    })
}

/// Probes a video with `ffprobe` (no console window).
pub fn probe(path: &Path) -> Result<VideoInfo, String> {
    if !ffmpeg::available() {
        return Err("FFmpeg/FFprobe not found in PATH".into());
    }
    let mut cmd = ffmpeg::ffprobe();
    cmd.args([
        "-v",
        "quiet",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ])
    .arg(path);
    let out = ffmpeg::run_capture(cmd).map_err(|e| format!("ffprobe: {e}"))?;
    parse_probe_json(&String::from_utf8_lossy(&out))
}

/// Output frame size: capped at [`MAX_VIDEO_SIDE`] on the longest side,
/// aspect ratio preserved, both dimensions even.
pub fn output_size(width: u32, height: u32) -> (u32, u32) {
    let (w, h) = (width.max(2) as f64, height.max(2) as f64);
    let scale = (MAX_VIDEO_SIDE as f64 / w.max(h)).min(1.0);
    let even = |v: f64| -> u32 { (((v * scale) / 2.0).round() as u32 * 2).max(2) };
    (even(w), even(h))
}

/// A decoded video frame ready for GPU upload & presentation.
#[derive(Clone)]
pub struct VideoFrame {
    pub seq: u64,
    pub pts: f64,
    pub width: u32,
    pub height: u32,
    pub format: FrameFormat,
    pub matrix: ColorMatrix,
    pub range: ColorRange,
    pub data: Arc<Vec<u8>>,
}

fn video_command(path: &Path, start: f64, w: u32, h: u32, info: &VideoInfo) -> std::process::Command {
    let mut cmd = ffmpeg::ffmpeg();
    if start > 0.0 {
        cmd.args(["-ss", &format!("{start:.3}")]);
    }
    cmd.arg("-i").arg(path).args(["-an", "-sn", "-dn"]);

    let mut vf_parts = vec![format!("fps={:.6}", info.fps)];

    if info.is_hdr {
        let tin = if info.color_transfer == "arib-std-b67" {
            "arib-std-b67"
        } else {
            "smpte2084"
        };
        vf_parts.push(format!(
            "zscale=pin=bt2020:min=bt2020nc:tin={tin}:rin=tv:p=bt2020:m=bt2020nc:t=linear:npl=100,\
             format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv"
        ));
    }

    if w != info.width || h != info.height || info.sar_corrected {
        vf_parts.push(format!(
            "scale={w}:{h}:flags=lanczos+accurate_rnd+full_chroma_int+full_chroma_inp,setsar=1"
        ));
    }

    cmd.args([
        "-vf",
        &vf_parts.join(","),
        "-sws_flags",
        "lanczos+accurate_rnd+full_chroma_int+full_chroma_inp",
        "-sws_dither",
        "ed",
        "-pix_fmt",
        info.decode_format.ffmpeg_pix_fmt(),
        "-f",
        "rawvideo",
        "-",
    ]);
    cmd
}

/// Decodes a single RGBA frame at `t` seconds (used by tests / diagnostics).
pub fn decode_frame_at(path: &Path, t: f64, w: u32, h: u32) -> Result<Vec<u8>, String> {
    let mut cmd = ffmpeg::ffmpeg();
    cmd.args(["-ss", &format!("{t:.3}")]).arg("-i").arg(path).args([
        "-frames:v",
        "1",
        "-an",
        "-vf",
        &format!("scale={w}:{h}:flags=lanczos+accurate_rnd+full_chroma_int+full_chroma_inp"),
        "-pix_fmt",
        "rgba",
        "-f",
        "rawvideo",
        "-",
    ]);
    let data = ffmpeg::run_capture(cmd).map_err(|e| e.to_string())?;
    if data.len() != (w * h * 4) as usize {
        return Err(format!("unexpected frame size: {}", data.len()));
    }
    Ok(data)
}

/// Decodes a single planar `yuv420p` frame at `t` seconds (used by tests / diagnostics).
pub fn decode_yuv420_frame_at(path: &Path, t: f64, w: u32, h: u32) -> Result<Vec<u8>, String> {
    let mut cmd = ffmpeg::ffmpeg();
    cmd.args(["-ss", &format!("{t:.3}")]).arg("-i").arg(path).args([
        "-frames:v",
        "1",
        "-an",
        "-vf",
        &format!("scale={w}:{h}:flags=lanczos+accurate_rnd+full_chroma_int+full_chroma_inp"),
        "-pix_fmt",
        "yuv420p",
        "-f",
        "rawvideo",
        "-",
    ]);
    let data = ffmpeg::run_capture(cmd).map_err(|e| e.to_string())?;
    let expected = FrameFormat::Yuv420p.byte_len(w, h);
    if data.len() != expected {
        return Err(format!("unexpected YUV size: {} (expected {expected})", data.len()));
    }
    Ok(data)
}

/// Sends with a timeout loop so the thread exits promptly when stopped.
fn send_or_stop<T>(tx: &Sender<T>, mut item: T, stop: &AtomicBool) -> bool {
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        match tx.send_timeout(item, Duration::from_millis(50)) {
            Ok(()) => return true,
            Err(SendTimeoutError::Timeout(i)) => item = i,
            Err(SendTimeoutError::Disconnected(_)) => return false,
        }
    }
}

struct VideoStream {
    child: Option<ManagedChild>,
    rx: Option<Receiver<VideoFrame>>,
    recycle_tx: Sender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl VideoStream {
    fn spawn(path: &Path, start: f64, w: u32, h: u32, info: &VideoInfo) -> Result<Self, String> {
        let (child, mut stdout): (ManagedChild, ChildStdout) =
            ManagedChild::spawn(video_command(path, start, w, h, info))
                .map_err(|e| e.to_string())?;
        let (tx, rx) = bounded::<VideoFrame>(3);
        let (recycle_tx, recycle_rx) = bounded::<Vec<u8>>(5);
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let format = info.decode_format;
        let matrix = info.matrix;
        let range = info.range;
        let fps = info.fps;
        let frame_bytes = format.byte_len(w, h);
        let thread = thread::Builder::new()
            .name("fuw-video-dec".into())
            .spawn(move || {
                let mut n: u64 = 0;
                loop {
                    let mut buf = recycle_rx.try_recv().unwrap_or_default();
                    if buf.len() != frame_bytes {
                        buf.resize(frame_bytes, 0);
                    }
                    if stdout.read_exact(&mut buf).is_err() {
                        break;
                    }
                    let frame = VideoFrame {
                        seq: next_video_seq(),
                        pts: start + n as f64 / fps,
                        width: w,
                        height: h,
                        format,
                        matrix,
                        range,
                        data: Arc::new(buf),
                    };
                    n += 1;
                    if !send_or_stop(&tx, frame, &stop2) {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            child: Some(child),
            rx: Some(rx),
            recycle_tx,
            stop,
            thread: Some(thread),
        })
    }

    fn rx(&self) -> &Receiver<VideoFrame> {
        self.rx.as_ref().expect("receiver lives until drop")
    }
}

impl Drop for VideoStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.rx.take();
        if let Some(c) = self.child.take() {
            drop(c); // kill + wait
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Streaming PCM source fed by the audio decoder thread.
struct PcmSource {
    rx: Receiver<Vec<f32>>,
    buf: Vec<f32>,
    pos: usize,
    consumed: Arc<AtomicU64>,
    done: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl Iterator for PcmSource {
    type Item = rodio::Sample;

    fn next(&mut self) -> Option<Self::Item> {
        if self.stop.load(Ordering::Relaxed) {
            return None;
        }
        if self.pos >= self.buf.len() {
            match self.rx.try_recv() {
                Ok(b) => {
                    self.buf = b;
                    self.pos = 0;
                    if self.buf.is_empty() {
                        return Some(0.0);
                    }
                }
                // Underrun: emit silence without advancing the clock.
                Err(TryRecvError::Empty) => return Some(0.0),
                Err(TryRecvError::Disconnected) => {
                    self.done.store(true, Ordering::SeqCst);
                    return None;
                }
            }
        }
        let s = self.buf[self.pos];
        self.pos += 1;
        self.consumed.fetch_add(1, Ordering::Relaxed);
        Some(s)
    }
}

impl rodio::Source for PcmSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        NonZero::new(AUDIO_CHANNELS).expect("non-zero")
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        NonZero::new(AUDIO_RATE).expect("non-zero")
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

struct AudioStream {
    child: Option<ManagedChild>,
    player: rodio::Player,
    consumed: Arc<AtomicU64>,
    done: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioStream {
    fn spawn(path: &Path, start: f64, speed: f32, mixer: &rodio::mixer::Mixer) -> Result<Self, String> {
        let mut cmd = ffmpeg::ffmpeg();
        if start > 0.0 {
            cmd.args(["-ss", &format!("{start:.3}")]);
        }
        cmd.arg("-i").arg(path).args(["-vn", "-sn", "-dn"]);
        if (speed - 1.0).abs() > f32::EPSILON {
            cmd.args(["-af", &format!("atempo={speed:.3}")]);
        }
        cmd.args([
            "-ac",
            &AUDIO_CHANNELS.to_string(),
            "-ar",
            &AUDIO_RATE.to_string(),
            "-f",
            "f32le",
            "-",
        ]);
        let (child, mut stdout) = ManagedChild::spawn(cmd).map_err(|e| e.to_string())?;
        let (tx, rx) = bounded::<Vec<f32>>(32);
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let thread = thread::Builder::new()
            .name("fuw-audio-dec".into())
            .spawn(move || {
                let mut raw = vec![0u8; 16 * 1024];
                let mut carry: Vec<u8> = Vec::with_capacity(4);
                loop {
                    let n = match stdout.read(&mut raw) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    let mut bytes = std::mem::take(&mut carry);
                    bytes.extend_from_slice(&raw[..n]);
                    let whole = bytes.len() / 4 * 4;
                    let (chunks, _) = bytes[..whole].as_chunks::<4>();
                    let samples: Vec<f32> = chunks
                        .iter()
                        .map(|&c| f32::from_le_bytes(c))
                        .collect();
                    carry.extend_from_slice(&bytes[whole..]);
                    if !send_or_stop(&tx, samples, &stop2) {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let consumed = Arc::new(AtomicU64::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let player = rodio::Player::connect_new(mixer);
        player.pause();
        player.append(PcmSource {
            rx,
            buf: Vec::new(),
            pos: 0,
            consumed: consumed.clone(),
            done: done.clone(),
            stop: stop.clone(),
        });
        Ok(Self {
            child: Some(child),
            player,
            consumed,
            done,
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for AudioStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.player.stop();
        if let Some(c) = self.child.take() {
            drop(c); // kill + wait
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Master playback clock.
struct Clock {
    base: f64,
    started: Option<Instant>,
    speed: f64,
    audio: Option<(Arc<AtomicU64>, Arc<AtomicBool>)>,
    last_consumed: u64,
    last_change: Instant,
}

impl Clock {
    fn new(base: f64, speed: f64) -> Self {
        Self {
            base,
            started: None,
            speed,
            audio: None,
            last_consumed: 0,
            last_change: Instant::now(),
        }
    }

    fn audio_pos(&self, consumed: u64) -> f64 {
        let frames = consumed as f64 / AUDIO_CHANNELS as f64;
        self.base + frames / AUDIO_RATE as f64 * self.speed
    }

    fn now(&mut self, playing: bool) -> f64 {
        if let Some((consumed, done)) = &self.audio {
            let c = consumed.load(Ordering::Relaxed);
            if c != self.last_consumed {
                self.last_consumed = c;
                self.last_change = Instant::now();
            }
            let stalled = playing && self.last_change.elapsed() > Duration::from_millis(1500);
            if !done.load(Ordering::SeqCst) && !stalled {
                return self.audio_pos(c);
            }
            let pos = self.audio_pos(c);
            self.audio = None;
            self.base = pos;
            self.started = playing.then(Instant::now);
        }
        match self.started {
            Some(t) => self.base + t.elapsed().as_secs_f64() * self.speed,
            None => self.base,
        }
    }

    fn pause(&mut self) {
        if self.audio.is_none() {
            self.base = self.now(false);
            self.started = None;
        }
    }

    fn resume(&mut self) {
        self.last_change = Instant::now();
        if self.audio.is_none() && self.started.is_none() {
            self.started = Some(Instant::now());
        }
    }
}

/// Player state machine.
pub struct VideoPlayer {
    pub path: PathBuf,
    probe_rx: Option<Receiver<Result<VideoInfo, String>>>,
    pub info: Option<VideoInfo>,
    pub error: Option<String>,
    out_size: [u32; 2],
    current_frame: Option<VideoFrame>,
    video: Option<VideoStream>,
    audio: Option<AudioStream>,
    mixer: Option<rodio::mixer::Mixer>,
    clock: Clock,
    playing: bool,
    pending: Option<VideoFrame>,
    current_pts: f64,
    stream_eof: bool,
    finished: bool,
    need_preview: bool,
    resync_on_play: bool,
    pub autoplay: bool,
    pub speed: f32,
    pub volume: f32,
    pub muted: bool,
    pub looping: bool,
    opened_at: Instant,
    first_frame_at: Option<Instant>,
    late_frames: u64,
}

impl VideoPlayer {
    /// Starts probing `path` in the background. Playback begins
    /// automatically once probing finishes if `autoplay` is set.
    pub fn new(path: &Path, mixer: Option<rodio::mixer::Mixer>, autoplay: bool) -> Self {
        let (tx, rx) = bounded(1);
        let p = path.to_path_buf();
        let _ = thread::Builder::new()
            .name("fuw-probe".into())
            .spawn(move || {
                let _ = tx.send(probe(&p));
            });
        Self::new_with_probe(path, rx, mixer, autoplay)
    }

    /// Creates a player from an already-running `ffprobe` receiver (e.g., pre-window launch).
    pub fn new_with_probe(
        path: &Path,
        probe_rx: Receiver<Result<VideoInfo, String>>,
        mixer: Option<rodio::mixer::Mixer>,
        autoplay: bool,
    ) -> Self {
        Self {
            path: path.to_path_buf(),
            probe_rx: Some(probe_rx),
            info: None,
            error: None,
            out_size: [0, 0],
            current_frame: None,
            video: None,
            audio: None,
            mixer,
            clock: Clock::new(0.0, 1.0),
            playing: false,
            pending: None,
            current_pts: 0.0,
            stream_eof: false,
            finished: false,
            need_preview: false,
            resync_on_play: false,
            autoplay,
            speed: 1.0,
            volume: 1.0,
            muted: false,
            looping: false,
            opened_at: Instant::now(),
            first_frame_at: None,
            late_frames: 0,
        }
    }

    /// Attaches a lazily opened audio mixer; if the video stream already started
    /// without audio, starts the audio stream synced to the current clock.
    pub fn attach_mixer(&mut self, mixer: rodio::mixer::Mixer) {
        self.mixer = Some(mixer.clone());
        if self.audio.is_none() && self.video.is_some() {
            if let Some(info) = &self.info {
                if info.has_audio {
                    let pos = self.clock.now(self.playing);
                    if let Ok(a) = AudioStream::spawn(&self.path, pos, self.speed, &mixer) {
                        a.player.set_volume(self.effective_volume());
                        self.clock = Clock::new(pos, self.speed as f64);
                        self.clock.audio = Some((a.consumed.clone(), a.done.clone()));
                        if self.playing {
                            a.player.play();
                            self.clock.resume();
                        }
                        self.audio = Some(a);
                    }
                }
            }
        }
    }

    fn recycle_frame(&self, frame: VideoFrame) {
        if let Some(v) = &self.video {
            if let Ok(buf) = Arc::try_unwrap(frame.data) {
                let _ = v.recycle_tx.try_send(buf);
            }
        }
    }

    pub fn queue_len(&self) -> usize {
        self.video.as_ref().map(|v| v.rx().len()).unwrap_or(0)
    }

    pub fn late_frames(&self) -> u64 {
        self.late_frames
    }

    pub fn reset_late_frames(&mut self) {
        self.late_frames = 0;
    }

    pub fn opened_at(&self) -> Instant {
        self.opened_at
    }

    pub fn first_frame_at(&self) -> Option<Instant> {
        self.first_frame_at
    }

    /// Pauses playback/audio during seek-bar dragging and returns whether it was playing.
    pub fn pause_for_scrub(&mut self) -> bool {
        let was_playing = self.playing;
        if was_playing {
            self.pause();
        }
        was_playing
    }

    /// Commits a scrub target seek and resumes playback if `resume` is true.
    pub fn finish_scrub(&mut self, t: f64, resume: bool) {
        if resume {
            self.playing = true;
        }
        self.seek(t);
    }

    pub fn is_ready(&self) -> bool {
        self.info.is_some()
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn has_audio_output(&self) -> bool {
        self.audio.is_some()
    }

    pub fn current_frame(&self) -> Option<&VideoFrame> {
        self.current_frame.as_ref()
    }

    /// Display size of the decoded frames.
    pub fn frame_size(&self) -> Option<egui::Vec2> {
        (self.out_size[0] > 0)
            .then(|| egui::vec2(self.out_size[0] as f32, self.out_size[1] as f32))
    }

    pub fn out_dimensions(&self) -> [u32; 2] {
        self.out_size
    }

    pub fn duration(&self) -> f64 {
        self.info.as_ref().map(|i| i.duration).unwrap_or(0.0)
    }

    pub fn position(&self) -> f64 {
        self.current_pts
    }

    fn fps(&self) -> f64 {
        self.info.as_ref().map(|i| i.fps).unwrap_or(30.0)
    }

    fn effective_volume(&self) -> f32 {
        if self.muted {
            0.0
        } else {
            self.volume
        }
    }

    fn stop_streams(&mut self) {
        self.video = None; // Drop kills + reaps ffmpeg
        self.audio = None; // Drop kills + reaps ffmpeg
        self.pending = None;
    }

    /// Stops playback and kills every child process.
    pub fn stop(&mut self) {
        self.playing = false;
        self.stop_streams();
        self.probe_rx = None;
    }

    fn start_streams(&mut self, t: f64) {
        self.stop_streams();
        let Some(info) = self.info.clone() else {
            return;
        };
        let [w, h] = self.out_size;
        self.clock = Clock::new(t, self.speed as f64);
        self.stream_eof = false;
        self.finished = false;
        self.current_pts = t;
        match VideoStream::spawn(&self.path, t, w, h, &info) {
            Ok(v) => self.video = Some(v),
            Err(e) => {
                self.error = Some(format!("Failed to start ffmpeg: {e}"));
                return;
            }
        }
        if info.has_audio {
            if let Some(mixer) = &self.mixer {
                if let Ok(a) = AudioStream::spawn(&self.path, t, self.speed, mixer) {
                    a.player.set_volume(self.effective_volume());
                    self.clock.audio = Some((a.consumed.clone(), a.done.clone()));
                    self.audio = Some(a);
                }
            }
        }
        self.need_preview = true;
        self.resync_on_play = false;
        if self.playing {
            self.resume_outputs();
        }
    }

    fn resume_outputs(&mut self) {
        if let Some(a) = &self.audio {
            a.player.play();
        }
        self.clock.resume();
    }

    pub fn play(&mut self) {
        if self.info.is_none() {
            self.autoplay = true;
            return;
        }
        if self.finished || self.video.is_none() {
            self.playing = true;
            self.start_streams(if self.finished { 0.0 } else { self.current_pts });
            return;
        }
        if self.resync_on_play {
            self.playing = true;
            let t = self.current_pts;
            self.start_streams(t);
            return;
        }
        self.playing = true;
        self.resume_outputs();
    }

    pub fn pause(&mut self) {
        self.autoplay = false;
        if !self.playing {
            return;
        }
        self.playing = false;
        if let Some(a) = &self.audio {
            a.player.pause();
        }
        self.clock.pause();
    }

    pub fn toggle_play(&mut self) {
        if self.playing {
            self.pause()
        } else {
            self.play()
        }
    }

    /// Precise seek to `t` seconds.
    pub fn seek(&mut self, t: f64) {
        if self.info.is_none() {
            return;
        }
        let dur = self.duration();
        let t = if dur > 0.0 {
            t.clamp(0.0, (dur - 0.05).max(0.0))
        } else {
            t.max(0.0)
        };
        self.start_streams(t);
    }

    pub fn skip(&mut self, delta: f64) {
        let t = self.current_pts + delta;
        self.seek(t);
    }

    /// Shows the next frame (while paused).
    pub fn step_forward(&mut self, ctx: &egui::Context) {
        self.pause();
        let frame = match self.pending.take() {
            Some(f) => Some(f),
            None => self
                .video
                .as_ref()
                .and_then(|v| v.rx().recv_timeout(Duration::from_secs(2)).ok()),
        };
        if let Some(f) = frame {
            self.present(ctx, f);
            self.need_preview = false;
            self.resync_on_play = true;
        }
    }

    /// Shows the previous frame (while paused).
    pub fn step_backward(&mut self) {
        self.pause();
        let target = (self.current_pts - 1.0 / self.fps() - 0.001).max(0.0);
        self.seek(target);
    }

    pub fn set_speed(&mut self, speed: f32) {
        if (speed - self.speed).abs() < f32::EPSILON {
            return;
        }
        self.speed = speed;
        if self.video.is_some() {
            let t = self.current_pts;
            self.start_streams(t);
        }
    }

    pub fn set_volume(&mut self, v: f32) {
        self.volume = v.clamp(0.0, 1.0);
        self.apply_volume();
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        self.apply_volume();
    }

    fn apply_volume(&self) {
        if let Some(a) = &self.audio {
            a.player.set_volume(self.effective_volume());
        }
    }

    fn present(&mut self, ctx: &egui::Context, f: VideoFrame) {
        if self.first_frame_at.is_none() {
            self.first_frame_at = Some(Instant::now());
        }
        self.current_pts = f.pts;
        if let Some(prev) = self.current_frame.replace(f) {
            self.recycle_frame(prev);
        }
        ctx.request_repaint();
    }

    /// Advances the state machine. Call once per UI frame.
    pub fn update(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.probe_rx {
            match rx.try_recv() {
                Ok(Ok(info)) => {
                    let (w, h) = output_size(info.width, info.height);
                    self.out_size = [w, h];
                    self.info = Some(info);
                    self.probe_rx = None;
                    self.playing = self.autoplay;
                    self.start_streams(0.0);
                }
                Ok(Err(e)) => {
                    self.error = Some(e);
                    self.probe_rx = None;
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(15));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.error = Some("ffprobe failed".into());
                    self.probe_rx = None;
                }
            }
        }
        if self.video.is_none() {
            return;
        }

        if self.playing {
            let t = self.clock.now(true);
            let half_frame = 0.5 / self.fps();
            let mut newest: Option<VideoFrame> = None;
            loop {
                let f = match self.pending.take() {
                    Some(f) => f,
                    None => match self.video.as_ref().map(|v| v.rx().try_recv()) {
                        Some(Ok(f)) => f,
                        Some(Err(TryRecvError::Empty)) | None => break,
                        Some(Err(TryRecvError::Disconnected)) => {
                            self.stream_eof = true;
                            break;
                        }
                    },
                };
                if f.pts <= t + half_frame {
                    if let Some(dropped) = newest.replace(f) {
                        self.recycle_frame(dropped);
                        self.late_frames = self.late_frames.saturating_add(1);
                    }
                } else {
                    self.pending = Some(f);
                    break;
                }
            }
            if let Some(f) = newest {
                self.present(ctx, f);
                self.need_preview = false;
            }
            if self.stream_eof && self.pending.is_none() {
                if self.looping {
                    self.start_streams(0.0);
                } else {
                    self.playing = false;
                    self.finished = true;
                    if let Some(a) = &self.audio {
                        a.player.pause();
                    }
                }
            }
            let wait = match &self.pending {
                Some(p) => ((p.pts - t) / self.speed as f64).clamp(0.001, 0.016),
                None => 0.004,
            };
            ctx.request_repaint_after(Duration::from_secs_f64(wait));
        } else if self.need_preview {
            match self.video.as_ref().map(|v| v.rx().try_recv()) {
                Some(Ok(f)) => {
                    self.present(ctx, f);
                    self.need_preview = false;
                }
                Some(Err(TryRecvError::Empty)) => {
                    ctx.request_repaint_after(Duration::from_millis(10));
                }
                _ => {
                    self.need_preview = false;
                    self.stream_eof = true;
                }
            }
        }
    }

    /// Blocks until the first frame is shown or `timeout` passes (tests).
    pub fn wait_first_frame(&mut self, ctx: &egui::Context, timeout: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            self.update(ctx);
            if self.current_frame.is_some() {
                return true;
            }
            if self.error.is_some() {
                return false;
            }
            if let Some(v) = &self.video {
                if !self.playing && self.need_preview {
                    if let Ok(f) = v.rx().recv_timeout(Duration::from_millis(50)) {
                        self.present(ctx, f);
                        self.need_preview = false;
                        return true;
                    } else if matches!(
                        v.rx().recv_timeout(Duration::ZERO),
                        Err(RecvTimeoutError::Disconnected)
                    ) {
                        return false;
                    }
                    continue;
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        false
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_size_caps_and_even() {
        assert_eq!(output_size(3840, 2160), (3840, 2160));
        assert_eq!(output_size(2560, 1440), (2560, 1440));
        assert_eq!(output_size(1280, 720), (1280, 720));
        assert_eq!(output_size(2160, 3840), (2160, 3840));
        let (w, h) = output_size(7680, 3217);
        assert_eq!(w, 4096);
        assert_eq!(h % 2, 0);
        assert_eq!(output_size(641, 361), (642, 362));
    }

    #[test]
    fn parse_rates() {
        assert!((parse_rate("30000/1001").unwrap() - 29.97).abs() < 0.01);
        assert_eq!(parse_rate("0/0"), None);
        assert_eq!(parse_rate("25"), Some(25.0));
    }

    #[test]
    fn parse_probe_and_colorimetry() {
        let json = r#"{
            "streams": [
                {"codec_type":"video","codec_name":"h264","width":1920,"height":1080,
                 "pix_fmt":"yuv420p","color_space":"bt709","color_range":"tv",
                 "avg_frame_rate":"30/1","r_frame_rate":"30/1",
                 "side_data_list":[{"rotation":-90}]},
                {"codec_type":"audio","codec_name":"aac"}
            ],
            "format": {"duration":"12.5","format_name":"mov,mp4","bit_rate":"1000"}
        }"#;
        let info = parse_probe_json(json).unwrap();
        assert_eq!((info.width, info.height), (1080, 1920));
        assert_eq!(info.fps, 30.0);
        assert_eq!(info.duration, 12.5);
        assert!(info.has_audio);
        assert_eq!(info.matrix, ColorMatrix::Bt709);
        assert_eq!(info.range, ColorRange::Limited);
        assert_eq!(info.decode_format, FrameFormat::Yuv420p);
        assert!(!info.is_hdr);

        let hdr_json = r#"{
            "streams": [
                {"codec_type":"video","codec_name":"hevc","width":3840,"height":2160,
                 "pix_fmt":"yuv420p10le","color_space":"bt2020nc","color_transfer":"smpte2084",
                 "color_primaries":"bt2020","color_range":"tv","avg_frame_rate":"24000/1001"}
            ],
            "format": {"duration":"60.0","format_name":"matroska"}
        }"#;
        let hdr = parse_probe_json(hdr_json).unwrap();
        assert!(hdr.is_hdr);
        assert_eq!(hdr.matrix, ColorMatrix::Bt709);
        assert_eq!(hdr.decode_format, FrameFormat::Yuv420p);

        let full_444 = r#"{
            "streams": [
                {"codec_type":"video","codec_name":"h264","width":1280,"height":720,
                 "pix_fmt":"yuv444p","color_space":"smpte170m","color_range":"pc",
                 "avg_frame_rate":"60/1"}
            ],
            "format": {"duration":"5.0","format_name":"mp4"}
        }"#;
        let f444 = parse_probe_json(full_444).unwrap();
        assert_eq!(f444.matrix, ColorMatrix::Bt601);
        assert_eq!(f444.range, ColorRange::Full);
        assert_eq!(f444.decode_format, FrameFormat::Yuv444p);
        assert!(!f444.sar_corrected);
    }

    #[test]
    fn parse_probe_anamorphic_sar() {
        let json = r#"{
            "streams": [
                {"codec_type":"video","codec_name":"mpeg2video","width":720,"height":480,
                 "sample_aspect_ratio":"32:27","pix_fmt":"yuv420p",
                 "color_space":"smpte170m","avg_frame_rate":"30000/1001"}
            ],
            "format": {"duration":"120.0","format_name":"mpeg"}
        }"#;
        let info = parse_probe_json(json).unwrap();
        assert!(info.sar_corrected);
        assert_eq!(info.height, 480);
        // 720 * 32 / 27 = 853.33 -> even 854
        assert_eq!(info.width, 854);
    }
}
