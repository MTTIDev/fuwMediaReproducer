//! Hardware DirectML benchmark for paused-frame AI reconstruction models.
//!
//! Run with:
//! `cargo test --release --test reconstruct_bench -- --ignored --nocapture`

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use fuw_media_reproducer::ai_tiling;
use fuw_media_reproducer::ai_upscaler::{
    self, inspect_input_dims, load_session_with_opts, model_component_paths, model_path,
    model_spec, SessionOpts,
};
use fuw_media_reproducer::pisa_diffusion;
use fuw_media_reproducer::settings::AiModelId;
use fuw_media_reproducer::video_ai;
use fuw_media_reproducer::video_player::{ColorMatrix, ColorRange, FrameFormat, VideoFrame};
use image::{ImageBuffer, Rgba, RgbaImage};

fn ensure_model(id: AiModelId) -> PathBuf {
    let dir = ai_upscaler::models_dir().expect("local models dir");
    let path = model_path(id).expect("model path");
    if ai_upscaler::is_model_installed_at(&path) {
        return path;
    }
    eprintln!(
        "Downloading {} ({:.1} MB)...",
        model_spec(id).filename,
        model_spec(id).expected_bytes as f64 / 1_048_576.0
    );
    ai_upscaler::download_model_blocking(id, &dir).expect("download & verify ONNX model")
}

fn synthetic_yuv_frame(w: u32, h: u32) -> VideoFrame {
    let y_len = (w * h) as usize;
    let c_len = (w / 2) as usize * (h / 2) as usize;
    let mut data = vec![128u8; y_len + c_len * 2];
    for y in 0..h as usize {
        for x in 0..w as usize {
            data[y * w as usize + x] =
                (((x * 255 / w.max(1) as usize) + (y * 127 / h.max(1) as usize)) & 255) as u8;
        }
    }
    VideoFrame {
        seq: 1,
        pts: 10.0,
        width: w,
        height: h,
        format: FrameFormat::Yuv420p,
        matrix: ColorMatrix::Bt709,
        range: ColorRange::Limited,
        data: Arc::new(data),
    }
}

