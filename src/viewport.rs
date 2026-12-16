//! Unified zoom / pan / rotation math shared by images and videos.
//!
//! Coordinates: `content` is the unrotated media size in physical pixels;
//! `avail` / `rect` are in logical `egui` points; `ppp` is
//! `ctx.pixels_per_point()`. `pan` is the offset (in logical points) of the
//! media centre from the view centre.

use eframe::egui::{pos2, vec2, Pos2, Rect, Vec2};

/// Physical zoom limits (`1.0` = exact 1:1 physical pixel mapping).
pub const MIN_ZOOM: f32 = 0.05;
pub const MAX_ZOOM: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ZoomMode {
    /// Fit the whole media inside the window.
    Fit,
    /// Explicit logical scale factor (1 logical point per `1/scale` media pixels).
    Custom(f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub mode: ZoomMode,
    pub pan: Vec2,
    /// Quarter turns clockwise (0..=3).
    pub rotation: u8,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            mode: ZoomMode::Fit,
            pan: Vec2::ZERO,
            rotation: 0,
        }
    }
}

#[inline]
fn clean_ppp(ppp: f32) -> f32 {
    if ppp.is_finite() && ppp >= 0.5 {
        ppp
    } else {
        1.0
    }
}

/// Size of the content after applying `rotation` quarter turns.
pub fn rotated_size(content: Vec2, rotation: u8) -> Vec2 {
    if rotation % 2 == 1 {
        vec2(content.y, content.x)
    } else {
        content
    }
}

/// Rotates a vector by `rotation` quarter turns clockwise (screen coords, y down).
pub fn rotate_vec(v: Vec2, rotation: u8) -> Vec2 {
    match rotation % 4 {
        0 => v,
        1 => vec2(-v.y, v.x),
        2 => vec2(-v.x, -v.y),
        _ => vec2(v.y, -v.x),
    }
}

/// Logical scale (points per media pixel) that fits `content` (rotated) inside
/// `avail` points. When `allow_upscale` is false, small media is capped at
/// exact 1:1 physical pixels (`1.0 / ppp`).
pub fn fit_scale(content: Vec2, avail: Vec2, rotation: u8, allow_upscale: bool, ppp: f32) -> f32 {
    let ppp = clean_ppp(ppp);
    let rs = rotated_size(content, rotation);
    if rs.x <= 0.0 || rs.y <= 0.0 || avail.x <= 0.0 || avail.y <= 0.0 {
        return 1.0 / ppp;
    }
    let s = (avail.x / rs.x).min(avail.y / rs.y);
    if allow_upscale {
        s
    } else {
        s.min(1.0 / ppp)
    }
}

impl Viewport {
    pub fn reset(&mut self) {
        self.mode = ZoomMode::Fit;
        self.pan = Vec2::ZERO;
    }

    pub fn reset_all(&mut self) {
        *self = Self::default();
    }

    pub fn is_fit(&self) -> bool {
        matches!(self.mode, ZoomMode::Fit)
    }

    /// Logical scale factor (points per media pixel) for `content` in `avail` points.
    pub fn scale(&self, content: Vec2, avail: Vec2, allow_upscale: bool, ppp: f32) -> f32 {
        match self.mode {
            ZoomMode::Fit => fit_scale(content, avail, self.rotation, allow_upscale, ppp),
            ZoomMode::Custom(s) => s,
        }
    }

    /// Logical scale corresponding to exact 1:1 physical pixels.
    pub fn actual_size_scale(ppp: f32) -> f32 {
        1.0 / clean_ppp(ppp)
    }

    /// Effective physical pixel scale (`1.0` = 1 display pixel per media pixel = 100%).
    pub fn physical_scale(
        &self,
        content: Vec2,
        avail: Vec2,
        allow_upscale: bool,
        ppp: f32,
    ) -> f32 {
        let ppp = clean_ppp(ppp);
        self.scale(content, avail, allow_upscale, ppp) * ppp
    }

    pub fn rotate_cw(&mut self) {
        self.rotation = (self.rotation + 1) % 4;
        self.pan = rotate_vec(self.pan, 1);
    }

