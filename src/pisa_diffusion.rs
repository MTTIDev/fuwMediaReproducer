//! 1-step PiSA-SR generative latent diffusion reconstruction pipeline.
//!
//! Uses a 3-stage DirectML/CPU ONNX bundle (`encoder.onnx`, `denoiser.onnx`,
//! `decoder.onnx`) preceded by fast edge-preserving low-res bilateral deblocking
//! and followed by low-frequency wavelet color alignment (`wavelet_color_fix`).

use std::path::PathBuf;
use std::time::Instant;

use image::imageops::FilterType;
use image::{ImageBuffer, Rgba, RgbaImage};
use ort::session::Session;
use ort::value::TensorRef;

use crate::ai_tiling::{reflect_index, TileProgressCallback};
use crate::ai_upscaler::{load_session_with_opts, SessionOpts};

pub const PISA_TILE_SIDE: u32 = 512;
pub const PISA_TILE_STEP: u32 = 448; // 64 px minimum overlap
const FEATHER_PX: u32 = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PisaTile {
    pub x: u32,
    pub y: u32,
}

/// Statistics produced by a completed [`run_scene`] diffusion pass.
#[derive(Debug, Clone, Copy)]
pub struct PisaRunStats {
    pub tile_count: usize,
    pub first_tile_ms: f32,
    pub mean_steady_ms: f32,
    pub total_ms: f32,
}

/// Loaded 3-part PiSA-Lite session (`encoder` -> `denoiser` -> `decoder`).
pub struct PisaSession {
    pub encoder: Session,
    pub denoiser: Session,
    pub decoder: Session,
    pub backend: &'static str,
}

impl PisaSession {
    /// Loads `[encoder.onnx, decoder.onnx, denoiser.onnx]` with cancel checks between stages.
    pub fn load(paths: &[PathBuf], cancel_check: &dyn Fn() -> bool) -> Result<Option<Self>, String> {
        if paths.len() < 3 {
            return Err("PiSA-SR requires 3 ONNX files (encoder, decoder, denoiser)".into());
        }
        if cancel_check() {
            return Ok(None);
        }
        let (encoder, b_enc) = load_session_with_opts(&paths[0], &SessionOpts::default())?;
        if cancel_check() {
            return Ok(None);
        }
        let (decoder, b_dec) = load_session_with_opts(&paths[1], &SessionOpts::default())?;
        if cancel_check() {
            return Ok(None);
        }
        let (denoiser, b_den) = load_session_with_opts(&paths[2], &SessionOpts::default())?;
        let backend = if b_enc == b_dec && b_dec == b_den {
            b_den
        } else {
            b_enc
        };
        Ok(Some(Self {
            encoder,
            denoiser,
            decoder,
            backend,
        }))
    }

    /// Runs a single dummy `512×512` tile through all three stages to precompile DirectML kernels.
    pub fn warmup(&mut self) -> Result<(), String> {
        let dummy = ImageBuffer::from_pixel(PISA_TILE_SIDE, PISA_TILE_SIDE, Rgba([128, 128, 128, 255]));
        let _ = run_tile_512(self, &dummy)?;
        Ok(())
    }
}

fn axis_coords(len: u32) -> Vec<u32> {
    if len <= PISA_TILE_SIDE {
        return vec![0];
    }
    let mut coords = Vec::new();
    let mut p = 0u32;
    while p + PISA_TILE_SIDE < len {
        coords.push(p);
        p += PISA_TILE_STEP;
    }
    coords.push(len - PISA_TILE_SIDE);
    coords
}

/// Plans overlapping `512×512` tile origins covering `max(w, 512) × max(h, 512)`.
pub fn plan_pisa_tiles(w: u32, h: u32) -> Vec<PisaTile> {
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let xs = axis_coords(w.max(PISA_TILE_SIDE));
    let ys = axis_coords(h.max(PISA_TILE_SIDE));
    let mut tiles = Vec::with_capacity(xs.len() * ys.len());
    for &y in &ys {
        for &x in &xs {
            tiles.push(PisaTile { x, y });
        }
    }
    tiles
}

