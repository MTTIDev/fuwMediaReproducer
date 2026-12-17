//! Custom video seek bar and floating 3-tier scrub preview card widget.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Key, Margin, Pos2, Rect,
    RichText, Sense, Stroke, StrokeKind, TextureId,
};

use crate::i18n::Texts;
use crate::media::format_time_ms;
use crate::scrub_preview::{preview_dims, PreviewFrame, PreviewTier};
use crate::theme;

#[derive(Default)]
pub struct PreviewCardAnimState {
    prev_tier: Option<(TextureId, PreviewTier, [u32; 2], Instant)>,
    cur_tier: Option<(TextureId, PreviewTier, [u32; 2])>,
    visible_since: Option<Instant>,
}

impl PreviewCardAnimState {
    pub fn reset(&mut self) {
        self.prev_tier = None;
        self.cur_tier = None;
        self.visible_since = None;
    }
}

pub struct SeekBarOutput {
    pub hover_t: Option<f64>,
    pub drag_started: bool,
    pub dragging_t: Option<f64>,
    pub released_t: Option<f64>,
    pub clicked_t: Option<f64>,
    pub track_rect: Rect,
}

/// Custom precision seek bar (`20 px` hit height, `4 px -> 6 px` hover spring,
/// storyboard warm-up underline, ghost hover progress, smooth circular thumb).
pub fn show_seek_bar(
    ui: &mut egui::Ui,
    pos_secs: f64,
    duration: f64,
    storyboard_frac: f32,
) -> SeekBarOutput {
    let dur = duration.max(0.01);
    let avail_w = ui.available_width().max(80.0);
    let (hit_rect, resp) = ui.allocate_exact_size(vec2(avail_w, 20.0), Sense::click_and_drag());
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let x_to_t = |x: f32| -> f64 {
        let f = ((x - hit_rect.left()) / hit_rect.width().max(1.0)).clamp(0.0, 1.0) as f64;
        f * dur
    };

    let hover_t = if resp.hovered() || resp.dragged() {
        resp.interact_pointer_pos()
            .or_else(|| ui.ctx().pointer_hover_pos())
            .map(|p| x_to_t(p.x))
    } else {
        None
    };

    let drag_started = resp.drag_started();
    let dragging_t = if resp.dragged() {
        resp.interact_pointer_pos().map(|p| x_to_t(p.x))
    } else {
        None
    };
    let released_t = if resp.drag_stopped() {
        resp.interact_pointer_pos()
            .or_else(|| ui.ctx().pointer_latest_pos())
            .map(|p| x_to_t(p.x))
            .or(Some(pos_secs))
    } else {
        None
    };
    let clicked_t = if resp.clicked() && !resp.dragged() && !resp.drag_stopped() {
        resp.interact_pointer_pos().map(|p| x_to_t(p.x))
    } else {
        None
    };

    let keyboard_t = if resp.has_focus() {
        ui.input(|i| {
            let step = if i.modifiers.shift { 1.0 } else { 5.0 };
            if i.key_pressed(Key::ArrowLeft) {
                Some((pos_secs - step).clamp(0.0, dur))
            } else if i.key_pressed(Key::ArrowRight) {
                Some((pos_secs + step).clamp(0.0, dur))
            } else {
                None
            }
        })
    } else {
        None
    };

    // Paint the track layers.
    let p = theme::palette();
    let active = resp.hovered() || resp.dragged();
    let hover_anim = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("hover"), active, 0.12);
    let drag_anim = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("drag"), resp.dragged(), 0.10);

    let track_h = egui::lerp(4.0..=6.0, hover_anim);
    let track_rect = Rect::from_center_size(hit_rect.center(), vec2(hit_rect.width(), track_h));
    let track_r = CornerRadius::same((track_h * 0.5).ceil() as u8);
    let painter = ui.painter();

    // Base rail.
    painter.rect_filled(track_rect, track_r, p.track_rail);

    // Faint 1 px storyboard warm-up progress line below track while warming.
    if storyboard_frac > 0.0 && storyboard_frac < 0.995 {
        let sb_y = track_rect.bottom() + 2.5;
        let sb_rect = Rect::from_min_max(
            pos2(track_rect.left(), sb_y),
            pos2(
                track_rect.left() + track_rect.width() * storyboard_frac.clamp(0.0, 1.0),
                sb_y + 1.0,
            ),
        );
        painter.rect_filled(sb_rect, CornerRadius::ZERO, p.track_ghost);
    }

    // Hover ghost fill from 0 to cursor.
    if let Some(ht) = hover_t {
        let hf = (ht / dur).clamp(0.0, 1.0) as f32;
        if hf > 0.001 {
            let ghost_rect = Rect::from_min_max(
                track_rect.min,
                pos2(
                    track_rect.left() + track_rect.width() * hf,
                    track_rect.bottom(),
                ),
            );
            painter.rect_filled(ghost_rect, track_r, p.track_ghost);
        }
    }

    // Elapsed fill: ACCENT.
    let frac = (pos_secs / dur).clamp(0.0, 1.0) as f32;
    let thumb_x = track_rect.left() + track_rect.width() * frac;
    if frac > 0.001 {
        let el_rect = Rect::from_min_max(track_rect.min, pos2(thumb_x, track_rect.bottom()));
        painter.rect_filled(el_rect, track_r, p.accent);
    }

    // Hover / Drag circular white thumb with shadow halo.
    let thumb_r = hover_anim * egui::lerp(6.0..=7.0, drag_anim);
    if thumb_r > 0.5 {
        let c = Pos2::new(thumb_x, track_rect.center().y);
        painter.circle_filled(c, thumb_r + 1.5, Color32::from_black_alpha(110));
        painter.circle_filled(c, thumb_r, Color32::WHITE);
    }

    SeekBarOutput {
        hover_t,
        drag_started,
        dragging_t: dragging_t.or(keyboard_t),
        released_t,
        clicked_t: clicked_t.or(keyboard_t),
        track_rect,
    }
}

