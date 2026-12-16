use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

static FFMPEG_TEST_LOCK: Mutex<()> = Mutex::new(());

use image::codecs::gif::GifEncoder;
use image::{Delay, Frame, ImageBuffer, Rgba, RgbaImage};
use fuw_media_reproducer::settings::AiModelId;
use fuw_media_reproducer::{
    ai_upscaler, exif_info, ffmpeg, image_loader, media, thumbnails, video_ai, video_player,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{}", std::process::id(), nanos));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_solid_png(path: &Path, w: u32, h: u32, rgba: [u8; 4]) {
    let img = ImageBuffer::from_pixel(w, h, Rgba(rgba));
    img.save(path).expect("save png");
}

fn write_solid_jpg(path: &Path, w: u32, h: u32, rgb: [u8; 3]) {
    let img = ImageBuffer::from_pixel(w, h, image::Rgb(rgb));
    img.save(path).expect("save jpg");
}

fn write_anim_gif(path: &Path) {
    let file = File::create(path).expect("create gif");
    let mut enc = GifEncoder::new(file);
    let colors = [
        Rgba([255, 40, 40, 255]),
        Rgba([40, 255, 40, 255]),
        Rgba([40, 40, 255, 255]),
    ];
    for c in colors {
        let buf: RgbaImage = ImageBuffer::from_pixel(32, 32, c);
        let frame = Frame::from_parts(buf, 0, 0, Delay::from_numer_denom_ms(50, 1));
        enc.encode_frame(frame).expect("encode gif frame");
    }
}

#[test]
fn scan_sort_and_filter_folder() {
    let tmp = TempDir::new("fuw_scan");
    let sub = tmp.path().join("sub");
    fs::create_dir_all(&sub).unwrap();

    write_solid_png(&tmp.path().join("img10.png"), 40, 30, [255, 0, 0, 255]);
    write_solid_jpg(&tmp.path().join("img2.jpg"), 40, 30, [0, 255, 0]);
    write_solid_png(&tmp.path().join("IMG_001.png"), 40, 30, [0, 0, 255, 255]);
    fs::write(tmp.path().join("notes.txt"), b"ignore me").unwrap();
    fs::write(sub.join("clip1.mp4"), b"dummy").unwrap();

    let mut non_rec = media::scan_folder(tmp.path(), false);
    media::sort_items(&mut non_rec, media::SortKey::Name, true);
    let names: Vec<&str> = non_rec.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, vec!["img2.jpg", "img10.png", "IMG_001.png"]);

    let mut rec = media::scan_folder(tmp.path(), true);
    media::sort_items(&mut rec, media::SortKey::Name, true);
    assert_eq!(rec.len(), 4);

    let only_vids = media::filter_indices(&rec, media::Filter::Videos, "");
    assert_eq!(only_vids.len(), 1);
    assert_eq!(rec[only_vids[0]].name, "clip1.mp4");

    let search_img = media::filter_indices(&rec, media::Filter::Images, "img_");
    assert_eq!(search_img.len(), 1);
    assert_eq!(rec[search_img[0]].name, "IMG_001.png");
}

#[test]
fn decode_images_gif_thumbnails_and_exif() {
    let tmp = TempDir::new("fuw_img");
    let png = tmp.path().join("big.png");
    let jpg = tmp.path().join("photo.jpg");
    let gif = tmp.path().join("anim.gif");

    write_solid_png(&png, 600, 300, [10, 120, 220, 255]);
    write_solid_jpg(&jpg, 240, 180, [200, 100, 50]);
    write_anim_gif(&gif);

    let dec_png = image_loader::decode_file(&png, 4096).expect("decode png");
    assert_eq!(dec_png.original_size, [600, 300]);
    assert_eq!(dec_png.frames.len(), 1);

    let dec_jpg = image_loader::decode_file(&jpg, 4096).expect("decode jpg");
    assert_eq!(dec_jpg.original_size, [240, 180]);

    let dec_gif = image_loader::decode_file(&gif, 4096).expect("decode gif");
    assert_eq!(dec_gif.frames.len(), 3);

    let thumb = thumbnails::make_image_thumbnail(&png, 320).expect("thumb");
    assert!(thumb.width() <= 320 && thumb.height() <= 320);
    assert_eq!(thumb.width(), 320);
    assert_eq!(thumb.height(), 160);

    // Plain synthetic PNG should gracefully return no EXIF fields.
    assert!(exif_info::read_exif(&png).is_empty());
}

#[test]
fn video_probe_decode_and_thumbnail_via_ffmpeg() {
    let _guard = FFMPEG_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !ffmpeg::available() {
        return;
    }
    let tmp = TempDir::new("fuw_vid");
    let mp4 = tmp.path().join("sample.mp4");

    let mut cmd = ffmpeg::ffmpeg();
    cmd.args([
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x240:rate=25:duration=2",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000:duration=2",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-shortest",
    ])
    .arg(&mp4);

    let status = cmd.status().expect("spawn ffmpeg generator");
    assert!(status.success(), "ffmpeg sample generation failed");

    let info = video_player::probe(&mp4).expect("probe sample mp4");
    assert_eq!((info.width, info.height), (320, 240));
    assert!(info.has_audio);
    assert!(info.duration > 1.5 && info.duration < 2.5);

    let (ow, oh) = video_player::output_size(info.width, info.height);
    let frame = video_player::decode_frame_at(&mp4, 0.5, ow, oh).expect("decode frame");
    assert_eq!(frame.len(), (ow * oh * 4) as usize);

    let thumb = thumbnails::make_video_thumbnail(&mp4, 320).expect("video thumb");
    assert!(thumb.width() <= 320 && thumb.height() <= 320);

    assert_eq!(ffmpeg::live_children(), 0);
}

