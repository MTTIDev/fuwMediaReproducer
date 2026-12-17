//! Studio dark & light design system, typography (Inter + JetBrains Mono), and crisp vector icons.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Margin, Mesh, Painter, Pos2, Rect, Shape, Shadow, Stroke, StrokeKind, TextStyle, TextureId,
    ThemePreference, Vec2, Visuals,
};
use eframe::egui::style::{ScrollStyle, WidgetVisuals};
use eframe::epaint::Vertex;

use crate::settings::ThemeMode;

// ============================================================================
// Design Tokens (Dynamic Dark / Light Palette)
// ============================================================================

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub canvas: Color32,
    pub base: Color32,
    pub base_rgb: [u8; 3],
    pub surface_1: Color32,
    pub surface_2: Color32,
    pub surface_3: Color32,
    pub card_fill: Color32,
    pub popover_fill: Color32,

    pub hover: Color32,
    pub pressed: Color32,
    pub hairline: Color32,
    pub hairline_strong: Color32,

    pub text_hi: Color32,
    pub text_hi_rgb: [u8; 3],
    pub text_mid: Color32,
    pub text_lo: Color32,
    pub text_disabled: Color32,

    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_pressed: Color32,
    pub accent_tint: Color32,
    pub accent_ring: Color32,

    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub danger_fill: Color32,

    pub glass_fill: Color32,
    pub glass_edge: Color32,
    pub glass_highlight: Color32,
    pub pill_dark: Color32,
    pub pill_dark_text: Color32,
    pub backdrop: Color32,

    pub track_rail: Color32,
    pub track_ghost: Color32,
    pub play_btn_idle: Color32,

    pub shadow_e1_a: u8,
    pub shadow_e2_a: u8,
    pub shadow_e3_a: u8,
    pub shadow_e4_a: u8,
}

pub const DARK_PALETTE: ThemePalette = ThemePalette {
    is_dark: true,
    canvas: Color32::from_rgb(9, 10, 12),
    base: Color32::from_rgb(15, 17, 20),
    base_rgb: [15, 17, 20],
    surface_1: Color32::from_rgb(21, 24, 29),
    surface_2: Color32::from_rgb(28, 32, 39),
    surface_3: Color32::from_rgb(37, 42, 51),
    card_fill: Color32::from_rgb(28, 32, 39),
    popover_fill: Color32::from_rgb(28, 32, 39),

    hover: Color32::from_rgba_unmultiplied_const(255, 255, 255, 16),
    pressed: Color32::from_rgba_unmultiplied_const(255, 255, 255, 28),
    hairline: Color32::from_rgba_unmultiplied_const(255, 255, 255, 20),
    hairline_strong: Color32::from_rgba_unmultiplied_const(255, 255, 255, 36),

    text_hi: Color32::from_rgb(237, 239, 243),
    text_hi_rgb: [237, 239, 243],
    text_mid: Color32::from_rgb(161, 167, 179),
    text_lo: Color32::from_rgb(108, 115, 128),
    text_disabled: Color32::from_rgb(71, 77, 88),

    accent: Color32::from_rgb(76, 141, 255),
    accent_hover: Color32::from_rgb(111, 163, 255),
    accent_pressed: Color32::from_rgb(59, 118, 224),
    accent_tint: Color32::from_rgba_unmultiplied_const(76, 141, 255, 41),
    accent_ring: Color32::from_rgba_unmultiplied_const(76, 141, 255, 140),

    success: Color32::from_rgb(52, 211, 153),
    warning: Color32::from_rgb(251, 191, 36),
    danger: Color32::from_rgb(248, 113, 113),
    danger_fill: Color32::from_rgb(239, 68, 68),

    glass_fill: Color32::from_rgba_unmultiplied_const(14, 17, 22, 216),
    glass_edge: Color32::from_rgba_unmultiplied_const(255, 255, 255, 26),
    glass_highlight: Color32::from_rgba_unmultiplied_const(255, 255, 255, 14),
    pill_dark: Color32::from_rgba_unmultiplied_const(0, 0, 0, 185),
    pill_dark_text: Color32::WHITE,
    backdrop: Color32::from_rgba_unmultiplied_const(0, 0, 0, 140),

    track_rail: Color32::from_rgba_unmultiplied_const(255, 255, 255, 48),
    track_ghost: Color32::from_rgba_unmultiplied_const(255, 255, 255, 80),
    play_btn_idle: Color32::from_rgba_unmultiplied_const(255, 255, 255, 20),

    shadow_e1_a: 102,
    shadow_e2_a: 140,
    shadow_e3_a: 153,
    shadow_e4_a: 178,
};

pub const LIGHT_PALETTE: ThemePalette = ThemePalette {
    is_dark: false,
    canvas: Color32::from_rgb(238, 241, 245),
    base: Color32::from_rgb(247, 248, 250),
    base_rgb: [247, 248, 250],
    surface_1: Color32::from_rgb(255, 255, 255),
    surface_2: Color32::from_rgb(241, 244, 248),
    surface_3: Color32::from_rgb(226, 232, 240),
    card_fill: Color32::from_rgb(248, 250, 252),
    popover_fill: Color32::from_rgb(255, 255, 255),

    hover: Color32::from_rgba_unmultiplied_const(15, 23, 42, 14),
    pressed: Color32::from_rgba_unmultiplied_const(15, 23, 42, 26),
    hairline: Color32::from_rgba_unmultiplied_const(15, 23, 42, 24),
    hairline_strong: Color32::from_rgba_unmultiplied_const(15, 23, 42, 42),

    text_hi: Color32::from_rgb(15, 23, 42),
    text_hi_rgb: [15, 23, 42],
    text_mid: Color32::from_rgb(71, 85, 105),
    text_lo: Color32::from_rgb(100, 116, 139),
    text_disabled: Color32::from_rgb(148, 163, 184),

    accent: Color32::from_rgb(37, 99, 235),
    accent_hover: Color32::from_rgb(29, 78, 216),
    accent_pressed: Color32::from_rgb(30, 64, 175),
    accent_tint: Color32::from_rgba_unmultiplied_const(37, 99, 235, 28),
    accent_ring: Color32::from_rgba_unmultiplied_const(37, 99, 235, 130),

    success: Color32::from_rgb(5, 150, 105),
    warning: Color32::from_rgb(217, 119, 6),
    danger: Color32::from_rgb(220, 38, 38),
    danger_fill: Color32::from_rgb(220, 38, 38),

    glass_fill: Color32::from_rgba_unmultiplied_const(255, 255, 255, 234),
    glass_edge: Color32::from_rgba_unmultiplied_const(15, 23, 42, 28),
    glass_highlight: Color32::from_rgba_unmultiplied_const(255, 255, 255, 160),
    pill_dark: Color32::from_rgba_unmultiplied_const(15, 23, 42, 204),
    pill_dark_text: Color32::WHITE,
    backdrop: Color32::from_rgba_unmultiplied_const(15, 23, 42, 96),

    track_rail: Color32::from_rgba_unmultiplied_const(15, 23, 42, 42),
    track_ghost: Color32::from_rgba_unmultiplied_const(15, 23, 42, 74),
    play_btn_idle: Color32::from_rgba_unmultiplied_const(15, 23, 42, 18),

    shadow_e1_a: 24,
    shadow_e2_a: 38,
    shadow_e3_a: 48,
    shadow_e4_a: 64,
};