fn even_scaled(w: u32, h: u32, target_long: u32) -> [u32; 2] {
    let long = w.max(h).max(2) as f32;
    let s = (target_long as f32) / long;
    let ew = (((w as f32 * s) / 2.0).round() as u32 * 2).max(2);
    let eh = (((h as f32 * s) / 2.0).round() as u32 * 2).max(2);
    [ew, eh]
}

/// Picks diffusion output resolution for `roi_w × roi_h` within `budget_secs`
/// so every `512×512` tile carries rich semantic context without exceeding budget.
pub fn plan_pisa_output_dims(
    roi_w: u32,
    roi_h: u32,
    budget_secs: f32,
    ms_per_tile: f32,
) -> [u32; 2] {
    let rw = roi_w.max(2);
    let rh = roi_h.max(2);
    let full_4x_long = rw.max(rh).saturating_mul(4);

    if rw.max(rh) <= 384 {
        let ew = rw.saturating_mul(4);
        let eh = rh.saturating_mul(4);
        let tiles = plan_pisa_tiles(ew, eh).len().max(1);
        let est = (tiles as f32 * ms_per_tile) / 1000.0 + 0.12;
        if est <= budget_secs || ew.max(eh) <= PISA_TILE_SIDE {
            return [ew, eh];
        }
    }

    let max_long = full_4x_long.min(2048);
    let mut candidates = [2048u32, 1792, 1536, 1280, 1024, 768, 512];
    for &c in &candidates {
        if c > max_long {
            continue;
        }
        let dims = even_scaled(rw, rh, c);
        let tiles = plan_pisa_tiles(dims[0], dims[1]).len().max(1);
        let est = (tiles as f32 * ms_per_tile) / 1000.0 + 0.12;
        if est <= budget_secs {
            return dims;
        }
    }
    candidates.sort();
    even_scaled(rw, rh, candidates[0].min(max_long.max(512)))
}

/// Edge-preserving low-res bilateral filter (eliminates H.264 macroblock grid squares before 4× diffusion).
pub fn bilateral_deblock_lowres(src: &RgbaImage, radius: i32, sigma_s: f32, sigma_r_px: f32) -> RgbaImage {
    let w = src.width() as i32;
    let h = src.height() as i32;
    if w <= 1 || h <= 1 || radius <= 0 {
        return src.clone();
    }
    let mut out = src.clone();
    let inv_2s2 = -0.5 / (sigma_s * sigma_s);
    let inv_2r2 = -0.5 / (sigma_r_px * sigma_r_px);
    let raw = src.as_raw();
    let row_bytes = src.width() as usize * 4;
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 16))
        .unwrap_or(4);
    let rows_per_chunk = (src.height() as usize).div_ceil(threads).max(1);

    std::thread::scope(|scope| {
        for (chunk_idx, dst_chunk) in out.as_mut().chunks_mut(rows_per_chunk * row_bytes).enumerate() {
            let y_start = chunk_idx * rows_per_chunk;
            scope.spawn(move || {
                let n_rows = dst_chunk.len() / row_bytes;
                for local_y in 0..n_rows {
                    let y = (y_start + local_y) as i32;
                    let dst_row = &mut dst_chunk[local_y * row_bytes..(local_y + 1) * row_bytes];
                    for x in 0..w {
                        let ci = ((y * w + x) as usize) * 4;
                        let cr = raw[ci] as f32;
                        let cg = raw[ci + 1] as f32;
                        let cb = raw[ci + 2] as f32;
                        let (mut sr, mut sg, mut sb, mut sw) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
                        for dy in -radius..=radius {
                            let yy = (y + dy).clamp(0, h - 1);
                            for dx in -radius..=radius {
                                let xx = (x + dx).clamp(0, w - 1);
                                let ni = ((yy * w + xx) as usize) * 4;
                                let nr = raw[ni] as f32;
                                let ng = raw[ni + 1] as f32;
                                let nb = raw[ni + 2] as f32;
                                let ds2 = (dx * dx + dy * dy) as f32;
                                let dr = nr - cr;
                                let dg = ng - cg;
                                let db = nb - cb;
                                let dc2 = (dr * dr + dg * dg + db * db) * (1.0 / 3.0);
                                let w_val = (ds2 * inv_2s2 + dc2 * inv_2r2).exp();
                                sr += nr * w_val;
                                sg += ng * w_val;
                                sb += nb * w_val;
                                sw += w_val;
                            }
                        }
                        let inv = 1.0 / sw.max(1e-6);
                        let di = x as usize * 4;
                        dst_row[di] = (sr * inv).round().clamp(0.0, 255.0) as u8;
                        dst_row[di + 1] = (sg * inv).round().clamp(0.0, 255.0) as u8;
                        dst_row[di + 2] = (sb * inv).round().clamp(0.0, 255.0) as u8;
                    }
                }
            });
        }
    });
    out
}

