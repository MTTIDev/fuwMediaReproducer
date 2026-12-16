//! Minimalist dark UI theme and vector painting helpers for `fuwMediaReproducer`.

use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, Margin, Mesh, Painter, Pos2, Shape, Stroke,
    TextureId, ThemePreference, Visuals,
};
use eframe::epaint::Vertex;

pub const BG_CANVAS: Color32 = Color32::from_rgb(14, 15, 18); // #0E0F12
pub const BG_BAR: Color32 = Color32::from_rgb(23, 25, 32); // #171920
pub const BG_BAR_ALPHA: Color32 = Color32::from_rgba_premultiplied(21, 23, 30, 232);
pub const BG_SURFACE: Color32 = Color32::from_rgb(31, 34, 44);
pub const BG_SURFACE_HOVER: Color32 = Color32::from_rgb(44, 49, 63);
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(48, 53, 68);
pub const ACCENT: Color32 = Color32::from_rgb(79, 156, 249); // #4F9CF9
pub const ACCENT_SOFT: Color32 = Color32::from_rgba_premultiplied(36, 72, 118, 120);
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(232, 235, 242);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(146, 154, 174);
pub const DANGER: Color32 = Color32::from_rgb(225, 86, 86);
pub const OVERLAY_PILL: Color32 = Color32::from_rgba_premultiplied(18, 20, 26, 215);

/// Applies the dark minimalist visual style to the `egui::Context`.
pub fn apply_theme(ctx: &egui::Context) {
    ctx.set_theme(ThemePreference::Dark);
    let mut visuals = Visuals::dark();
    visuals.window_fill = BG_BAR;
    visuals.panel_fill = BG_BAR;
    visuals.faint_bg_color = BG_SURFACE;
    visuals.extreme_bg_color = BG_CANVAS;
    visuals.window_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke = Stroke::new(1.2, ACCENT);
    visuals.override_text_color = Some(TEXT_PRIMARY);

    visuals.widgets.noninteractive.bg_fill = BG_BAR;
    visuals.widgets.noninteractive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_MUTED);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(7);

    visuals.widgets.inactive.bg_fill = BG_SURFACE;
    visuals.widgets.inactive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.2, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(7);

    visuals.widgets.hovered.bg_fill = BG_SURFACE_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_SURFACE_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(7);

    visuals.widgets.active.bg_fill = ACCENT_SOFT;
    visuals.widgets.active.weak_bg_fill = ACCENT_SOFT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(7);

    let mut style = (*ctx.global_style()).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = vec2(6.0, 6.0);
    style.spacing.button_padding = vec2(8.0, 5.0);
    ctx.set_global_style(style);
}

pub fn bar_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_BAR)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .inner_margin(Margin::symmetric(10, 6))
}

pub fn canvas_frame() -> egui::Frame {
    egui::Frame::new().fill(BG_CANVAS)
}

pub fn overlay_pill_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(OVERLAY_PILL)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(12, 8))
}

/// Paints a texture onto an arbitrary (possibly rotated) 4-point quad whose
/// vertices correspond to UVs `(0,0), (1,0), (1,1), (0,1)`.
pub fn paint_rotated_texture(
    painter: &Painter,
    tex_id: TextureId,
    quad: [Pos2; 4],
    tint: Color32,
) {
    let mut mesh = Mesh::with_texture(tex_id);
    let uvs = [
        pos2(0.0, 0.0),
        pos2(1.0, 0.0),
        pos2(1.0, 1.0),
        pos2(0.0, 1.0),
    ];
    for i in 0..4 {
        mesh.vertices.push(Vertex {
            pos: quad[i],
            uv: uvs[i],
            color: tint,
        });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// Draws a crisp left or right chevron arrow.
pub fn paint_chevron(painter: &Painter, center: Pos2, half_size: f32, right: bool, color: Color32) {
    let dir = if right { 1.0 } else { -1.0 };
    let dx = half_size * 0.45 * dir;
    let dy = half_size * 0.85;
    let stroke = Stroke::new(2.6, color);
    let tip = pos2(center.x + dx, center.y);
    let top = pos2(center.x - dx, center.y - dy);
    let bot = pos2(center.x - dx, center.y + dy);
    painter.line_segment([top, tip], stroke);
    painter.line_segment([tip, bot], stroke);
}

/// Draws a crisp right-pointing play triangle.
pub fn paint_play_icon(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    let pts = vec![
        pos2(center.x - radius * 0.45, center.y - radius * 0.78),
        pos2(center.x + radius * 0.85, center.y),
        pos2(center.x - radius * 0.45, center.y + radius * 0.78),
    ];
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Draws crisp double vertical pause bars.
pub fn paint_pause_icon(painter: &Painter, center: Pos2, half_size: f32, color: Color32) {
    let bar_w = (half_size * 0.42).max(2.5);
    let gap = (half_size * 0.28).max(2.0);
    let left = egui::Rect::from_center_size(
        pos2(center.x - gap - bar_w * 0.5, center.y),
        vec2(bar_w, half_size * 1.5),
    );
    let right = egui::Rect::from_center_size(
        pos2(center.x + gap + bar_w * 0.5, center.y),
        vec2(bar_w, half_size * 1.5),
    );
    painter.rect_filled(left, CornerRadius::same(1), color);
    painter.rect_filled(right, CornerRadius::same(1), color);
}