static ACTIVE_THEME: AtomicU8 = AtomicU8::new(0);

#[inline]
pub fn current_mode() -> ThemeMode {
    if ACTIVE_THEME.load(Ordering::Relaxed) == 1 {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    }
}

#[inline]
pub fn palette() -> &'static ThemePalette {
    if ACTIVE_THEME.load(Ordering::Relaxed) == 1 {
        &LIGHT_PALETTE
    } else {
        &DARK_PALETTE
    }
}

pub const AI: Color32 = Color32::from_rgb(167, 139, 250); // #A78BFA
pub const AI_2: Color32 = Color32::from_rgb(56, 189, 248); // #38BDF8

pub const R_CTRL: u8 = 8;
pub const R_POPOVER: u8 = 10;
pub const R_PREVIEW: u8 = 11;
pub const R_CARD: u8 = 12;
pub const R_HUD: u8 = 14;
pub const R_MODAL: u8 = 16;

pub fn shadow_e1() -> Shadow {
    Shadow {
        offset: [0, 1],
        blur: 3,
        spread: 0,
        color: Color32::from_black_alpha(palette().shadow_e1_a),
    }
}

pub fn shadow_e2() -> Shadow {
    Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(palette().shadow_e2_a),
    }
}

pub fn shadow_e3() -> Shadow {
    Shadow {
        offset: [0, 12],
        blur: 32,
        spread: 2,
        color: Color32::from_black_alpha(palette().shadow_e3_a),
    }
}

pub fn shadow_e4() -> Shadow {
    Shadow {
        offset: [0, 24],
        blur: 64,
        spread: 0,
        color: Color32::from_black_alpha(palette().shadow_e4_a),
    }
}

#[inline]
pub fn font_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

#[inline]
pub fn font_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

#[inline]
pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

#[inline]
pub fn snap_px(val: f32, ppp: f32) -> f32 {
    if ppp <= 0.0 {
        val
    } else {
        (val * ppp).round() / ppp
    }
}

#[inline]
pub fn snap_center(val: f32, ppp: f32) -> f32 {
    if ppp <= 0.0 {
        val
    } else {
        ((val * ppp - 0.5).round() + 0.5) / ppp
    }
}

#[inline]
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    Color32::from_rgba_premultiplied(
        (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t).round() as u8,
        (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t).round() as u8,
        (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t).round() as u8,
        (a.a() as f32 + (b.a() as f32 - a.a() as f32) * t).round() as u8,
    )
}

/// Applies bundled Inter + JetBrains Mono typography (preserving egui default fallback
/// fonts for emojis and CJK filenames) and configures the active Dark/Light studio visuals.
pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    let mut fonts = FontDefinitions::default();
    let default_prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let default_mono = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    fonts.font_data.insert(
        "inter_reg".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/Inter-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        "inter_med".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/Inter-Medium.ttf"
        ))),
    );
    fonts.font_data.insert(
        "inter_semi".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/Inter-SemiBold.ttf"
        ))),
    );
    fonts.font_data.insert(
        "jbm_med".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/JetBrainsMono-Medium.ttf"
        ))),
    );

    let mut prop = vec!["inter_reg".to_owned()];
    prop.extend(default_prop.iter().cloned());
    fonts.families.insert(FontFamily::Proportional, prop);

    let mut med = vec!["inter_med".to_owned()];
    med.extend(default_prop.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name("medium".into()), med);

    let mut semi = vec!["inter_semi".to_owned()];
    semi.extend(default_prop);
    fonts
        .families
        .insert(FontFamily::Name("semibold".into()), semi);

    let mut mono = vec!["jbm_med".to_owned()];
    mono.extend(default_mono);
    fonts.families.insert(FontFamily::Monospace, mono);

    ctx.set_fonts(fonts);
    apply_visuals(ctx, mode);
}

pub const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon/app_icon_256.png");

/// Decodes the embedded Crystal Shutter `256x256` RGBA app icon for the OS window/taskbar.
pub fn window_icon_data() -> Option<egui::IconData> {
    let img = image::load_from_memory(APP_ICON_PNG).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

/// Returns the cached GPU texture handle for the embedded Crystal Shutter app icon.
pub fn app_icon_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let id = egui::Id::unique("fuw_crystal_shutter_icon_tex");
    if let Some(cached) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(cached);
    }
    let img = image::load_from_memory(APP_ICON_PNG).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    let ci = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &img);
    let handle = ctx.load_texture("fuw_app_icon", ci, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, handle.clone()));
    Some(handle)
}

/// Paints the Crystal Shutter app icon cleanly into `rect`, falling back to `Icon::Logo`.
pub fn paint_app_icon(ui: &egui::Ui, rect: Rect) {
    if let Some(tex) = app_icon_texture(ui.ctx()) {
        egui::Image::from_texture((tex.id(), tex.resolution_vec2())).paint_at(ui, rect);
    } else {
        paint_icon(ui.painter(), rect, Icon::Logo, palette().accent);
    }
}