#[test]
fn video_1440p_preserves_native_resolution_and_bt709_yuv() {
    let _guard = FFMPEG_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !ffmpeg::available() {
        return;
    }
    let tmp = TempDir::new("fuw_vid_1440p");
    let mp4 = tmp.path().join("qhd.mp4");

    let mut cmd = ffmpeg::ffmpeg();
    cmd.args([
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=2560x1440:rate=30:duration=1",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-pix_fmt",
        "yuv420p",
        "-colorspace",
        "bt709",
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
        "-color_range",
        "tv",
    ])
    .arg(&mp4);

    let status = cmd.status().expect("spawn ffmpeg 1440p");
    assert!(status.success(), "1440p sample generation failed");

    let info = video_player::probe(&mp4).expect("probe 1440p");
    assert_eq!((info.width, info.height), (2560, 1440));
    assert_eq!(info.matrix, video_player::ColorMatrix::Bt709);
    assert_eq!(info.range, video_player::ColorRange::Limited);
    assert_eq!(info.decode_format, video_player::FrameFormat::Yuv420p);

    let (ow, oh) = video_player::output_size(info.width, info.height);
    assert_eq!((ow, oh), (2560, 1440));

    let yuv = video_player::decode_yuv420_frame_at(&mp4, 0.2, ow, oh).expect("decode yuv");
    assert_eq!(yuv.len(), 2560 * 1440 * 3 / 2);

    assert_eq!(ffmpeg::live_children(), 0);
}

#[test]
#[ignore = "downloads 1.7 MB ClearReality 4x ONNX model from Hugging Face and runs GPU DirectML inference"]
fn ai_super_res_download_and_directml_upscale_e2e() {
    let tmp = TempDir::new("fuw_ai_e2e");
    let model_file = ai_upscaler::download_model_blocking(AiModelId::ClearReality4x, tmp.path())
        .expect("download & verify 4x-ClearRealityV1 onnx model");
    assert!(ai_upscaler::is_model_installed_at(&model_file));

    // Create a 64x64 synthetic diagonal-edge image with one translucent pixel.
    let mut img: RgbaImage = ImageBuffer::new(64, 64);
    for y in 0..64u32 {
        for x in 0..64u32 {
            let px = if x > y {
                Rgba([230, 180, 60, 255])
            } else {
                Rgba([24, 48, 96, 255])
            };
            img.put_pixel(x, y, px);
        }
    }
    img.put_pixel(10, 50, Rgba([200, 100, 50, 96]));

    let (out, backend) = ai_upscaler::upscale_image_with_model(&model_file, &img)
        .expect("run 4x AI super-resolution");
    eprintln!("AI backend used: {backend}, output size: {}x{}", out.width(), out.height());
    assert_eq!((out.width(), out.height()), (256, 256));
    #[cfg(windows)]
    assert_eq!(backend, ai_upscaler::BACKEND_DIRECTML);

    // Output must be non-uniform (bright top-right vs dark bottom-left) and preserve alpha.
    let top_right = out.get_pixel(240, 16);
    let bot_left = out.get_pixel(16, 240);
    assert!(top_right[0] > bot_left[0] + 80, "{top_right:?} vs {bot_left:?}");
    let alpha_sample = out.get_pixel(42, 202)[3];
    assert!(alpha_sample < 200, "expected preserved alpha < 200, got {alpha_sample}");
}

#[test]
#[ignore = "downloads 1.7 MB 2x-spanx2-ch48 ONNX model from Hugging Face and runs GPU DirectML video inference"]
fn ai_video_realtime_2x_directml_e2e() {
    let tmp = TempDir::new("fuw_vid_ai_e2e");
    let model_file = ai_upscaler::download_model_blocking(AiModelId::Span2xFast, tmp.path())
        .expect("download & verify 2x-spanx2-ch48 onnx model");
    assert!(ai_upscaler::is_model_installed_at(&model_file));

    // Synthetic 320x240 Yuv420p BT.601 frame: dark left half (Y=24), warm bright right half (Y=210, U=90, V=160).
    let (w, h) = (320u32, 240u32);
    let cw = (w / 2) as usize;
    let ch = (h / 2) as usize;
    let y_len = (w * h) as usize;
    let c_len = cw * ch;
    let mut data = vec![24u8; y_len + c_len * 2];
    for y in 0..h as usize {
        for x in (w as usize / 2)..w as usize {
            data[y * w as usize + x] = 210;
        }
    }
    for y in 0..ch {
        for x in 0..cw {
            let i = y * cw + x;
            if x >= cw / 2 {
                data[y_len + i] = 90;
                data[y_len + c_len + i] = 160;
            } else {
                data[y_len + i] = 128;
                data[y_len + c_len + i] = 128;
            }
        }
    }

    let frame = video_player::VideoFrame {
        seq: 1,
        pts: 0.0,
        width: w,
        height: h,
        format: video_player::FrameFormat::Yuv420p,
        matrix: video_player::ColorMatrix::Bt601,
        range: video_player::ColorRange::Limited,
        data: Arc::new(data),
    };

    let (out, scale, backend, ms) =
        video_ai::upscale_video_frame_with_model(&model_file, &frame)
            .expect("run 2x video AI inference");
    eprintln!(
        "Video AI backend: {backend}, scale={scale}x, output={}x{}, latency={ms:.1} ms",
        out.width(),
        out.height()
    );
    assert_eq!(scale, 2);
    assert_eq!((out.width(), out.height()), (640, 480));
    #[cfg(windows)]
    assert_eq!(backend, ai_upscaler::BACKEND_DIRECTML);

    let left = out.get_pixel(80, 240);
    let right = out.get_pixel(560, 240);
    assert!(right[0] > left[0] + 100, "{right:?} vs {left:?}");
}