/// Renders the floating scrub preview card cleanly 12 px above `track_rect`
/// (flipping cleanly below `hud_rect` if the user docked the HUD near the top edge),
/// clamped 8 px inside `canvas_rect`, with smooth fade-in, tier upgrade crossfade,
/// shimmer skeleton while awaiting decode, and overlapping monospace timecode pill.
#[allow(clippy::too_many_arguments)]
pub fn render_scrub_preview_card(
    ctx: &egui::Context,
    anim: &mut PreviewCardAnimState,
    canvas_rect: Rect,
    hud_rect: Rect,
    track_rect: Rect,
    target_t: f64,
    duration: f64,
    video_dims: [u32; 2],
    preview: Option<&PreviewFrame>,
    unindexed: bool,
    hdr_fallback: bool,
    texts: &Texts,
) {
    let p = theme::palette();
    let dur = duration.max(0.01);
    let frac = (target_t / dur).clamp(0.0, 1.0) as f32;
    let cursor_x = track_rect.left() + track_rect.width() * frac;

    let [img_w, img_h] = preview_dims(
        video_dims[0].max(16),
        video_dims[1].max(9),
        if video_dims[1] > video_dims[0] { 200 } else { 240 },
    );
    let card_img_size = vec2(img_w as f32, (img_h as f32).min(200.0));
    let pad = 5.0;
    let card_w = card_img_size.x + pad * 2.0;
    let card_h = card_img_size.y + pad * 2.0 + 6.0;

    let x = (cursor_x - card_w * 0.5)
        .clamp(canvas_rect.left() + 8.0, (canvas_rect.right() - card_w - 8.0).max(canvas_rect.left() + 8.0));
    let above_y = track_rect.top() - 12.0 - card_h;
    let y = if above_y >= canvas_rect.top() + 8.0 {
        above_y
    } else {
        let below_y = hud_rect.bottom() + 12.0;
        let max_y = (canvas_rect.bottom() - card_h - 8.0).max(canvas_rect.top() + 8.0);
        below_y.min(max_y)
    };

    let now = Instant::now();
    anim.visible_since.get_or_insert(now);
    let appear_t = anim
        .visible_since
        .map(|s| (s.elapsed().as_secs_f32() / 0.09).clamp(0.0, 1.0))
        .unwrap_or(1.0);
    if appear_t < 1.0 {
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    if let Some(pf) = preview {
        let tid = pf.texture.id();
        match anim.cur_tier {
            Some((old_id, old_tier, old_sz)) if old_id != tid && pf.tier > old_tier => {
                anim.prev_tier = Some((old_id, old_tier, old_sz, now));
                anim.cur_tier = Some((tid, pf.tier, pf.size));
            }
            _ => {
                anim.cur_tier = Some((tid, pf.tier, pf.size));
            }
        }
    }

    egui::Area::new(egui::Id::unique("scrub_preview_card"))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .fixed_pos(pos2(x, y))
        .show(ctx, |ui| {
            ui.multiply_opacity(appear_t);
            egui::Frame::new()
                .fill(p.popover_fill)
                .stroke(Stroke::new(1.0, p.hairline_strong))
                .corner_radius(CornerRadius::same(theme::R_PREVIEW))
                .shadow(theme::shadow_e3())
                .inner_margin(Margin::same(pad as i8))
                .show(ui, |ui| {
                    let (img_rect, _) = ui.allocate_exact_size(card_img_size, Sense::hover());
                    if let Some(pf) = preview {
                        let cross = if let Some((old_id, _, old_sz, since)) = anim.prev_tier {
                            let c = (since.elapsed().as_secs_f32() / 0.08).clamp(0.0, 1.0);
                            if c < 1.0 {
                                ui.ctx().request_repaint_after(Duration::from_millis(16));
                                egui::Image::from_texture((
                                    old_id,
                                    vec2(old_sz[0] as f32, old_sz[1] as f32),
                                ))
                                .corner_radius(CornerRadius::same(8))
                                .paint_at(ui, img_rect);
                            } else {
                                anim.prev_tier = None;
                            }
                            c
                        } else {
                            1.0
                        };

                        egui::Image::from_texture((
                            pf.texture.id(),
                            vec2(pf.size[0] as f32, pf.size[1] as f32),
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .tint(Color32::from_white_alpha((cross * 255.0).round() as u8))
                        .paint_at(ui, img_rect);
                    } else {
                        theme::paint_shimmer(ui, img_rect, 8);
                    }

                    // Status badges if unindexed / HDR non-tonemapped.
                    if unindexed || hdr_fallback {
                        let lbl = if unindexed {
                            texts.unindexed_badge
                        } else {
                            texts.hdr_fallback_badge
                        };
                        let badge_rect = Rect::from_min_size(
                            pos2(img_rect.left() + 6.0, img_rect.top() + 6.0),
                            vec2(64.0, 18.0),
                        );
                        ui.painter().rect_filled(
                            badge_rect,
                            CornerRadius::same(9),
                            p.pill_dark,
                        );
                        ui.painter().text(
                            badge_rect.center(),
                            Align2::CENTER_CENTER,
                            lbl,
                            theme::font_mono(10.0),
                            p.pill_dark_text,
                        );
                    }

                    // Tier subtle indicator dot at top-right of preview.
                    if let Some(pf) = preview {
                        let dot_c = match pf.tier {
                            PreviewTier::Exact => p.success,
                            PreviewTier::Fresh => p.accent,
                            PreviewTier::Storyboard => p.text_lo,
                        };
                        ui.painter()
                            .circle_filled(pos2(img_rect.right() - 8.0, img_rect.top() + 8.0), 3.0, dot_c);
                    }

                    // Overlapping dark monospace timecode pill at bottom center (ms precision).
                    let tc_str = format_time_ms(target_t);
                    let tc_galley = ui.painter().layout_no_wrap(
                        tc_str,
                        theme::font_mono(12.0),
                        p.pill_dark_text,
                    );
                    let pill_w = tc_galley.size().x + 16.0;
                    let pill_h = 20.0;
                    let pill_rect = Rect::from_center_size(
                        pos2(img_rect.center().x, img_rect.bottom() - 2.0),
                        vec2(pill_w, pill_h),
                    );
                    ui.painter().rect(
                        pill_rect,
                        CornerRadius::same(10),
                        p.pill_dark,
                        Stroke::new(1.0, p.hairline),
                        StrokeKind::Inside,
                    );
                    ui.painter().galley(
                        pos2(
                            pill_rect.center().x - tc_galley.size().x * 0.5,
                            pill_rect.center().y - tc_galley.size().y * 0.5,
                        ),
                        tc_galley,
                        p.pill_dark_text,
                    );
                    ui.add_space(4.0);
                });
        });
    let _ = RichText::new("");
}