/// Switches live between Dark and Light studio palettes without reloading fonts.
pub fn apply_visuals(ctx: &egui::Context, mode: ThemeMode) {
    ACTIVE_THEME.store(if mode == ThemeMode::Light { 1 } else { 0 }, Ordering::Relaxed);
    ctx.set_theme(match mode {
        ThemeMode::Dark => ThemePreference::Dark,
        ThemeMode::Light => ThemePreference::Light,
    });
    let p = palette();

    let mut visuals = match mode {
        ThemeMode::Dark => Visuals::dark(),
        ThemeMode::Light => Visuals::light(),
    };
    visuals.window_fill = p.surface_1;
    visuals.panel_fill = p.base;
    visuals.faint_bg_color = p.surface_1;
    visuals.extreme_bg_color = p.canvas;
    visuals.window_stroke = Stroke::new(1.0, p.hairline);
    visuals.window_corner_radius = CornerRadius::same(R_CARD);
    visuals.menu_corner_radius = CornerRadius::same(R_POPOVER);
    visuals.window_shadow = shadow_e4();
    visuals.popup_shadow = shadow_e2();
    visuals.selection.bg_fill = p.accent_tint;
    visuals.selection.stroke = Stroke::new(1.2, p.accent);
    visuals.weak_text_color = Some(p.text_mid);
    visuals.hyperlink_color = p.accent_hover;
    visuals.warn_fg_color = p.warning;
    visuals.error_fg_color = p.danger;
    visuals.slider_trailing_fill = true;

    let ctrl_cr = CornerRadius::same(R_CTRL);
    visuals.widgets.noninteractive = WidgetVisuals {
        bg_fill: p.surface_1,
        weak_bg_fill: p.surface_1,
        bg_stroke: Stroke::new(1.0, p.hairline),
        corner_radius: ctrl_cr,
        fg_stroke: Stroke::new(1.0, p.text_mid),
        expansion: 0.0,
    };
    visuals.widgets.inactive = WidgetVisuals {
        bg_fill: p.surface_2,
        weak_bg_fill: p.surface_2,
        bg_stroke: Stroke::new(1.0, p.hairline),
        corner_radius: ctrl_cr,
        fg_stroke: Stroke::new(1.2, p.text_hi),
        expansion: 0.0,
    };
    visuals.widgets.hovered = WidgetVisuals {
        bg_fill: p.surface_3,
        weak_bg_fill: p.surface_3,
        bg_stroke: Stroke::new(1.0, p.hairline_strong),
        corner_radius: ctrl_cr,
        fg_stroke: Stroke::new(1.4, p.text_hi),
        expansion: 0.0,
    };
    visuals.widgets.active = WidgetVisuals {
        bg_fill: p.accent_tint,
        weak_bg_fill: p.accent_tint,
        bg_stroke: Stroke::new(1.2, p.accent_ring),
        corner_radius: ctrl_cr,
        fg_stroke: Stroke::new(1.4, p.text_hi),
        expansion: 0.0,
    };
    visuals.widgets.open = visuals.widgets.hovered;

    let mut style = (*ctx.global_style()).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = vec2(8.0, 6.0);
    style.spacing.button_padding = vec2(10.0, 6.0);
    style.spacing.interact_size = vec2(32.0, 28.0);
    style.spacing.menu_margin = Margin::same(6);
    style.spacing.window_margin = Margin::same(16);
    style.spacing.scroll = ScrollStyle {
        bar_width: 6.0,
        ..ScrollStyle::floating()
    };
    style.interaction.tooltip_delay = 0.35;

    let med_fam = FontFamily::Name("medium".into());
    let semi_fam = FontFamily::Name("semibold".into());
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(11.0));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::new(13.0, med_fam.clone()));
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::new(16.0, semi_fam.clone()));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::new(12.0, FontFamily::Monospace));
    style
        .text_styles
        .insert(TextStyle::Name("caption".into()), FontId::proportional(11.0));
    style
        .text_styles
        .insert(TextStyle::Name("title".into()), FontId::new(15.0, semi_fam.clone()));
    style
        .text_styles
        .insert(TextStyle::Name("display".into()), FontId::new(22.0, semi_fam.clone()));
    style
        .text_styles
        .insert(TextStyle::Name("micro".into()), FontId::new(10.0, semi_fam));

    ctx.set_global_style(style);
}

// ============================================================================
// Surfaces & Frames
// ============================================================================

pub fn canvas_frame() -> egui::Frame {
    egui::Frame::new().fill(palette().canvas)
}

pub fn top_bar_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(palette().base)
        .inner_margin(Margin::symmetric(12, 6))
}

pub fn filmstrip_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(palette().base)
        .inner_margin(Margin::symmetric(10, 6))
}

pub fn drawer_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(palette().surface_1)
        .inner_margin(Margin::same(16))
}

pub fn glass_frame(radius: u8) -> egui::Frame {
    let p = palette();
    egui::Frame::new()
        .fill(p.glass_fill)
        .stroke(Stroke::new(1.0, p.glass_edge))
        .corner_radius(CornerRadius::same(radius))
        .shadow(shadow_e3())
        .inner_margin(Margin::symmetric(12, 8))
}

pub fn popover_frame() -> egui::Frame {
    let p = palette();
    egui::Frame::new()
        .fill(p.popover_fill)
        .stroke(Stroke::new(1.0, p.hairline_strong))
        .corner_radius(CornerRadius::same(R_POPOVER))
        .shadow(shadow_e2())
        .inner_margin(Margin::same(10))
}

pub fn modal_frame() -> egui::Frame {
    let p = palette();
    egui::Frame::new()
        .fill(p.surface_1)
        .stroke(Stroke::new(1.0, p.hairline_strong))
        .corner_radius(CornerRadius::same(R_MODAL))
        .shadow(shadow_e4())
        .inner_margin(Margin::same(0))
}

pub fn card_frame() -> egui::Frame {
    let p = palette();
    egui::Frame::new()
        .fill(p.card_fill)
        .stroke(Stroke::new(1.0, p.hairline))
        .corner_radius(CornerRadius::same(R_CARD))
        .inner_margin(Margin::same(16))
}

