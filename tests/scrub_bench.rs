//! End-to-end latency & robustness benchmark for 3-tier video scrub previews.
//!
//! Run with:
//! `cargo test --release --test scrub_bench -- --ignored --nocapture`

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use fuw_media_reproducer::ffmpeg::{self, ProcessPriority};
use fuw_media_reproducer::mf_scrub::{MfScrubDecoder, MfThreadGuard};
use fuw_media_reproducer::scrub_preview::{
    bit_reverse_order, decode_preview_image, probe_keyframe_pts_batch, ScrubPreviewManager,
};
use fuw_media_reproducer::settings::StoryboardDensity;
use fuw_media_reproducer::video_player;

struct TempBenchDir(PathBuf);

impl TempBenchDir {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("fuw_scrub_bench_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&p);
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempBenchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn percentile_ms(samples: &mut [f32], num: usize, den: usize) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let idx = ((samples.len() - 1) * num / den).min(samples.len() - 1);
    samples[idx]
}

fn bench_clip(label: &str, path: &Path, check_p95_limit_ms: Option<f32>) {
    eprintln!("\n=== Scrub Benchmark: {label} ({}) ===", path.display());
    let tp = Instant::now();
    let info = video_player::probe(path).expect("ffprobe bench clip");
    eprintln!(
        "  probe={:.0} ms | {}x{} | dur={:.1}s | hdr={} | fmt={}",
        tp.elapsed().as_secs_f32() * 1000.0,
        info.width,
        info.height,
        info.duration,
        info.is_hdr,
        info.format_name
    );

    let anchors32: Vec<f64> = bit_reverse_order(32)
        .into_iter()
        .map(|i| (i as f64 / 31.0) * (info.duration - 0.5).max(0.1))
        .collect();
    let tk = Instant::now();
    let kf_pts = probe_keyframe_pts_batch(
        path,
        &anchors32,
        ProcessPriority::BelowNormal,
        Duration::from_millis(3000),
    )
    .unwrap_or_default();
    let kmap_ms = tk.elapsed().as_secs_f32() * 1000.0;
    eprintln!("  keyframe-map batch1 (32 pts): {kmap_ms:.1} ms, resolved={}", kf_pts.len());

    // Measure Tier 1 Fresh latencies across 30 pseudo-random seeks spanning 0..duration.
    let mut fresh_ms = Vec::with_capacity(30);
    let mut hdr_fallbacks = 0usize;
    for i in 0..30usize {
        let frac = ((i * 37 + 13) % 100) as f64 / 100.0;
        let t = frac * (info.duration - 0.5).max(0.1);
        let ts = Instant::now();
        match decode_preview_image(
            path,
            t,
            240,
            &info,
            false,
            ProcessPriority::Normal,
            info.is_hdr,
            Duration::from_secs(4),
        ) {
            Ok((_ci, fb)) => {
                if fb {
                    hdr_fallbacks += 1;
                }
                fresh_ms.push(ts.elapsed().as_secs_f32() * 1000.0);
            }
            Err(e) => eprintln!("  tier1 error at t={t:.2}: {e}"),
        }
    }
    let f_p50 = percentile_ms(&mut fresh_ms, 50, 100);
    let f_p95 = percentile_ms(&mut fresh_ms, 95, 100);
    eprintln!(
        "  Tier-1 Fresh (30 seeks): n={}, p50={f_p50:.1} ms, p95={f_p95:.1} ms, hdr_fb={hdr_fallbacks}",
        fresh_ms.len()
    );
    if let Some(limit) = check_p95_limit_ms {
        assert!(
            f_p95 <= limit,
            "{label} Tier-1 p95 {f_p95:.1} ms exceeded target {limit:.1} ms"
        );
    }

    // Measure Tier 2 Exact latencies over 6 timestamps.
    let mut exact_ms = Vec::with_capacity(6);
    for i in 0..6usize {
        let t = ((i as f64 + 0.5) / 6.0) * (info.duration - 0.5).max(0.1);
        let ts = Instant::now();
        if decode_preview_image(
            path,
            t,
            240,
            &info,
            true,
            ProcessPriority::Normal,
            info.is_hdr,
            Duration::from_secs(5),
        )
        .is_ok()
        {
            exact_ms.push(ts.elapsed().as_secs_f32() * 1000.0);
        }
    }
    let e_p50 = percentile_ms(&mut exact_ms, 50, 100);
    let e_p95 = percentile_ms(&mut exact_ms, 95, 100);
    eprintln!("  FFmpeg Tier-2 Exact (6 seeks): p50={e_p50:.1} ms, p95={e_p95:.1} ms");

    // Measure in-process Windows Media Foundation latency (when SDR).
    #[cfg(windows)]
    if !info.is_hdr {
        if let Ok(_mf_guard) = MfThreadGuard::new() {
            let t_open = Instant::now();
            match MfScrubDecoder::open(path) {
                Ok(mut mf) => {
                    let open_ms = t_open.elapsed().as_secs_f32() * 1000.0;
                    let mut mf_t1 = Vec::with_capacity(30);
                    for i in 0..30usize {
                        let frac = ((i * 37 + 13) % 100) as f64 / 100.0;
                        let t = frac * (info.duration - 0.5).max(0.1);
                        let ts = Instant::now();
                        if mf.decode_at(t, 240, false, &|| false).is_ok() {
                            mf_t1.push(ts.elapsed().as_secs_f32() * 1000.0);
                        }
                    }
                    let mf_p50 = percentile_ms(&mut mf_t1, 50, 100);
                    let mf_p95 = percentile_ms(&mut mf_t1, 95, 100);
                    let mut mf_t2 = Vec::with_capacity(6);
                    for i in 0..6usize {
                        let t = ((i as f64 + 0.5) / 6.0) * (info.duration - 0.5).max(0.1);
                        let ts = Instant::now();
                        if mf.decode_at(t, 240, true, &|| false).is_ok() {
                            mf_t2.push(ts.elapsed().as_secs_f32() * 1000.0);
                        }
                    }
                    let mf_e50 = percentile_ms(&mut mf_t2, 50, 100);
                    let mf_e95 = percentile_ms(&mut mf_t2, 95, 100);
                    eprintln!(
                        "  MF In-Process (open={open_ms:.1} ms): T1 n={} p50={mf_p50:.1} ms p95={mf_p95:.1} ms | T2 p50={mf_e50:.1} ms p95={mf_e95:.1} ms",
                        mf_t1.len()
                    );
                }
                Err(e) => eprintln!("  MF open skipped/fallback ({e})"),
            }
        }
    }

    // Measure live ScrubPreviewManager Tier 0 storyboard 32-anchor coverage speed.
    let ctx = egui::Context::default();
    let mut mgr = ScrubPreviewManager::new(&ctx);
    let t_sb = Instant::now();
    mgr.open_video_with_delay(
        path.to_path_buf(),
        &info,
        t_sb,
        StoryboardDensity::Standard,
        false,
        Duration::ZERO,
    );
    let mut t32_ms = None;
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        mgr.poll(false, false, Some(t_sb), 6);
        let st = mgr.stats();
        if t32_ms.is_none() && st.storyboard_ready >= st.storyboard_total.min(32) && st.storyboard_total > 0 {
            t32_ms = Some(t_sb.elapsed().as_secs_f32() * 1000.0);
        }
        if st.storyboard_total > 0 && st.storyboard_ready >= st.storyboard_total {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let st = mgr.stats();
    eprintln!(
        "  Tier-0 Storyboard [{}]: {}/{} anchors filled in {:.2} s (32-anchor ready: {:?} ms, unindexed={})",
        st.engine,
        st.storyboard_ready,
        st.storyboard_total,
        t_sb.elapsed().as_secs_f32(),
        t32_ms.map(|v| format!("{v:.0}")),
        st.unindexed
    );
    drop(mgr);
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(ffmpeg::live_children(), 0, "children leaked after drop!");
}

#[test]
#[ignore = "Generates synthetic 1h 4K, unindexed MKV, long-GOP & HDR10 clips in %TEMP% and benchmarks scrub tiers"]
fn scrub_bench() {
    let dir = TempBenchDir::new();
    let p = dir.path();

    // Base 10 s 4K H.264 clip (1 s GOP) -> fast stream-looped into 1h (3600 s) 4K MP4.
    let base_4k = p.join("base_4k_10s.mp4");
    let st = Command::new("ffmpeg")
        .args([
            "-hide_banner", "-y", "-f", "lavfi",
            "-i", "testsrc2=s=3840x2160:r=25:d=10",
            "-c:v", "libx264", "-preset", "ultrafast", "-g", "25", "-pix_fmt", "yuv420p",
        ])
        .arg(&base_4k)
        .status()
        .expect("generate base 4k");
    assert!(st.success());

    let long_4k = p.join("long4k_1h.mp4");
    let st = Command::new("ffmpeg")
        .args(["-hide_banner", "-y", "-stream_loop", "359", "-i"])
        .arg(&base_4k)
        .args(["-c", "copy"])
        .arg(&long_4k)
        .status()
        .expect("loop 1h 4k");
    assert!(st.success());

    // Unindexed MKV (piped via stdout to a file so Cues index is omitted).
    let nocues_mkv = p.join("nocues_5m.mkv");
    let base_mkv_src = p.join("base_300s.mp4");
    let st = Command::new("ffmpeg")
        .args(["-hide_banner", "-y", "-stream_loop", "29", "-i"])
        .arg(&base_4k)
        .args(["-c", "copy"])
        .arg(&base_mkv_src)
        .status()
        .expect("base 5m");
    assert!(st.success());
    let mkv_file = File::create(&nocues_mkv).expect("create mkv");
    let st = Command::new("ffmpeg")
        .args(["-hide_banner", "-y", "-i"])
        .arg(&base_mkv_src)
        .args(["-c", "copy", "-f", "matroska", "pipe:1"])
        .stdout(Stdio::from(mkv_file))
        .status()
        .expect("write nocues mkv");
    assert!(st.success());

    // Long GOP clip (10 s keyframe interval).
    let long_gop = p.join("long_gop.mp4");
    let st = Command::new("ffmpeg")
        .args([
            "-hide_banner", "-y", "-f", "lavfi",
            "-i", "testsrc2=s=1920x1080:r=25:d=40",
            "-c:v", "libx264", "-preset", "ultrafast", "-g", "250", "-pix_fmt", "yuv420p",
        ])
        .arg(&long_gop)
        .status()
        .expect("generate long gop");
    assert!(st.success());

    // HDR10 HEVC clip.
    let hdr_clip = p.join("hdr10_4k.mp4");
    let st = Command::new("ffmpeg")
        .args([
            "-hide_banner", "-y", "-f", "lavfi",
            "-i", "testsrc2=s=3840x2160:r=25:d=6",
            "-vf", "format=yuv420p10le",
            "-c:v", "libx265", "-preset", "ultrafast",
            "-x265-params", "colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc",
            "-color_primaries", "bt2020", "-color_trc", "smpte2084", "-colorspace", "bt2020nc",
        ])
        .arg(&hdr_clip)
        .status()
        .expect("generate hdr10");
    assert!(st.success());

    bench_clip("1-hour 4K H.264 MP4", &long_4k, Some(180.0));
    bench_clip("Long-GOP 1080p MP4 (-g 250)", &long_gop, Some(180.0));
    bench_clip("4K HDR10 HEVC MP4", &hdr_clip, Some(280.0));
    bench_clip("Unindexed 5m MKV (no Cues)", &nocues_mkv, None);

    let _ = Arc::new(0);
}