    pub fn rotate_ccw(&mut self) {
        self.rotation = (self.rotation + 3) % 4;
        self.pan = rotate_vec(self.pan, 3);
    }

    /// Sets an absolute physical zoom (`1.0` = 1:1 physical pixels) keeping the view centre fixed.
    pub fn set_physical_zoom(
        &mut self,
        new_phys_scale: f32,
        content: Vec2,
        avail: Vec2,
        allow_upscale: bool,
        ppp: f32,
    ) {
        let ppp = clean_ppp(ppp);
        let old = self.scale(content, avail, allow_upscale, ppp);
        let new_logical = new_phys_scale.clamp(MIN_ZOOM, MAX_ZOOM) / ppp;
        if old > 0.0 {
            self.pan *= new_logical / old;
        }
        self.mode = ZoomMode::Custom(new_logical);
        self.clamp_pan(content, avail, allow_upscale, ppp);
    }

    /// Multiplies the zoom by `factor`, keeping the content point under
    /// `anchor` (in points relative to the view centre) fixed on screen.
    pub fn zoom_at(
        &mut self,
        factor: f32,
        anchor: Vec2,
        content: Vec2,
        avail: Vec2,
        allow_upscale: bool,
        ppp: f32,
    ) {
        let ppp = clean_ppp(ppp);
        let old = self.scale(content, avail, allow_upscale, ppp);
        let new = (old * factor).clamp(MIN_ZOOM / ppp, MAX_ZOOM / ppp);
        if old <= 0.0 || (new - old).abs() < f32::EPSILON {
            return;
        }
        let q = (anchor - self.pan) / old;
        self.pan = anchor - q * new;
        self.mode = ZoomMode::Custom(new);
        self.clamp_pan(content, avail, allow_upscale, ppp);
    }

    /// Pans by a logical screen-space delta.
    pub fn pan_by(&mut self, delta: Vec2, content: Vec2, avail: Vec2, allow_upscale: bool, ppp: f32) {
        self.pan += delta;
        self.clamp_pan(content, avail, allow_upscale, ppp);
    }

    /// Keeps the media centred when smaller than the view, and prevents dragging past edges.
    pub fn clamp_pan(&mut self, content: Vec2, avail: Vec2, allow_upscale: bool, ppp: f32) {
        let s = self.scale(content, avail, allow_upscale, ppp);
        let disp = rotated_size(content, self.rotation) * s;
        let max = ((disp - avail) * 0.5).max(Vec2::ZERO);
        self.pan.x = self.pan.x.clamp(-max.x, max.x);
        self.pan.y = self.pan.y.clamp(-max.y, max.y);
    }

    /// Logical screen-space corners of the media quad, matching UVs
    /// `(0,0) (1,0) (1,1) (0,1)` of the unrotated media.
    pub fn quad(&self, content: Vec2, rect: Rect, allow_upscale: bool, ppp: f32) -> [Pos2; 4] {
        self.sub_quad(content, Vec2::ZERO, content, rect, allow_upscale, ppp)
    }

    /// Logical screen-space corners matching UVs `(0,0) (1,0) (1,1) (0,1)` for
    /// the unrotated content sub-rectangle `[sub_min..sub_max]`.
    pub fn sub_quad(
        &self,
        content: Vec2,
        sub_min: Vec2,
        sub_max: Vec2,
        rect: Rect,
        allow_upscale: bool,
        ppp: f32,
    ) -> [Pos2; 4] {
        let s = self.scale(content, rect.size(), allow_upscale, ppp);
        let c = rect.center() + self.pan;
        let half = content * 0.5;
        let corners = [
            sub_min,
            vec2(sub_max.x, sub_min.y),
            sub_max,
            vec2(sub_min.x, sub_max.y),
        ];
        corners.map(|p| c + rotate_vec((p - half) * s, self.rotation))
    }