pub fn paint_bottom_hairline(painter: &Painter, rect: Rect, ppp: f32) {
    let y = snap_center(rect.bottom() - 0.5, ppp);
    painter.line_segment(
        [pos2(rect.left(), y), pos2(rect.right(), y)],
        Stroke::new(1.0, palette().hairline),
    );
}

pub fn paint_top_hairline(painter: &Painter, rect: Rect, ppp: f32) {
    let y = snap_center(rect.top() + 0.5, ppp);
    painter.line_segment(
        [pos2(rect.left(), y), pos2(rect.right(), y)],
        Stroke::new(1.0, palette().hairline),
    );
}

pub fn paint_left_hairline(painter: &Painter, rect: Rect, ppp: f32) {
    let x = snap_center(rect.left() + 0.5, ppp);
    painter.line_segment(
        [pos2(x, rect.top()), pos2(x, rect.bottom())],
        Stroke::new(1.0, palette().hairline),
    );
}

// ============================================================================
// Geometry, Scrims, Shimmer & Image Painting
// ============================================================================

/// Paints a texture onto an arbitrary (possibly rotated) 4-point quad.
pub fn paint_rotated_texture(painter: &Painter, tex_id: TextureId, quad: [Pos2; 4], tint: Color32) {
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

/// Paints a cover-cropped texture filling `rect` cleanly inside `CornerRadius`,
/// with optional subtle UV zoom on hover (`uv_zoom >= 1.0`).
pub fn paint_cover_tex(
    ui: &egui::Ui,
    rect: Rect,
    tex_id: TextureId,
    tex_size: Vec2,
    uv_zoom: f32,
    radius: u8,
    tint: Color32,
) {
    if tex_size.x <= 0.0 || tex_size.y <= 0.0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let tex_ar = tex_size.x / tex_size.y;
    let dst_ar = rect.width() / rect.height();
    let (mut uv_w, mut uv_h) = if tex_ar > dst_ar {
        (dst_ar / tex_ar, 1.0)
    } else {
        (1.0, tex_ar / dst_ar)
    };
    let z = uv_zoom.max(1.0);
    uv_w /= z;
    uv_h /= z;
    let u0 = (1.0 - uv_w) * 0.5;
    let v0 = (1.0 - uv_h) * 0.5;
    let uv = Rect::from_min_max(pos2(u0, v0), pos2(u0 + uv_w, v0 + uv_h));

    egui::Image::from_texture((tex_id, tex_size))
        .uv(uv)
        .corner_radius(CornerRadius::same(radius))
        .tint(tint)
        .paint_at(ui, rect);
}

/// Paints a vertical linear-alpha black gradient scrim inside `rect`.
pub fn paint_vertical_scrim(painter: &Painter, rect: Rect, top_alpha: u8, bottom_alpha: u8) {
    let mut mesh = Mesh::default();
    let top_col = Color32::from_black_alpha(top_alpha);
    let bot_col = Color32::from_black_alpha(bottom_alpha);
    mesh.colored_vertex(rect.left_top(), top_col);
    mesh.colored_vertex(rect.right_top(), top_col);
    mesh.colored_vertex(rect.right_bottom(), bot_col);
    mesh.colored_vertex(rect.left_bottom(), bot_col);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// Paints an animated skeleton shimmer placeholder (30 fps cap while visible).
pub fn paint_shimmer(ui: &egui::Ui, rect: Rect, radius: u8) {
    let t = ui.input(|i| i.time);
    let wave = ((t * 2.8).sin() * 0.5 + 0.5) as f32;
    let p = palette();
    let col = lerp_color(p.surface_2, p.surface_3, wave * 0.85);
    ui.painter()
        .rect_filled(rect, CornerRadius::same(radius), col);
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(33));
}

// ============================================================================
// Vector Iconography (24-unit grid, 1.75 stroke, emulated round caps)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Logo,
    Play,
    Pause,
    Rewind,
    Forward,
    FramePrev,
    FrameNext,
    Loop,
    VolumeMute,
    VolumeLow,
    VolumeMid,
    VolumeHigh,
    Enhance,
    Reconstruct,
    Compare,
    Fullscreen,
    ExitFullscreen,
    Settings,
    Info,
    Viewer,
    Gallery,
    Filmstrip,
    Folder,
    File,
    ZoomIn,
    ZoomOut,
    ZoomFit,
    ZoomOneToOne,
    RotateCw,
    RotateCcw,
    Trash,
    Search,
    Close,
    Download,
    Check,
    More,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    Filter,
    Slideshow,
    Copy,
    Save,
    Keyboard,
    Shield,
    Sun,
    Moon,
    Grip,
}

impl Icon {
    pub const ALL: [Icon; 48] = [
        Icon::Logo,
        Icon::Play,
        Icon::Pause,
        Icon::Rewind,
        Icon::Forward,
        Icon::FramePrev,
        Icon::FrameNext,
        Icon::Loop,
        Icon::VolumeMute,
        Icon::VolumeLow,
        Icon::VolumeMid,
        Icon::VolumeHigh,
        Icon::Enhance,
        Icon::Reconstruct,
        Icon::Compare,
        Icon::Fullscreen,
        Icon::ExitFullscreen,
        Icon::Settings,
        Icon::Info,
        Icon::Viewer,
        Icon::Gallery,
        Icon::Filmstrip,
        Icon::Folder,
        Icon::File,
        Icon::ZoomIn,
        Icon::ZoomOut,
        Icon::ZoomFit,
        Icon::ZoomOneToOne,
        Icon::RotateCw,
        Icon::RotateCcw,
        Icon::Trash,
        Icon::Search,
        Icon::Close,
        Icon::Download,
        Icon::Check,
        Icon::More,
        Icon::ChevronDown,
        Icon::ChevronLeft,
        Icon::ChevronRight,
        Icon::Filter,
        Icon::Slideshow,
        Icon::Copy,
        Icon::Save,
        Icon::Keyboard,
        Icon::Shield,
        Icon::Sun,
        Icon::Moon,
        Icon::Grip,
    ];
}