fn query_vram_mb() -> String {
    Command::new("nvidia-smi")
        .args(["--query-gpu=memory.used", "--format=csv,noheader"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().replace('\n', ", "))
        .unwrap_or_else(|| "n/a".into())
}

fn bench_model(id: AiModelId, path: &Path, tile_in: u32, pad: u32, use_dim_overrides: bool) {
    let t0 = Instant::now();
    let (probe_sess, backend) =
        load_session_with_opts(path, &SessionOpts::default()).expect("load probe session");
    let create_no_override_ms = t0.elapsed().as_secs_f32() * 1000.0;
    let (shape, syms) = inspect_input_dims(&probe_sess);
    eprintln!(
        "\n=== Model {} [{}] tile={} pad={} overrides={} ===",
        model_spec(id).filename,
        backend,
        tile_in,
        pad,
        use_dim_overrides
    );
    eprintln!("Input shape={shape:?}, symbols={syms:?}, baseline_create={create_no_override_ms:.1} ms");

    drop(probe_sess);

    let mut opts = SessionOpts::default();
    if use_dim_overrides {
        let defaults = [1i64, 3i64, tile_in as i64, tile_in as i64];
        for (i, sym) in syms.iter().enumerate() {
            if !sym.is_empty() && i < defaults.len() && shape.get(i).copied().unwrap_or(-1) < 0 {
                opts.dim_overrides.push((sym.clone(), defaults[i]));
            }
        }
        eprintln!("Applied dimension overrides: {:?}", opts.dim_overrides);
    }

    let ts = Instant::now();
    let (mut session, backend2) = load_session_with_opts(path, &opts).expect("load session");
    let session_create_ms = ts.elapsed().as_secs_f32() * 1000.0;

    // 4-tile synthetic crop to measure first-run vs steady-state tile latency.
    let tile_inner = tile_in - pad * 2;
    let crop_img: RgbaImage = ImageBuffer::from_fn(tile_inner * 2, tile_inner * 2, |x, y| {
        Rgba([(x & 255) as u8, (y & 255) as u8, ((x ^ y) & 255) as u8, 255])
    });
    let (_, stats) = ai_tiling::run_tiled_inference(
        &mut session,
        &crop_img,
        [0, 0, crop_img.width(), crop_img.height()],
        tile_in,
        pad,
        &|| false,
        None,
    )
    .expect("tile run ok")
    .expect("not canceled");
    eprintln!(
        "backend={backend2}, session_create={session_create_ms:.1} ms, first_run={:.1} ms, steady_tile={:.1} ms, NaNs={}, vram=[{}]",
        stats.first_tile_ms,
        stats.mean_steady_ms,
        stats.non_finite_values,
        query_vram_mb()
    );
    assert_eq!(stats.non_finite_values, 0, "ONNX output contained NaN/Inf");

    for &(fw, fh) in &[(854, 480), (1280, 720), (1920, 1080)] {
        let frame = synthetic_yuv_frame(fw, fh);
        let tt = Instant::now();
        let rgba = video_ai::video_frame_to_rgba(&frame).expect("yuv->rgba");
        let conv_ms = tt.elapsed().as_secs_f32() * 1000.0;
        let ti = Instant::now();
        let (out, rstats) = ai_tiling::run_tiled_inference(
            &mut session,
            &rgba,
            [0, 0, fw, fh],
            tile_in,
            pad,
            &|| false,
            None,
        )
        .expect("full frame infer")
        .expect("not canceled");
        let infer_ms = ti.elapsed().as_secs_f32() * 1000.0;
        assert_eq!(rstats.non_finite_values, 0);
        eprintln!(
            "  {fw}x{fh} -> {}x{}: tiles={}, conv={conv_ms:.1} ms, infer={infer_ms:.1} ms, total={:.2} s",
            out.width(),
            out.height(),
            rstats.tile_count,
            (conv_ms + infer_ms) / 1000.0
        );
    }
}

#[test]
#[ignore = "Downloads UltraSharp V2 (51.8 MB) and RealPLKSR (29.9 MB) models and benchmarks DirectML GPU"]
fn reconstruct_bench() {
    let us2_path = ensure_model(AiModelId::UltraSharpV2_4x);
    let plksr_path = ensure_model(AiModelId::NomosWebPhotoPlksr4x);

    let us2_spec = model_spec(AiModelId::UltraSharpV2_4x);
    let plksr_spec = model_spec(AiModelId::NomosWebPhotoPlksr4x);

    // 1. Dynamic shape vs pinned static dimension overrides on both reconstruct models.
    bench_model(AiModelId::NomosWebPhotoPlksr4x, &plksr_path, plksr_spec.tile_in, plksr_spec.tile_pad, false);
    bench_model(AiModelId::NomosWebPhotoPlksr4x, &plksr_path, plksr_spec.tile_in, plksr_spec.tile_pad, true);

    bench_model(AiModelId::UltraSharpV2_4x, &us2_path, us2_spec.tile_in, us2_spec.tile_pad, false);
    bench_model(AiModelId::UltraSharpV2_4x, &us2_path, us2_spec.tile_in, us2_spec.tile_pad, true);

    // 2. Quality restoration SSIM/PSNR check on a degraded 1920x1080 -> 480x270 CRF-40 still.
    let tmp = std::env::temp_dir().join(format!("fuw_rec_q_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let gt_png = tmp.join("gt_1080.png");
    let deg_mp4 = tmp.join("deg_270.mp4");
    let deg_png = tmp.join("deg_270.png");

    let s1 = Command::new("ffmpeg")
        .args(["-hide_banner", "-y", "-f", "lavfi", "-i", "testsrc2=s=1920x1080:d=1", "-frames:v", "1"])
        .arg(&gt_png)
        .status()
        .expect("ffmpeg gt");
    assert!(s1.success());

    let s2 = Command::new("ffmpeg")
        .args(["-hide_banner", "-y", "-i"])
        .arg(&gt_png)
        .args(["-vf", "scale=480:270:flags=area", "-c:v", "libx264", "-crf", "40", "-pix_fmt", "yuv420p"])
        .arg(&deg_mp4)
        .status()
        .expect("ffmpeg degrade");
    assert!(s2.success());

    let s3 = Command::new("ffmpeg")
        .args(["-hide_banner", "-y", "-i"])
        .arg(&deg_mp4)
        .args(["-frames:v", "1"])
        .arg(&deg_png)
        .status()
        .expect("ffmpeg extract degraded");
    assert!(s3.success());

    let deg_img = image::open(&deg_png).expect("open deg").to_rgba8();
    for (name, id, path) in [
        ("RealPLKSR", AiModelId::NomosWebPhotoPlksr4x, &plksr_path),
        ("UltraSharpV2", AiModelId::UltraSharpV2_4x, &us2_path),
    ] {
        let spec = model_spec(id);
        let mut opts = SessionOpts::default();
        if let Some([b, h, w]) = spec.dim_symbols {
            opts.dim_overrides = vec![
                (b.to_string(), 1),
                (h.to_string(), spec.tile_in as i64),
                (w.to_string(), spec.tile_in as i64),
            ];
        }
        let (mut sess, _) = load_session_with_opts(path, &opts).unwrap();
        let (out, stats) = ai_tiling::run_tiled_inference(
            &mut sess,
            &deg_img,
            [0, 0, deg_img.width(), deg_img.height()],
            spec.tile_in,
            spec.tile_pad,
            &|| false,
            None,
        )
        .unwrap()
        .unwrap();
        let rec_png = tmp.join(format!("rec_{name}.png"));
        out.save(&rec_png).unwrap();

        let ssim_out = Command::new("ffmpeg")
            .args(["-hide_banner", "-i"])
            .arg(&rec_png)
            .arg("-i")
            .arg(&gt_png)
            .args(["-lavfi", "ssim", "-f", "null", "-"])
            .output()
            .expect("ffmpeg ssim");
        let stderr = String::from_utf8_lossy(&ssim_out.stderr);
        let ssim_line = stderr
            .lines()
            .rfind(|l| l.contains("SSIM"))
            .unwrap_or("no SSIM");
        eprintln!("Quality {name} (480x270 -> 1920x1080 in {:.0} ms): {ssim_line}", stats.total_ms);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
#[ignore = "Benchmarks production pisa_diffusion::PisaSession on DirectML GPU across 480p/720p/1080p and portrait"]
fn pisa_scene_bench() {
    if !ai_upscaler::is_model_installed(AiModelId::PisaSrDiffusion) {
        let dir = ai_upscaler::models_dir().expect("local models dir");
        ai_upscaler::download_model_blocking(AiModelId::PisaSrDiffusion, &dir)
            .expect("download PiSA-SR bundle");
    }
    let paths = model_component_paths(AiModelId::PisaSrDiffusion).expect("pisa paths");
    eprintln!("\nVRAM before PiSA load: [{}]", query_vram_mb());
    let t_load = Instant::now();
    let mut sess = pisa_diffusion::PisaSession::load(&paths, &|| false)
        .expect("load PiSA session")
        .expect("not canceled");
    let load_ms = t_load.elapsed().as_secs_f32() * 1000.0;
    let tw = Instant::now();
    sess.warmup().expect("PiSA warmup");
    eprintln!(
        "PiSA loaded in {load_ms:.0} ms [{}], warmup={:.1} ms, vram=[{}]",
        sess.backend,
        tw.elapsed().as_secs_f32() * 1000.0,
        query_vram_mb()
    );

    let eval_portrait = PathBuf::from(
        r"C:\Users\maari\.t3\userdata\providers\antigravity\ac0a3dfd6dddb20962cecff6ee5fe65e19d3923be20e52c5ab52ff877f7e4c32\antigravity-acp\brain\7f1bf193-9c0a-4927-aa89-3cd61987d066\scratch\pisa_eval\deg_kodim04.png",
    );
    if eval_portrait.exists() {
        let deg = image::open(&eval_portrait).expect("open deg portrait").to_rgba8();
        let out_dims = pisa_diffusion::plan_pisa_output_dims(deg.width(), deg.height(), 4.0, 85.0);
        let (out, stats) = pisa_diffusion::run_scene(&mut sess, &deg, out_dims, &|| false, None)
            .expect("run_scene")
            .expect("not canceled");
        assert_eq!((out.width(), out.height()), (out_dims[0], out_dims[1]));
        let save_out = eval_portrait.parent().unwrap().join("prod_pisa_kodim04.png");
        out.save(&save_out).unwrap();
        eprintln!(
            "  kodim04 (deg {}x{} -> {}x{}): tiles={}, first={:.1} ms, steady={:.1} ms, total={:.1} ms",
            deg.width(),
            deg.height(),
            out.width(),
            out.height(),
            stats.tile_count,
            stats.first_tile_ms,
            stats.mean_steady_ms,
            stats.total_ms
        );
    }

    for &(fw, fh) in &[(854u32, 480u32), (1280, 720), (1920, 1080)] {
        let frame = synthetic_yuv_frame(fw, fh);
        let rgba = video_ai::video_frame_to_rgba(&frame).expect("yuv->rgba");
        let dims = pisa_diffusion::plan_pisa_output_dims(fw, fh, 4.0, 85.0);
        let (out, stats) = pisa_diffusion::run_scene(&mut sess, &rgba, dims, &|| false, None)
            .expect("run_scene frame")
            .expect("not canceled");
        assert_eq!((out.width(), out.height()), (dims[0], dims[1]));
        assert!(stats.total_ms < 4500.0, "PiSA scene run {fw}x{fh} took {:.0} ms", stats.total_ms);
        eprintln!(
            "  {fw}x{fh} -> {}x{}: tiles={}, steady={:.1} ms, total={:.2} s",
            out.width(),
            out.height(),
            stats.tile_count,
            stats.mean_steady_ms,
            stats.total_ms / 1000.0
        );
    }

    drop(sess);
    eprintln!("VRAM after dropping PiSA session: [{}]", query_vram_mb());
}