/// Low-frequency wavelet color alignment (`target - lowpass(target) + lowpass(guide)`).
pub fn wavelet_color_fix(target: &RgbaImage, guide: &RgbaImage) -> RgbaImage {
    let w = target.width();
    let h = target.height();
    if w == 0 || h == 0 || (guide.width(), guide.height()) != (w, h) {
        return target.clone();
    }
    let lw = (w / 16).max(4);
    let lh = (h / 16).max(4);
    let t_low = image::imageops::resize(
        &image::imageops::resize(target, lw, lh, FilterType::Triangle),
        w,
        h,
        FilterType::Triangle,
    );
    let g_low = image::imageops::resize(
        &image::imageops::resize(guide, lw, lh, FilterType::Triangle),
        w,
        h,
        FilterType::Triangle,
    );
    let mut out = target.clone();
    for ((po, pt_l), pg_l) in out
        .as_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(t_low.as_raw().as_chunks::<4>().0.iter())
        .zip(g_low.as_raw().as_chunks::<4>().0.iter())
    {
        for c in 0..3 {
            let v = po[c] as i32 - pt_l[c] as i32 + pg_l[c] as i32;
            po[c] = v.clamp(0, 255) as u8;
        }
    }
    out
}

fn rgba_to_nchw_neg1_1(img: &RgbaImage) -> Vec<f32> {
    let plane = (img.width() * img.height()) as usize;
    let mut buf = vec![0.0f32; 3 * plane];
    let (r, gb) = buf.split_at_mut(plane);
    let (g, b) = gb.split_at_mut(plane);
    for (i, px) in img.as_raw().as_chunks::<4>().0.iter().enumerate() {
        r[i] = (px[0] as f32 / 127.5) - 1.0;
        g[i] = (px[1] as f32 / 127.5) - 1.0;
        b[i] = (px[2] as f32 / 127.5) - 1.0;
    }
    buf
}

fn nchw_neg1_1_to_rgba(data: &[f32], w: u32, h: u32) -> Result<RgbaImage, String> {
    let plane = (w * h) as usize;
    if data.len() < 3 * plane {
        return Err("PiSA decoder returned truncated tensor".into());
    }
    let mut out = ImageBuffer::from_pixel(w, h, Rgba([0, 0, 0, 255]));
    let (r, gb) = data.split_at(plane);
    let (g, b) = gb.split_at(plane);
    for (i, px) in out.as_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let rv = if r[i].is_finite() { r[i] } else { 0.0 };
        let gv = if g[i].is_finite() { g[i] } else { 0.0 };
        let bv = if b[i].is_finite() { b[i] } else { 0.0 };
        px[0] = ((rv.clamp(-1.0, 1.0) + 1.0) * 127.5).round() as u8;
        px[1] = ((gv.clamp(-1.0, 1.0) + 1.0) * 127.5).round() as u8;
        px[2] = ((bv.clamp(-1.0, 1.0) + 1.0) * 127.5).round() as u8;
        px[3] = 255;
    }
    Ok(out)
}