/// Returns `(outer_arc, inner_arc)` for a clean Lucide-style crescent moon centered in `rect`.
pub fn moon_crescent_arcs(rect: Rect) -> (Vec<Pos2>, Vec<Pos2>) {
    let side = rect.width().min(rect.height());
    let s = side / 24.0;
    let org = rect.center() - vec2(side * 0.5, side * 0.5);
    let p = |x: f32, y: f32| -> Pos2 { pos2(org.x + x * s, org.y + y * s) };

    let outer = arc_points(
        p(12.0, 12.0),
        8.4 * s,
        0.0,
        1.5 * std::f32::consts::PI,
        24,
    );
    let inner = arc_points(
        p(16.2, 7.8),
        (8.4 * std::f32::consts::FRAC_1_SQRT_2) * s,
        1.25 * std::f32::consts::PI,
        0.25 * std::f32::consts::PI,
        16,
    );
    (outer, inner)
}

/// Returns a closed, non-self-intersecting crescent contour polygon for `Icon::Moon`.
pub fn moon_crescent_polygon(rect: Rect) -> Vec<Pos2> {
    let (outer, inner) = moon_crescent_arcs(rect);
    let mut pts = Vec::with_capacity(outer.len() + inner.len());
    pts.extend(outer);
    if inner.len() > 2 {
        pts.extend_from_slice(&inner[1..inner.len() - 1]);
    }
    pts
}

