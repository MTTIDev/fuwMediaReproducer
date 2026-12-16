//! Shared fast tiled ONNX super-resolution planner and inference loop.
//!
//! Uses shifted edge tiles and midpoint overlap cuts so every pixel in the ROI
//! is computed cleanly (zero seam blending distortion, deterministic boundaries)
//! and copies rows as contiguous byte slices rather than per-pixel lookups.

use std::time::Instant;

use image::{ImageBuffer, Rgba, RgbaImage};
use ort::session::Session;
use ort::value::TensorRef;

#[inline]
pub fn reflect_index(idx: i32, len: i32) -> u32 {
    if len <= 1 {
        return 0;
    }
    let mut i = idx;
    while i < 0 || i >= len {
        if i < 0 {
            i = -i;
        }
        if i >= len {
            i = 2 * len - 2 - i;
        }
    }
    i as u32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedTile {
    /// Tile top-left in ROI space (before subtracting `pad`).
    pub origin_x: u32,
    pub origin_y: u32,
    /// Destination X/Y in 1× ROI space after midpoint seam cut.
    pub dst_x: u32,
    pub dst_y: u32,
    /// Valid width/height in 1× ROI space kept from this tile.
    pub valid_w: u32,
    pub valid_h: u32,
    /// Offset inside the inner `[pad .. tile_in - pad)` area where valid region starts.
    pub inner_off_x: u32,
    pub inner_off_y: u32,
}

fn plan_axis(len: u32, tile_inner: u32) -> Vec<(u32, u32, u32, u32)> {
    // Returns (origin, dst_start, valid_len, inner_off) per span along one axis.
    if len == 0 || tile_inner == 0 {
        return Vec::new();
    }
    if len <= tile_inner {
        return vec![(0, 0, len, 0)];
    }
    let count = len.div_ceil(tile_inner);
    let mut origins = Vec::with_capacity(count as usize);
    for i in 0..count {
        let ox = if i + 1 == count {
            len - tile_inner
        } else {
            i * tile_inner
        };
        origins.push(ox);
    }

    let mut cuts = Vec::with_capacity(origins.len().saturating_sub(1));
    for w in origins.windows(2) {
        let left_end = w[0] + tile_inner;
        let right_start = w[1];
        cuts.push((left_end + right_start) / 2);
    }

    let mut spans = Vec::with_capacity(origins.len());
    for (i, &ox) in origins.iter().enumerate() {
        let start = if i == 0 { 0 } else { cuts[i - 1] };
        let end = if i + 1 == origins.len() { len } else { cuts[i] };
        spans.push((ox, start, end - start, start - ox));
    }
    spans
}

/// Plans tiles covering `[0, roi_w) × [0, roi_h)` with shifted edge tiles and
/// exact midpoint cuts so every output pixel is written once and only once.
pub fn plan_tiles(roi_w: u32, roi_h: u32, tile_in: u32, tile_pad: u32) -> Vec<PlannedTile> {
    let tile_inner = tile_in.saturating_sub(tile_pad.saturating_mul(2));
    if roi_w == 0 || roi_h == 0 || tile_inner == 0 {
        return Vec::new();
    }
    let xs = plan_axis(roi_w, tile_inner);
    let ys = plan_axis(roi_h, tile_inner);
    let mut tiles = Vec::with_capacity(xs.len() * ys.len());
    for &(oy, dst_y, valid_h, inner_off_y) in &ys {
        for &(ox, dst_x, valid_w, inner_off_x) in &xs {
            tiles.push(PlannedTile {
                origin_x: ox,
                origin_y: oy,
                dst_x,
                dst_y,
                valid_w,
                valid_h,
                inner_off_x,
                inner_off_y,
            });
        }
    }
    tiles
}

/// Counts non-finite (NaN / Inf) values in an output slice (used in benchmarks).
pub fn count_non_finite(data: &[f32]) -> usize {
    data.iter().filter(|v| !v.is_finite()).count()
}

/// Statistics produced by a completed [`run_tiled_inference`] pass.
#[derive(Debug, Clone, Copy)]
pub struct TiledRunStats {
    pub scale: u32,
    pub tile_count: usize,
    pub first_tile_ms: f32,
    pub mean_steady_ms: f32,
    pub total_ms: f32,
    pub non_finite_values: usize,
}

#[allow(clippy::too_many_arguments)]
fn fill_tile_nchw(
    full_img: &RgbaImage,
    crop_x: u32,
    crop_y: u32,
    origin_x: u32,
    origin_y: u32,
    tile_in: u32,
    tile_pad: u32,
    input_buf: &mut [f32],
) {
    let full_w = full_img.width() as i32;
    let full_h = full_img.height() as i32;
    let raw = full_img.as_raw();
    let row_stride = full_img.width() as usize * 4;
    let side = tile_in as usize;
    let plane = side * side;
    let base_x = crop_x as i32 + origin_x as i32 - tile_pad as i32;
    let base_y = crop_y as i32 + origin_y as i32 - tile_pad as i32;

    let (r_plane, rest) = input_buf.split_at_mut(plane);
    let (g_plane, b_plane) = rest.split_at_mut(plane);

    let x_contiguous = base_x >= 0 && base_x + tile_in as i32 <= full_w;

    for y in 0..side {
        let ry = reflect_index(base_y + y as i32, full_h) as usize;
        let src_row = &raw[ry * row_stride..(ry + 1) * row_stride];
        let dst_off = y * side;

        if x_contiguous {
            let sx = base_x as usize * 4;
            let row_slice = &src_row[sx..sx + side * 4];
            for (x, px) in row_slice.as_chunks::<4>().0.iter().enumerate() {
                let di = dst_off + x;
                r_plane[di] = px[0] as f32 * (1.0 / 255.0);
                g_plane[di] = px[1] as f32 * (1.0 / 255.0);
                b_plane[di] = px[2] as f32 * (1.0 / 255.0);
            }
        } else {
            for x in 0..side {
                let rx = reflect_index(base_x + x as i32, full_w) as usize * 4;
                let di = dst_off + x;
                r_plane[di] = src_row[rx] as f32 * (1.0 / 255.0);
                g_plane[di] = src_row[rx + 1] as f32 * (1.0 / 255.0);
                b_plane[di] = src_row[rx + 2] as f32 * (1.0 / 255.0);
            }
        }
    }
}

pub type TileProgressCallback<'a> = &'a mut dyn FnMut(usize, usize, &RgbaImage);

/// Runs tiled ONNX inference on `crop_rect` within `full_img`.
/// Optionally invokes `on_tile(done, total, &partial_rgba)` after each tile.
#[allow(clippy::too_many_arguments)]
pub fn run_tiled_inference(
    session: &mut Session,
    full_img: &RgbaImage,
    crop_rect: [u32; 4],
    tile_in: u32,
    tile_pad: u32,
    cancel_check: &dyn Fn() -> bool,
    mut on_tile: Option<TileProgressCallback<'_>>,
) -> Result<Option<(RgbaImage, TiledRunStats)>, String> {
    let [cx, cy, cw, ch] = crop_rect;
    if cw == 0 || ch == 0 {
        return Err("empty crop rectangle".into());
    }
    if cx.saturating_add(cw) > full_img.width() || cy.saturating_add(ch) > full_img.height() {
        return Err("crop rectangle out of image bounds".into());
    }
    let tiles = plan_tiles(cw, ch, tile_in, tile_pad);
    if tiles.is_empty() {
        return Err("no tiles planned".into());
    }

    let side = tile_in as usize;
    let plane = side * side;
    let mut input_buf = vec![0.0f32; 3 * plane];
    let mut out_img: Option<RgbaImage> = None;
    let mut out_scale = 4u32;

    let total_tiles = tiles.len();
    let job_start = Instant::now();
    let mut first_tile_ms = 0.0f32;
    let mut steady_sum_ms = 0.0f32;
    let mut steady_cnt = 0usize;
    let mut non_finite = 0usize;

    for (idx, tile) in tiles.iter().enumerate() {
        if cancel_check() {
            return Ok(None);
        }

        fill_tile_nchw(
            full_img,
            cx,
            cy,
            tile.origin_x,
            tile.origin_y,
            tile_in,
            tile_pad,
            &mut input_buf,
        );

        let t0 = Instant::now();
        let tensor = TensorRef::from_array_view(([1usize, 3, side, side], &*input_buf))
            .map_err(|e| e.to_string())?;
        let outputs = session
            .run(ort::inputs![tensor])
            .map_err(|e| e.to_string())?;
        let tile_ms = t0.elapsed().as_secs_f32() * 1000.0;
        if idx == 0 {
            first_tile_ms = tile_ms;
        } else {
            steady_sum_ms += tile_ms;
            steady_cnt += 1;
        }

        if outputs.len() == 0 {
            return Err("ONNX model returned zero outputs".into());
        }
        let (out_shape, out_data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?;
        let dims: &[i64] = out_shape;
        if dims.len() != 4 || dims[1] != 3 || dims[2] <= 0 || dims[3] <= 0 {
            return Err(format!("Unexpected ONNX output shape: {dims:?}"));
        }
        let out_h = dims[2] as usize;
        let out_w = dims[3] as usize;
        let scale = (out_h as u32) / tile_in;
        if scale == 0 || (scale * tile_in) as usize != out_h || out_w != out_h {
            return Err(format!("Unexpected ONNX tile output size: {out_w}x{out_h}"));
        }

        non_finite += count_non_finite(out_data);

        if out_img.is_none() {
            out_scale = scale;
            out_img = Some(ImageBuffer::from_pixel(
                cw * scale,
                ch * scale,
                Rgba([0, 0, 0, 255]),
            ));
        }

        let dst = out_img.as_mut().expect("allocated");
        let dst_stride = dst.width() as usize * 4;
        let dst_raw = dst.as_mut();
        let out_plane = out_w * out_h;
        let su = scale as usize;

        let src_base_x = (tile_pad + tile.inner_off_x) as usize * su;
        let src_base_y = (tile_pad + tile.inner_off_y) as usize * su;
        let copy_w = tile.valid_w as usize * su;
        let copy_h = tile.valid_h as usize * su;
        let dst_base_x = tile.dst_x as usize * su * 4;
        let dst_base_y = tile.dst_y as usize * su;

        let (r_out, gb_out) = out_data.split_at(out_plane);
        let (g_out, b_out) = gb_out.split_at(out_plane);

        for dy in 0..copy_h {
            let sy = src_base_y + dy;
            let src_off = sy * out_w + src_base_x;
            let dst_off = (dst_base_y + dy) * dst_stride + dst_base_x;

            let r_row = &r_out[src_off..src_off + copy_w];
            let g_row = &g_out[src_off..src_off + copy_w];
            let b_row = &b_out[src_off..src_off + copy_w];
            let dst_row = &mut dst_raw[dst_off..dst_off + copy_w * 4];

            for (dx, px) in dst_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                px[0] = (r_row[dx].clamp(0.0, 1.0) * 255.0).round() as u8;
                px[1] = (g_row[dx].clamp(0.0, 1.0) * 255.0).round() as u8;
                px[2] = (b_row[dx].clamp(0.0, 1.0) * 255.0).round() as u8;
                px[3] = 255;
            }
        }

        if let Some(cb) = on_tile.as_deref_mut() {
            cb(idx + 1, total_tiles, dst);
        }
    }

    let mut dst = out_img.ok_or_else(|| "no tiles processed".to_string())?;
    upsample_crop_alpha_if_needed(full_img, crop_rect, out_scale, &mut dst);

    let mean_steady_ms = if steady_cnt > 0 {
        steady_sum_ms / steady_cnt as f32
    } else {
        first_tile_ms
    };
    let stats = TiledRunStats {
        scale: out_scale,
        tile_count: total_tiles,
        first_tile_ms,
        mean_steady_ms,
        total_ms: job_start.elapsed().as_secs_f32() * 1000.0,
        non_finite_values: non_finite,
    };
    Ok(Some((dst, stats)))
}

fn upsample_crop_alpha_if_needed(
    full_img: &RgbaImage,
    crop_rect: [u32; 4],
    scale: u32,
    dst: &mut RgbaImage,
) {
    let [cx, cy, cw, ch] = crop_rect;
    let raw = full_img.as_raw();
    let src_stride = full_img.width() as usize * 4;
    let mut has_alpha = false;
    'scan: for y in 0..ch as usize {
        let row = &raw[(cy as usize + y) * src_stride + cx as usize * 4..][..cw as usize * 4];
        for px in row.as_chunks::<4>().0 {
            if px[3] < 255 {
                has_alpha = true;
                break 'scan;
            }
        }
    }
    if !has_alpha {
        return;
    }
    let dw = dst.width() as usize;
    let dh = dst.height() as usize;
    let dst_raw = dst.as_mut();
    let s = scale as f32;
    for dy in 0..dh {
        let sy_f = ((dy as f32 + 0.5) / s - 0.5).clamp(0.0, (ch - 1) as f32);
        let y0 = sy_f.floor() as usize;
        let y1 = (y0 + 1).min(ch as usize - 1);
        let fy = sy_f - y0 as f32;
        let r0 = (cy as usize + y0) * src_stride + cx as usize * 4;
        let r1 = (cy as usize + y1) * src_stride + cx as usize * 4;
        let dst_row = &mut dst_raw[dy * dw * 4..(dy + 1) * dw * 4];

        for (dx, px) in dst_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let sx_f = ((dx as f32 + 0.5) / s - 0.5).clamp(0.0, (cw - 1) as f32);
            let x0 = sx_f.floor() as usize;
            let x1 = (x0 + 1).min(cw as usize - 1);
            let fx = sx_f - x0 as f32;

            let a00 = raw[r0 + x0 * 4 + 3] as f32;
            let a10 = raw[r0 + x1 * 4 + 3] as f32;
            let a01 = raw[r1 + x0 * 4 + 3] as f32;
            let a11 = raw[r1 + x1 * 4 + 3] as f32;
            let top = a00 + (a10 - a00) * fx;
            let bot = a01 + (a11 - a01) * fx;
            px[3] = (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_tiles_exact_single_coverage_all_sizes() {
        for &(w, h, tile_in, pad) in &[
            (100, 80, 384, 16),
            (352, 352, 384, 16),
            (353, 353, 384, 16),
            (854, 480, 384, 16),
            (1280, 720, 384, 16),
            (1920, 1080, 512, 16),
            (1024, 1024, 288, 16),
        ] {
            let tiles = plan_tiles(w, h, tile_in, pad);
            assert!(!tiles.is_empty());
            let mut hits = vec![0u32; (w * h) as usize];
            let tile_inner = tile_in - pad * 2;
            for t in &tiles {
                assert!(t.inner_off_x + t.valid_w <= tile_inner);
                assert!(t.inner_off_y + t.valid_h <= tile_inner);
                for y in t.dst_y..t.dst_y + t.valid_h {
                    for x in t.dst_x..t.dst_x + t.valid_w {
                        hits[(y * w + x) as usize] += 1;
                    }
                }
            }
            assert!(
                hits.iter().all(|&c| c == 1),
                "coverage mismatch on {w}x{h} (min={}, max={})",
                hits.iter().min().copied().unwrap_or(0),
                hits.iter().max().copied().unwrap_or(0)
            );
        }
    }
}