fn run_tile_512(sess: &mut PisaSession, tile_512: &RgbaImage) -> Result<(RgbaImage, f32), String> {
    let t0 = Instant::now();
    let inp_buf = rgba_to_nchw_neg1_1(tile_512);
    let enc_t = TensorRef::from_array_view(([1usize, 3, 512, 512], &*inp_buf))
        .map_err(|e| e.to_string())?;
    let enc_out = sess
        .encoder
        .run(ort::inputs!["image" => enc_t])
        .map_err(|e| e.to_string())?;
    let (_, mean_slice) = enc_out["latent_mean"]
        .try_extract_tensor::<f32>()
        .map_err(|e| e.to_string())?;
    let latent = mean_slice.to_vec();

    let lat_t = TensorRef::from_array_view(([1usize, 4, 64, 64], &*latent))
        .map_err(|e| e.to_string())?;
    let den_out = sess
        .denoiser
        .run(ort::inputs!["latent" => lat_t])
        .map_err(|e| e.to_string())?;
    let (_, den_slice) = den_out["denoised_latent"]
        .try_extract_tensor::<f32>()
        .map_err(|e| e.to_string())?;
    let den_vec = den_slice.to_vec();

    let dec_in = TensorRef::from_array_view(([1usize, 4, 64, 64], &*den_vec))
        .map_err(|e| e.to_string())?;
    let dec_out = sess
        .decoder
        .run(ort::inputs!["latent" => dec_in])
        .map_err(|e| e.to_string())?;
    let (_, out_slice) = dec_out["image"]
        .try_extract_tensor::<f32>()
        .map_err(|e| e.to_string())?;
    let img = nchw_neg1_1_to_rgba(out_slice, PISA_TILE_SIDE, PISA_TILE_SIDE)?;
    Ok((img, t0.elapsed().as_secs_f32() * 1000.0))
}

#[inline]
fn feather_weight_1d(p: u32) -> f32 {
    let d = p.min(PISA_TILE_SIDE - 1 - p);
    ((d + 1) as f32 / FEATHER_PX as f32).clamp(0.05, 1.0)
}

fn reflect_pad_to_at_least_512(base: &RgbaImage) -> RgbaImage {
    let bw = base.width();
    let bh = base.height();
    if bw >= PISA_TILE_SIDE && bh >= PISA_TILE_SIDE {
        return base.clone();
    }
    let pw = bw.max(PISA_TILE_SIDE);
    let ph = bh.max(PISA_TILE_SIDE);
    let mut padded = ImageBuffer::from_pixel(pw, ph, Rgba([0, 0, 0, 255]));
    let src_raw = base.as_raw();
    let src_stride = bw as usize * 4;
    let dst_raw = padded.as_mut();
    let dst_stride = pw as usize * 4;
    for y in 0..ph {
        let ry = reflect_index(y as i32, bh as i32) as usize;
        let srow = &src_raw[ry * src_stride..(ry + 1) * src_stride];
        let drow = &mut dst_raw[y as usize * dst_stride..(y as usize + 1) * dst_stride];
        for x in 0..pw {
            let rx = reflect_index(x as i32, bw as i32) as usize * 4;
            let dx = x as usize * 4;
            drow[dx..dx + 4].copy_from_slice(&srow[rx..rx + 4]);
        }
    }
    padded
}

struct AccumCanvas {
    pad_w: u32,
    r: Vec<f32>,
    g: Vec<f32>,
    b: Vec<f32>,
    w: Vec<f32>,
}