fn arc_points(center: Pos2, radius: f32, a0: f32, a1: f32, steps: usize) -> Vec<Pos2> {
    let n = steps.max(4);
    (0..=n)
        .map(|i| {
            let t = i as f32 / n as f32;
            let a = a0 + (a1 - a0) * t;
            pos2(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect()
}

fn stroke_poly_cap(painter: &Painter, pts: &[Pos2], width: f32, color: Color32, closed: bool) {
    if pts.len() < 2 {
        return;
    }
    let stroke = Stroke::new(width, color);
    if closed {
        painter.add(Shape::closed_line(pts.to_vec(), stroke));
    } else {
        painter.add(Shape::line(pts.to_vec(), stroke));
        let r = width * 0.48;
        painter.circle_filled(pts[0], r, color);
        painter.circle_filled(*pts.last().unwrap(), r, color);
        for p in &pts[1..pts.len() - 1] {
            painter.circle_filled(*p, r * 0.9, color);
        }
    }
}

fn paint_sparkle_poly(painter: &Painter, c: Pos2, r_outer: f32, r_inner: f32, color: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(c, color);
    for i in 0..8 {
        let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::FRAC_PI_4;
        let r = if i % 2 == 0 { r_outer } else { r_inner };
        mesh.colored_vertex(pos2(c.x + r * a.cos(), c.y + r * a.sin()), color);
    }
    for i in 0..8 {
        let next = if i == 7 { 1 } else { i + 2 };
        mesh.add_triangle(0, i as u32 + 1, next as u32);
    }
    painter.add(Shape::mesh(mesh));
}

/// Paints a smooth animated Play -> Pause morph (`play_t`: 0.0 = Play, 1.0 = Pause).
pub fn paint_play_pause_morph(painter: &Painter, rect: Rect, play_t: f32, color: Color32) {
    let t = play_t.clamp(0.0, 1.0);
    if t < 0.05 {
        paint_icon(painter, rect, Icon::Play, color);
    } else if t > 0.95 {
        paint_icon(painter, rect, Icon::Pause, color);
    } else {
        let a_play = ((1.0 - t) * 255.0).round() as u8;
        let a_pause = (t * 255.0).round() as u8;
        let c_play = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a_play);
        let c_pause = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a_pause);
        paint_icon(painter, rect.shrink(rect.width() * 0.1 * t), Icon::Play, c_play);
        paint_icon(
            painter,
            rect.shrink(rect.width() * 0.1 * (1.0 - t)),
            Icon::Pause,
            c_pause,
        );
    }
}

/// Paints a crisp icon centered in `rect` on a 24×24 coordinate grid.
pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let side = rect.width().min(rect.height());
    if side <= 2.0 {
        return;
    }
    let s = side / 24.0;
    let w = (1.75 * s).max(1.2);
    let org = rect.center() - vec2(side * 0.5, side * 0.5);
    let p = |x: f32, y: f32| -> Pos2 { pos2(org.x + x * s, org.y + y * s) };

    match icon {
        Icon::Logo => {
            let outer = vec![p(12.0, 2.5), p(21.5, 12.0), p(12.0, 21.5), p(2.5, 12.0)];
            painter.add(Shape::convex_polygon(outer, palette().accent, Stroke::NONE));
            painter.add(Shape::convex_polygon(
                vec![p(10.0, 8.5), p(16.0, 12.0), p(10.0, 15.5)],
                Color32::WHITE,
                Stroke::NONE,
            ));
        }
        Icon::Play => {
            let tri = vec![p(7.5, 5.2), p(19.0, 12.0), p(7.5, 18.8)];
            painter.add(Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        Icon::Pause => {
            let r1 = Rect::from_min_max(p(6.2, 5.2), p(10.2, 18.8));
            let r2 = Rect::from_min_max(p(13.8, 5.2), p(17.8, 18.8));
            let cr = CornerRadius::same((1.6 * s).round().max(1.0) as u8);
            painter.rect_filled(r1, cr, color);
            painter.rect_filled(r2, cr, color);
        }
        Icon::Rewind => {
            let t1 = vec![p(11.5, 6.2), p(3.5, 12.0), p(11.5, 17.8)];
            let t2 = vec![p(20.5, 6.2), p(12.5, 12.0), p(20.5, 17.8)];
            painter.add(Shape::convex_polygon(t1, color, Stroke::NONE));
            painter.add(Shape::convex_polygon(t2, color, Stroke::NONE));
        }
        Icon::Forward => {
            let t1 = vec![p(3.5, 6.2), p(11.5, 12.0), p(3.5, 17.8)];
            let t2 = vec![p(12.5, 6.2), p(20.5, 12.0), p(12.5, 17.8)];
            painter.add(Shape::convex_polygon(t1, color, Stroke::NONE));
            painter.add(Shape::convex_polygon(t2, color, Stroke::NONE));
        }
        Icon::FramePrev => {
            let bar = Rect::from_min_max(p(5.0, 5.5), p(7.4, 18.5));
            painter.rect_filled(bar, CornerRadius::same(1), color);
            let tri = vec![p(18.5, 5.5), p(9.5, 12.0), p(18.5, 18.5)];
            painter.add(Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        Icon::FrameNext => {
            let tri = vec![p(5.5, 5.5), p(14.5, 12.0), p(5.5, 18.5)];
            painter.add(Shape::convex_polygon(tri, color, Stroke::NONE));
            let bar = Rect::from_min_max(p(16.6, 5.5), p(19.0, 18.5));
            painter.rect_filled(bar, CornerRadius::same(1), color);
        }
        Icon::Loop => {
            stroke_poly_cap(
                painter,
                &[p(4.0, 11.0), p(4.0, 8.0), p(6.5, 6.5), p(19.5, 6.5)],
                w,
                color,
                false,
            );
            stroke_poly_cap(
                painter,
                &[p(16.8, 3.8), p(19.8, 6.5), p(16.8, 9.2)],
                w,
                color,
                false,
            );
            stroke_poly_cap(
                painter,
                &[p(20.0, 13.0), p(20.0, 16.0), p(17.5, 17.5), p(4.5, 17.5)],
                w,
                color,
                false,
            );
            stroke_poly_cap(
                painter,
                &[p(7.2, 14.8), p(4.2, 17.5), p(7.2, 20.2)],
                w,
                color,
                false,
            );
        }
        Icon::VolumeMute | Icon::VolumeLow | Icon::VolumeMid | Icon::VolumeHigh => {
            let body = vec![
                p(3.0, 9.5),
                p(6.8, 9.5),
                p(11.8, 5.2),
                p(11.8, 18.8),
                p(6.8, 14.5),
                p(3.0, 14.5),
            ];
            stroke_poly_cap(painter, &body, w * 0.9, color, true);
            match icon {
                Icon::VolumeMute => {
                    stroke_poly_cap(painter, &[p(15.2, 9.2), p(20.5, 14.8)], w, color, false);
                    stroke_poly_cap(painter, &[p(20.5, 9.2), p(15.2, 14.8)], w, color, false);
                }
                Icon::VolumeLow | Icon::VolumeMid | Icon::VolumeHigh => {
                    let c = p(12.2, 12.0);
                    let pts1 = arc_points(c, 3.8 * s, -0.75, 0.75, 8);
                    stroke_poly_cap(painter, &pts1, w * 0.95, color, false);
                    if matches!(icon, Icon::VolumeMid | Icon::VolumeHigh) {
                        let pts2 = arc_points(c, 6.8 * s, -0.82, 0.82, 10);
                        stroke_poly_cap(painter, &pts2, w * 0.95, color, false);
                    }
                    if matches!(icon, Icon::VolumeHigh) {
                        let pts3 = arc_points(c, 9.6 * s, -0.88, 0.88, 12);
                        stroke_poly_cap(painter, &pts3, w * 0.95, color, false);
                    }
                }
                _ => {}
            }
        }
        Icon::Enhance => {
            paint_sparkle_poly(painter, p(12.0, 12.0), 8.2 * s, 2.6 * s, color);
        }
        Icon::Reconstruct => {
            stroke_poly_cap(painter, &[p(4.2, 19.8), p(14.5, 9.5)], w * 1.1, color, false);
            paint_sparkle_poly(painter, p(17.2, 6.8), 4.4 * s, 1.5 * s, color);
            paint_sparkle_poly(painter, p(7.0, 6.0), 2.3 * s, 0.8 * s, color);
        }
        Icon::Compare => {
            let r = Rect::from_min_max(p(3.5, 5.0), p(20.5, 19.0));
            let left = Rect::from_min_max(p(3.5, 5.0), p(12.0, 19.0));
            painter.rect_filled(
                left,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 76),
            );
            painter.rect_stroke(r, CornerRadius::same(2), Stroke::new(w, color), StrokeKind::Middle);
            stroke_poly_cap(painter, &[p(12.0, 2.8), p(12.0, 21.2)], w, color, false);
        }
        Icon::Fullscreen => {
            stroke_poly_cap(painter, &[p(4.0, 9.0), p(4.0, 4.0), p(9.0, 4.0)], w, color, false);
            stroke_poly_cap(painter, &[p(15.0, 4.0), p(20.0, 4.0), p(20.0, 9.0)], w, color, false);
            stroke_poly_cap(painter, &[p(20.0, 15.0), p(20.0, 20.0), p(15.0, 20.0)], w, color, false);
            stroke_poly_cap(painter, &[p(9.0, 20.0), p(4.0, 20.0), p(4.0, 15.0)], w, color, false);
        }
        Icon::ExitFullscreen => {
            stroke_poly_cap(painter, &[p(8.5, 3.5), p(8.5, 8.5), p(3.5, 8.5)], w, color, false);
            stroke_poly_cap(painter, &[p(15.5, 3.5), p(15.5, 8.5), p(20.5, 8.5)], w, color, false);
            stroke_poly_cap(painter, &[p(20.5, 15.5), p(15.5, 15.5), p(15.5, 20.5)], w, color, false);
            stroke_poly_cap(painter, &[p(3.5, 15.5), p(8.5, 15.5), p(8.5, 20.5)], w, color, false);
        }
        Icon::Settings => {
            let c = p(12.0, 12.0);
            painter.circle_stroke(c, 3.0 * s, Stroke::new(w, color));
            let mut teeth = Vec::with_capacity(16);
            for i in 0..16 {
                let a = i as f32 * std::f32::consts::TAU / 16.0;
                let r = if i % 2 == 0 { 8.6 * s } else { 6.5 * s };
                teeth.push(pos2(c.x + r * a.cos(), c.y + r * a.sin()));
            }
            stroke_poly_cap(painter, &teeth, w * 0.85, color, true);
        }
        Icon::Info => {
            painter.circle_stroke(p(12.0, 12.0), 8.6 * s, Stroke::new(w, color));
            painter.circle_filled(p(12.0, 8.2), w * 0.65, color);
            stroke_poly_cap(painter, &[p(12.0, 11.4), p(12.0, 16.4)], w, color, false);
        }
        Icon::Viewer => {
            let r = Rect::from_min_max(p(3.5, 5.0), p(20.5, 19.0));
            painter.rect_stroke(r, CornerRadius::same(2), Stroke::new(w, color), StrokeKind::Middle);
            painter.circle_filled(p(8.5, 9.5), 1.4 * s, color);
            stroke_poly_cap(
                painter,
                &[p(4.5, 17.5), p(10.0, 12.2), p(14.0, 15.5), p(17.0, 13.0), p(19.5, 17.5)],
                w * 0.9,
                color,
                false,
            );
        }
        Icon::Gallery => {
            let cr = CornerRadius::same(2);
            for (x0, y0) in [(4.0, 4.0), (13.5, 4.0), (4.0, 13.5), (13.5, 13.5)] {
                painter.rect_stroke(
                    Rect::from_min_max(p(x0, y0), p(x0 + 6.5, y0 + 6.5)),
                    cr,
                    Stroke::new(w * 0.95, color),
                    StrokeKind::Middle,
                );
            }
        }
        Icon::Filmstrip => {
            let r = Rect::from_min_max(p(3.0, 5.5), p(21.0, 18.5));
            painter.rect_stroke(r, CornerRadius::same(2), Stroke::new(w, color), StrokeKind::Middle);
            stroke_poly_cap(painter, &[p(9.0, 5.8), p(9.0, 18.2)], w * 0.85, color, false);
            stroke_poly_cap(painter, &[p(15.0, 5.8), p(15.0, 18.2)], w * 0.85, color, false);
        }
        Icon::Folder => {
            let pts = vec![
                p(3.2, 6.0),
                p(9.2, 6.0),
                p(11.4, 8.2),
                p(20.8, 8.2),
                p(20.8, 18.5),
                p(3.2, 18.5),
            ];
            stroke_poly_cap(painter, &pts, w, color, true);
        }
        Icon::File => {
            let pts = vec![
                p(6.0, 3.5),
                p(14.5, 3.5),
                p(18.5, 7.5),
                p(18.5, 20.5),
                p(6.0, 20.5),
            ];
            stroke_poly_cap(painter, &pts, w, color, true);
            stroke_poly_cap(
                painter,
                &[p(14.2, 3.8), p(14.2, 7.8), p(18.2, 7.8)],
                w * 0.9,
                color,
                false,
            );
        }
        Icon::ZoomIn => {
            painter.circle_stroke(p(10.5, 10.5), 6.2 * s, Stroke::new(w, color));
            stroke_poly_cap(painter, &[p(15.0, 15.0), p(20.0, 20.0)], w, color, false);
            stroke_poly_cap(painter, &[p(7.8, 10.5), p(13.2, 10.5)], w * 0.9, color, false);
            stroke_poly_cap(painter, &[p(10.5, 7.8), p(10.5, 13.2)], w * 0.9, color, false);
        }
        Icon::ZoomOut => {
            painter.circle_stroke(p(10.5, 10.5), 6.2 * s, Stroke::new(w, color));
            stroke_poly_cap(painter, &[p(15.0, 15.0), p(20.0, 20.0)], w, color, false);
            stroke_poly_cap(painter, &[p(7.8, 10.5), p(13.2, 10.5)], w * 0.9, color, false);
        }
        Icon::ZoomFit => {
            stroke_poly_cap(painter, &[p(4.0, 8.5), p(4.0, 4.0), p(8.5, 4.0)], w, color, false);
            stroke_poly_cap(painter, &[p(15.5, 4.0), p(20.0, 4.0), p(20.0, 8.5)], w, color, false);
            stroke_poly_cap(painter, &[p(20.0, 15.5), p(20.0, 20.0), p(15.5, 20.0)], w, color, false);
            stroke_poly_cap(painter, &[p(8.5, 20.0), p(4.0, 20.0), p(4.0, 15.5)], w, color, false);
            painter.rect_stroke(
                Rect::from_min_max(p(8.5, 8.5), p(15.5, 15.5)),
                CornerRadius::same(1),
                Stroke::new(w * 0.85, color),
                StrokeKind::Middle,
            );
        }
        Icon::ZoomOneToOne => {
            stroke_poly_cap(painter, &[p(5.5, 8.5), p(7.5, 6.5), p(7.5, 17.5)], w, color, false);
            painter.circle_filled(p(12.0, 9.5), w * 0.6, color);
            painter.circle_filled(p(12.0, 14.5), w * 0.6, color);
            stroke_poly_cap(painter, &[p(15.5, 8.5), p(17.5, 6.5), p(17.5, 17.5)], w, color, false);
        }
        Icon::RotateCw => {
            let pts = arc_points(p(12.0, 12.5), 7.2 * s, -0.35, 4.2, 20);
            stroke_poly_cap(painter, &pts, w, color, false);
            let head = [p(15.2, 5.2), p(19.2, 9.2), p(15.0, 10.2)];
            stroke_poly_cap(painter, &head, w * 0.9, color, false);
        }
        Icon::RotateCcw => {
            let pts = arc_points(p(12.0, 12.5), 7.2 * s, 3.5, -1.1, 20);
            stroke_poly_cap(painter, &pts, w, color, false);
            let head = [p(8.8, 5.2), p(4.8, 9.2), p(9.0, 10.2)];
            stroke_poly_cap(painter, &head, w * 0.9, color, false);
        }
        Icon::Trash => {
            stroke_poly_cap(painter, &[p(4.5, 6.8), p(19.5, 6.8)], w, color, false);
            stroke_poly_cap(painter, &[p(9.2, 4.2), p(14.8, 4.2)], w, color, false);
            stroke_poly_cap(
                painter,
                &[p(6.5, 7.2), p(7.6, 19.6), p(16.4, 19.6), p(17.5, 7.2)],
                w,
                color,
                false,
            );
            stroke_poly_cap(painter, &[p(10.2, 10.5), p(10.5, 16.5)], w * 0.85, color, false);
            stroke_poly_cap(painter, &[p(13.8, 10.5), p(13.5, 16.5)], w * 0.85, color, false);
        }
        Icon::Search => {
            painter.circle_stroke(p(10.8, 10.8), 6.2 * s, Stroke::new(w, color));
            stroke_poly_cap(painter, &[p(15.4, 15.4), p(20.0, 20.0)], w, color, false);
        }
        Icon::Close => {
            stroke_poly_cap(painter, &[p(6.2, 6.2), p(17.8, 17.8)], w, color, false);
            stroke_poly_cap(painter, &[p(17.8, 6.2), p(6.2, 17.8)], w, color, false);
        }
        Icon::Download => {
            stroke_poly_cap(painter, &[p(12.0, 4.0), p(12.0, 15.0)], w, color, false);
            stroke_poly_cap(painter, &[p(7.5, 10.8), p(12.0, 15.4), p(16.5, 10.8)], w, color, false);
            stroke_poly_cap(painter, &[p(4.8, 17.0), p(4.8, 19.5), p(19.2, 19.5), p(19.2, 17.0)], w, color, false);
        }
        Icon::Check => {
            stroke_poly_cap(painter, &[p(5.2, 12.5), p(9.8, 17.2), p(19.0, 7.2)], w, color, false);
        }
        Icon::More => {
            let r = (1.5 * s).max(1.2);
            painter.circle_filled(p(5.5, 12.0), r, color);
            painter.circle_filled(p(12.0, 12.0), r, color);
            painter.circle_filled(p(18.5, 12.0), r, color);
        }
        Icon::ChevronDown => {
            stroke_poly_cap(painter, &[p(6.2, 9.2), p(12.0, 15.2), p(17.8, 9.2)], w, color, false);
        }
        Icon::ChevronLeft => {
            stroke_poly_cap(painter, &[p(15.0, 5.5), p(8.5, 12.0), p(15.0, 18.5)], w * 1.15, color, false);
        }
        Icon::ChevronRight => {
            stroke_poly_cap(painter, &[p(9.0, 5.5), p(15.5, 12.0), p(9.0, 18.5)], w * 1.15, color, false);
        }
        Icon::Filter => {
            stroke_poly_cap(
                painter,
                &[p(4.0, 5.5), p(20.0, 5.5), p(14.0, 12.5), p(14.0, 18.8), p(10.0, 17.0), p(10.0, 12.5)],
                w * 0.95,
                color,
                true,
            );
        }
        Icon::Slideshow => {
            painter.rect_stroke(
                Rect::from_min_max(p(3.5, 5.0), p(20.5, 19.0)),
                CornerRadius::same(2),
                Stroke::new(w, color),
                StrokeKind::Middle,
            );
            painter.add(Shape::convex_polygon(
                vec![p(10.0, 8.8), p(15.8, 12.0), p(10.0, 15.2)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Copy => {
            painter.rect_stroke(
                Rect::from_min_max(p(8.5, 8.5), p(19.5, 19.5)),
                CornerRadius::same(2),
                Stroke::new(w * 0.95, color),
                StrokeKind::Middle,
            );
            stroke_poly_cap(
                painter,
                &[p(6.0, 15.2), p(4.5, 15.2), p(4.5, 4.5), p(15.2, 4.5), p(15.2, 6.0)],
                w * 0.95,
                color,
                false,
            );
        }
        Icon::Save => {
            let pts = vec![
                p(4.5, 4.5),
                p(16.5, 4.5),
                p(19.5, 7.5),
                p(19.5, 19.5),
                p(4.5, 19.5),
            ];
            stroke_poly_cap(painter, &pts, w, color, true);
            painter.rect_stroke(
                Rect::from_min_max(p(8.0, 12.8), p(16.0, 19.2)),
                CornerRadius::same(1),
                Stroke::new(w * 0.85, color),
                StrokeKind::Middle,
            );
        }
        Icon::Keyboard => {
            painter.rect_stroke(
                Rect::from_min_max(p(3.0, 6.5), p(21.0, 17.5)),
                CornerRadius::same(2),
                Stroke::new(w, color),
                StrokeKind::Middle,
            );
            for (kx, ky) in [(6.5, 10.0), (10.0, 10.0), (13.5, 10.0), (17.0, 10.0)] {
                painter.circle_filled(p(kx, ky), w * 0.52, color);
            }
            stroke_poly_cap(painter, &[p(7.5, 14.0), p(16.5, 14.0)], w * 0.9, color, false);
        }
        Icon::Shield => {
            let pts = vec![
                p(12.0, 3.5),
                p(19.5, 6.5),
                p(19.0, 13.0),
                p(12.0, 20.5),
                p(5.0, 13.0),
                p(4.5, 6.5),
            ];
            stroke_poly_cap(painter, &pts, w, color, true);
        }
        Icon::Sun => {
            let c = p(12.0, 12.0);
            painter.circle_stroke(c, 4.2 * s, Stroke::new(w, color));
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                let (sn, cs) = a.sin_cos();
                let r0 = 7.0 * s;
                let r1 = 9.6 * s;
                stroke_poly_cap(
                    painter,
                    &[
                        pos2(c.x + r0 * cs, c.y + r0 * sn),
                        pos2(c.x + r1 * cs, c.y + r1 * sn),
                    ],
                    w * 0.9,
                    color,
                    false,
                );
            }
        }
        Icon::Moon => {
            let (outer, inner) = moon_crescent_arcs(rect);
            let stroke = Stroke::new(w, color);
            let tip_a = outer[0];
            let tip_b = *outer.last().unwrap();
            painter.add(Shape::line(outer, stroke));
            painter.add(Shape::line(inner, stroke));
            let r = w * 0.48;
            painter.circle_filled(tip_a, r, color);
            painter.circle_filled(tip_b, r, color);
        }
        Icon::Grip => {
            let r = (1.35 * s).max(1.1);
            for gx in [9.0, 15.0] {
                for gy in [6.5, 12.0, 17.5] {
                    painter.circle_filled(p(gx, gy), r, color);
                }
            }
        }
    }
}