    /// Bounding box `[x, y, w, h]` in unrotated content pixels of the currently
    /// visible portion of `content` inside `rect`.
    pub fn visible_content_rect(
        &self,
        content: Vec2,
        rect: Rect,
        allow_upscale: bool,
        ppp: f32,
    ) -> Option<[u32; 4]> {
        if content.x <= 0.0 || content.y <= 0.0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
            return None;
        }
        let corners = [
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
        ];
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for p in corners {
            let cp = self.screen_to_content(p, content, rect, allow_upscale, ppp);
            min_x = min_x.min(cp.x);
            min_y = min_y.min(cp.y);
            max_x = max_x.max(cp.x);
            max_y = max_y.max(cp.y);
        }
        let cw = content.x.floor() as u32;
        let ch = content.y.floor() as u32;
        if cw == 0 || ch == 0 {
            return None;
        }
        let x0 = (min_x.floor().max(0.0) as u32).min(cw);
        let y0 = (min_y.floor().max(0.0) as u32).min(ch);
        let x1 = (max_x.ceil().max(0.0) as u32).min(cw);
        let y1 = (max_y.ceil().max(0.0) as u32).min(ch);
        let w = x1.saturating_sub(x0);
        let h = y1.saturating_sub(y0);
        if w == 0 || h == 0 {
            None
        } else {
            Some([x0, y0, w, h])
        }
    }

    /// Like [`Self::quad`], except when unrotated (`rotation % 4 == 0`) and
    /// effectively 1:1 in physical pixels (`|phys_scale - 1.0| < 0.002`), snaps
    /// the top-left corner to an exact physical pixel boundary so every texel
    /// lands on an exact display pixel with zero subpixel filtering blur.
    pub fn quad_snapped(
        &self,
        content: Vec2,
        rect: Rect,
        allow_upscale: bool,
        ppp: f32,
    ) -> [Pos2; 4] {
        let ppp = clean_ppp(ppp);
        let phys = self.physical_scale(content, rect.size(), allow_upscale, ppp);
        if self.rotation.is_multiple_of(4) && (phys - 1.0).abs() < 0.002 {
            let center_px = (rect.center() + self.pan).to_vec2() * ppp;
            let min_px = (center_px - content * 0.5).round();
            let max_px = min_px + content;
            let min = (min_px / ppp).to_pos2();
            let max = (max_px / ppp).to_pos2();
            [min, pos2(max.x, min.y), max, pos2(min.x, max.y)]
        } else {
            self.quad(content, rect, allow_upscale, ppp)
        }
    }

    /// Axis-aligned bounding rect of the displayed media.
    pub fn display_rect(&self, content: Vec2, rect: Rect, allow_upscale: bool, ppp: f32) -> Rect {
        let q = self.quad(content, rect, allow_upscale, ppp);
        Rect::from_points(&q)
    }

    /// Maps a logical screen position to unrotated content pixel coordinates.
    pub fn screen_to_content(
        &self,
        p: Pos2,
        content: Vec2,
        rect: Rect,
        allow_upscale: bool,
        ppp: f32,
    ) -> Pos2 {
        let s = self.scale(content, rect.size(), allow_upscale, ppp);
        let rel = p - (rect.center() + self.pan);
        let unrot = rotate_vec(rel, (4 - self.rotation % 4) % 4) / s;
        pos2(unrot.x + content.x * 0.5, unrot.y + content.y * 0.5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: Vec2, b: Vec2) -> bool {
        (a - b).length() < 1e-3
    }

    #[test]
    fn fit_and_rotation() {
        let c = vec2(2000.0, 1000.0);
        let a = vec2(1000.0, 1000.0);
        assert!((fit_scale(c, a, 0, true, 1.0) - 0.5).abs() < 1e-6);
        assert!((fit_scale(c, a, 1, true, 1.0) - 0.5).abs() < 1e-6);
        let small = vec2(100.0, 50.0);
        assert!((fit_scale(small, a, 0, false, 1.0) - 1.0).abs() < 1e-6);
        assert!((fit_scale(small, a, 0, false, 2.0) - 0.5).abs() < 1e-6);
        assert!((fit_scale(small, a, 0, true, 1.0) - 10.0).abs() < 1e-6);
        assert_eq!(rotated_size(c, 1), vec2(1000.0, 2000.0));
    }

    #[test]
    fn hidpi_1_to_1_and_snapping() {
        let c = vec2(501.0, 301.0);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 800.0));
        let mut vp = Viewport::default();
        vp.set_physical_zoom(1.0, c, rect.size(), false, 1.5);
        assert!((vp.physical_scale(c, rect.size(), false, 1.5) - 1.0).abs() < 1e-5);
        let q = vp.quad_snapped(c, rect, false, 1.5);
        let min_px = q[0].to_vec2() * 1.5;
        let max_px = q[2].to_vec2() * 1.5;
        assert!((min_px.x - min_px.x.round()).abs() < 1e-4);
        assert!((min_px.y - min_px.y.round()).abs() < 1e-4);
        assert!(approx(max_px - min_px, c));
    }

    #[test]
    fn zoom_anchor_is_fixed() {
        let c = vec2(4000.0, 3000.0);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let mut vp = Viewport::default();
        let cursor = pos2(600.0, 200.0);
        let before = vp.screen_to_content(cursor, c, rect, true, 1.25);
        vp.zoom_at(3.0, cursor - rect.center(), c, rect.size(), true, 1.25);
        let after = vp.screen_to_content(cursor, c, rect, true, 1.25);
        assert!(approx(before.to_vec2(), after.to_vec2()), "{before:?} vs {after:?}");
    }

    #[test]
    fn rotation_quad() {
        let c = vec2(200.0, 100.0);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 1000.0));
        let mut vp = Viewport {
            mode: ZoomMode::Custom(1.0),
            ..Default::default()
        };
        let q0 = vp.quad(c, rect, true, 1.0);
        assert!(approx(q0[0].to_vec2(), vec2(400.0, 450.0)));
        vp.rotate_cw();
        let q = vp.quad(c, rect, true, 1.0);
        assert!(approx(q[0].to_vec2(), vec2(550.0, 400.0)), "{:?}", q[0]);
        let r = vp.display_rect(c, rect, true, 1.0);
        assert!(approx(r.size(), vec2(100.0, 200.0)));
        let p = vp.screen_to_content(q[0], c, rect, true, 1.0);
        assert!(approx(p.to_vec2(), Vec2::ZERO), "{p:?}");
        for _ in 0..3 {
            vp.rotate_cw();
        }
        assert_eq!(vp.rotation, 0);
        vp.rotate_ccw();
        assert_eq!(vp.rotation, 3);
    }

    #[test]
    fn pan_clamping() {
        let c = vec2(1000.0, 1000.0);
        let avail = vec2(500.0, 500.0);
        let mut vp = Viewport {
            mode: ZoomMode::Custom(1.0),
            ..Default::default()
        };
        vp.pan_by(vec2(10_000.0, -10_000.0), c, avail, true, 1.0);
        assert!(approx(vp.pan, vec2(250.0, -250.0)));
        vp.mode = ZoomMode::Fit;
        vp.clamp_pan(c, avail, true, 1.0);
        assert!(approx(vp.pan, Vec2::ZERO));
        vp.set_physical_zoom(100.0, c, avail, true, 1.5);
        assert!((vp.physical_scale(c, avail, true, 1.5) - MAX_ZOOM).abs() < 1e-4);
    }

    #[test]
    fn sub_quad_and_visible_rect() {
        let c = vec2(2000.0, 1000.0);
        let rect = Rect::from_min_size(pos2(10.0, 20.0), vec2(800.0, 600.0));
        let mut vp = Viewport {
            mode: ZoomMode::Custom(2.0),
            pan: vec2(-120.0, 80.0),
            rotation: 0,
        };
        for rot in 0..4 {
            vp.rotation = rot;
            let q = vp.quad(c, rect, true, 1.0);
            let sq = vp.sub_quad(c, Vec2::ZERO, c, rect, true, 1.0);
            for i in 0..4 {
                assert!(approx(q[i].to_vec2(), sq[i].to_vec2()), "rot={rot} corner={i}");
            }
        }

        vp.rotation = 0;
        let vis = vp.visible_content_rect(c, rect, true, 1.0).unwrap();
        assert_eq!(vis, [860, 310, 400, 300]);

        vp.rotation = 1;
        let vis_rot = vp.visible_content_rect(c, rect, true, 1.0).unwrap();
        assert_eq!(vis_rot[2], 300);
        assert_eq!(vis_rot[3], 400);
    }
}