impl AccumCanvas {
    fn new(pad_w: u32, pad_h: u32) -> Self {
        let px_total = (pad_w * pad_h) as usize;
        Self {
            pad_w,
            r: vec![0.0; px_total],
            g: vec![0.0; px_total],
            b: vec![0.0; px_total],
            w: vec![0.0; px_total],
        }
    }

    fn accumulate_tile(&mut self, tile: PisaTile, out_tile: &RgbaImage) {
        let raw = out_tile.as_raw();
        let pw = self.pad_w as usize;
        for y in 0..PISA_TILE_SIDE {
            let wy = feather_weight_1d(y);
            let dst_y = (tile.y + y) as usize * pw;
            let src_y = y as usize * PISA_TILE_SIDE as usize * 4;
            for x in 0..PISA_TILE_SIDE {
                let weight = wy * feather_weight_1d(x);
                let di = dst_y + (tile.x + x) as usize;
                let si = src_y + x as usize * 4;
                self.r[di] += raw[si] as f32 * weight;
                self.g[di] += raw[si + 1] as f32 * weight;
                self.b[di] += raw[si + 2] as f32 * weight;
                self.w[di] += weight;
            }
        }
    }

    fn resolve(&self, base_unpadded: &RgbaImage) -> RgbaImage {
        let out_w = base_unpadded.width();
        let out_h = base_unpadded.height();
        let mut out = base_unpadded.clone();
        let pw = self.pad_w as usize;
        let raw_out = out.as_mut();
        let stride = out_w as usize * 4;
        for y in 0..out_h as usize {
            let row = &mut raw_out[y * stride..(y + 1) * stride];
            let acc_row = y * pw;
            for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let weight = self.w[acc_row + x];
                if weight > 0.0 {
                    let inv = 1.0 / weight;
                    px[0] = (self.r[acc_row + x] * inv).round().clamp(0.0, 255.0) as u8;
                    px[1] = (self.g[acc_row + x] * inv).round().clamp(0.0, 255.0) as u8;
                    px[2] = (self.b[acc_row + x] * inv).round().clamp(0.0, 255.0) as u8;
                    px[3] = 255;
                }
            }
        }
        out
    }
}

/// Runs bilateral deblocking -> smooth upsample -> tiled PiSA-Lite 1-step diffusion
/// -> feather blend -> wavelet color fix over `src_roi`.
pub fn run_scene(
    sess: &mut PisaSession,
    src_roi: &RgbaImage,
    target_dims: [u32; 2],
    cancel_check: &dyn Fn() -> bool,
    mut on_tile: Option<TileProgressCallback<'_>>,
) -> Result<Option<(RgbaImage, PisaRunStats)>, String> {
    let t_job = Instant::now();
    let [out_w, out_h] = [target_dims[0].max(2), target_dims[1].max(2)];

    let prepped = if src_roi.width().max(src_roi.height()) <= 1280 {
        bilateral_deblock_lowres(src_roi, 2, 1.5, 22.0)
    } else {
        let capped_w = (src_roi.width() / 2).max(2);
        let capped_h = (src_roi.height() / 2).max(2);
        let down = image::imageops::resize(src_roi, capped_w, capped_h, FilterType::Triangle);
        bilateral_deblock_lowres(&down, 2, 1.5, 22.0)
    };
    if cancel_check() {
        return Ok(None);
    }

    let base_unpadded = image::imageops::resize(&prepped, out_w, out_h, FilterType::Triangle);
    let base_padded = reflect_pad_to_at_least_512(&base_unpadded);
    let pad_w = base_padded.width();
    let pad_h = base_padded.height();
    let tiles = plan_pisa_tiles(pad_w, pad_h);
    let total_tiles = tiles.len().max(1);

    let mut acc = AccumCanvas::new(pad_w, pad_h);
    let mut first_tile_ms = 0.0f32;
    let mut steady_sum_ms = 0.0f32;
    let mut steady_cnt = 0usize;

    for (idx, &tile) in tiles.iter().enumerate() {
        if cancel_check() {
            return Ok(None);
        }
        let crop =
            image::imageops::crop_imm(&base_padded, tile.x, tile.y, PISA_TILE_SIDE, PISA_TILE_SIDE)
                .to_image();
        let (out_tile, tile_ms) = run_tile_512(sess, &crop)?;
        if idx == 0 {
            first_tile_ms = tile_ms;
        } else {
            steady_sum_ms += tile_ms;
            steady_cnt += 1;
        }

        acc.accumulate_tile(tile, &out_tile);

        if let Some(cb) = on_tile.as_deref_mut() {
            let partial = acc.resolve(&base_unpadded);
            cb(idx + 1, total_tiles, &partial);
        }
    }

    let blended = acc.resolve(&base_unpadded);
    let color_fixed = wavelet_color_fix(&blended, &base_unpadded);
    let mean_steady_ms = if steady_cnt > 0 {
        steady_sum_ms / steady_cnt as f32
    } else {
        first_tile_ms
    };
    Ok(Some((
        color_fixed,
        PisaRunStats {
            tile_count: total_tiles,
            first_tile_ms,
            mean_steady_ms,
            total_ms: t_job.elapsed().as_secs_f32() * 1000.0,
        },
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pisa_tile_grid_covers_all_aspect_ratios() {
        for (w, h) in [(256, 256), (384, 700), (512, 768), (768, 512), (1920, 1080)] {
            let pw = w.max(PISA_TILE_SIDE);
            let ph = h.max(PISA_TILE_SIDE);
            let tiles = plan_pisa_tiles(w, h);
            assert!(!tiles.is_empty());
            let mut hits = vec![0u32; (pw * ph) as usize];
            for t in &tiles {
                assert!(t.x + PISA_TILE_SIDE <= pw);
                assert!(t.y + PISA_TILE_SIDE <= ph);
                for yy in t.y..t.y + PISA_TILE_SIDE {
                    for xx in t.x..t.x + PISA_TILE_SIDE {
                        hits[(yy * pw + xx) as usize] += 1;
                    }
                }
            }
            assert!(
                hits.iter().all(|&c| c >= 1),
                "uncovered pixel for {w}x{h}"
            );
        }
    }

    #[test]
    fn wavelet_color_fix_preserves_mean_color_and_detail() {
        let guide: RgbaImage = ImageBuffer::from_pixel(128, 128, Rgba([200, 120, 80, 255]));
        // Shifted mean target with high-freq checkerboard detail
        let mut target: RgbaImage = ImageBuffer::from_fn(128, 128, |x, y| {
            let d = if (x ^ y) & 1 == 0 { 10i16 } else { -10i16 };
            Rgba([
                (140 + d).clamp(0, 255) as u8,
                (160 + d).clamp(0, 255) as u8,
                (180 + d).clamp(0, 255) as u8,
                255,
            ])
        });
        let fixed = wavelet_color_fix(&target, &guide);
        let (mut sr, mut sg, mut sb) = (0f64, 0f64, 0f64);
        for p in fixed.pixels() {
            sr += p[0] as f64;
            sg += p[1] as f64;
            sb += p[2] as f64;
        }
        let n = (128 * 128) as f64;
        assert!((sr / n - 200.0).abs() < 3.0);
        assert!((sg / n - 120.0).abs() < 3.0);
        assert!((sb / n - 80.0).abs() < 3.0);
        // Check high-frequency contrast between adjacent pixels was preserved
        let p0 = fixed.get_pixel(64, 64)[0] as i32;
        let p1 = fixed.get_pixel(65, 64)[0] as i32;
        assert!((p0 - p1).abs() >= 15);
        target = fixed;
        assert_eq!(target.dimensions(), (128, 128));
    }
}
