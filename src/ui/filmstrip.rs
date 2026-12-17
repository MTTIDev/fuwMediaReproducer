//! Refined 84 px borderless filmstrip with cover-cropped thumbs & duration chips.

use eframe::egui::{
    self, pos2, vec2, Align, Color32, CornerRadius, CursorIcon, Id, Order, Rect,
    ScrollArea, Sense, Stroke, StrokeKind,
};

use crate::media::{format_time, MediaItem};
use crate::theme::{self, Icon};
use crate::thumbnails::ThumbnailManager;

pub const FILMSTRIP_H: f32 = 84.0;
const THUMB_W: f32 = 112.0;
const THUMB_H: f32 = 63.0;
const GAP: f32 = 8.0;
const STEP: f32 = THUMB_W + GAP;

pub struct FilmstripOutput {
    pub clicked_idx: Option<usize>,
}

fn paint_filmstrip_contents(
    ui: &mut egui::Ui,
    all_items: &[MediaItem],
    filtered_indices: &[usize],
    selected_idx: Option<usize>,
    scroll_to_selected: &mut bool,
    thumbnails: &mut ThumbnailManager,
) -> FilmstripOutput {
    let mut clicked_idx = None;
    let total = filtered_indices.len();
    if total == 0 {
        return FilmstripOutput { clicked_idx };
    }

    ScrollArea::horizontal()
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport_rect| {
            let total_w = (total as f32 * STEP).max(ui.available_width());
            let (strip_rect, _) =
                ui.allocate_exact_size(vec2(total_w, THUMB_H + 8.0), Sense::hover());

            if *scroll_to_selected {
                if let Some(sel) = selected_idx {
                    let target = Rect::from_min_size(
                        pos2(strip_rect.min.x + sel as f32 * STEP, strip_rect.min.y),
                        vec2(THUMB_W, THUMB_H + 8.0),
                    );
                    ui.scroll_to_rect(target, Some(Align::Center));
                }
                *scroll_to_selected = false;
            }

            let start = ((viewport_rect.min.x / STEP).floor() as isize - 3).max(0) as usize;
            let end = ((viewport_rect.max.x / STEP).ceil() as usize + 4).min(total);

            let p = theme::palette();
            for (idx, &raw_idx) in filtered_indices.iter().enumerate().take(end).skip(start) {
                let item = &all_items[raw_idx];
                let base_rect = Rect::from_min_size(
                    pos2(strip_rect.min.x + idx as f32 * STEP + 4.0, strip_rect.min.y + 4.0),
                    vec2(THUMB_W, THUMB_H),
                );
                let resp = ui.interact(
                    base_rect,
                    ui.scope_id().with(("film_slot", idx)),
                    Sense::click(),
                );
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    clicked_idx = Some(idx);
                }

                let is_sel = selected_idx == Some(idx);
                let hover_lift = if resp.hovered() && !is_sel { -1.0 } else { 0.0 };
                let thumb_rect = base_rect.translate(vec2(0.0, hover_lift));

                let alpha = if is_sel || resp.hovered() { 255 } else { 205 };
                let tint = Color32::from_white_alpha(alpha);

                if let Some(tex) = thumbnails.get(item) {
                    theme::paint_cover_tex(
                        ui,
                        thumb_rect,
                        tex.id(),
                        tex.resolution_vec2(),
                        1.0,
                        6,
                        tint,
                    );
                } else {
                    theme::paint_shimmer(ui, thumb_rect, 6);
                }

                if item.is_video() {
                    if let Some(dur) = thumbnails.duration(&item.path) {
                        let dur_txt = format_time(dur);
                        let g = ui.painter().layout_no_wrap(
                            dur_txt,
                            theme::font_mono(10.0),
                            p.pill_dark_text,
                        );
                        let cw = g.size().x + 8.0;
                        let chip_r = Rect::from_min_size(
                            pos2(thumb_rect.right() - cw - 4.0, thumb_rect.bottom() - 18.0),
                            vec2(cw, 14.0),
                        );
                        ui.painter()
                            .rect_filled(chip_r, CornerRadius::same(7), p.pill_dark);
                        ui.painter().galley(
                            pos2(
                                chip_r.center().x - g.size().x * 0.5,
                                chip_r.center().y - g.size().y * 0.5,
                            ),
                            g,
                            p.pill_dark_text,
                        );
                    } else {
                        let badge_c =
                            pos2(thumb_rect.right() - 11.0, thumb_rect.bottom() - 11.0);
                        ui.painter().circle_filled(badge_c, 8.0, p.pill_dark);
                        theme::paint_icon(
                            ui.painter(),
                            Rect::from_center_size(badge_c, vec2(10.0, 10.0)),
                            Icon::Play,
                            p.pill_dark_text,
                        );
                    }
                }

                if is_sel {
                    ui.painter().rect_stroke(
                        thumb_rect.expand(2.0),
                        CornerRadius::same(8),
                        Stroke::new(2.0, p.accent),
                        StrokeKind::Outside,
                    );
                } else if resp.hovered() {
                    ui.painter().rect_stroke(
                        thumb_rect,
                        CornerRadius::same(6),
                        Stroke::new(1.0, p.hairline_strong),
                        StrokeKind::Inside,
                    );
                }

                if resp.hovered() {
                    resp.on_hover_text(&item.name);
                }
            }
        });

    FilmstripOutput { clicked_idx }
}

/// Renders the fixed bottom filmstrip panel in windowed mode.
pub fn render_filmstrip_panel(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    all_items: &[MediaItem],
    filtered_indices: &[usize],
    selected_idx: Option<usize>,
    scroll_to_selected: &mut bool,
    thumbnails: &mut ThumbnailManager,
) -> FilmstripOutput {
    let mut out = FilmstripOutput { clicked_idx: None };
    let ppp = ctx.pixels_per_point();
    let resp = egui::Panel::bottom("studio_filmstrip")
        .frame(theme::filmstrip_frame())
        .resizable(false)
        .exact_size(FILMSTRIP_H)
        .show(ui, |ui| {
            out = paint_filmstrip_contents(
                ui,
                all_items,
                filtered_indices,
                selected_idx,
                scroll_to_selected,
                thumbnails,
            );
        });
    theme::paint_top_hairline(ui.painter(), resp.response.rect, ppp);
    out
}

/// Renders the slide-up filmstrip overlay in fullscreen mode.
pub fn render_fullscreen_filmstrip_overlay(
    ctx: &egui::Context,
    alpha: f32,
    all_items: &[MediaItem],
    filtered_indices: &[usize],
    selected_idx: Option<usize>,
    scroll_to_selected: &mut bool,
    thumbnails: &mut ThumbnailManager,
) -> FilmstripOutput {
    if alpha <= 0.01 {
        return FilmstripOutput { clicked_idx: None };
    }
    let screen = ctx.viewport_rect();
    let mut out = FilmstripOutput { clicked_idx: None };
    egui::Area::new(Id::unique("fullscreen_filmstrip_overlay"))
        .order(Order::Middle)
        .fixed_pos(pos2(screen.left(), screen.bottom() - FILMSTRIP_H))
        .show(ctx, |ui| {
            ui.set_width(screen.width());
            ui.set_height(FILMSTRIP_H);
            ui.multiply_opacity(alpha);
            let p = theme::palette();
            let scrim_rect = Rect::from_min_size(
                pos2(screen.left(), screen.bottom() - FILMSTRIP_H - 12.0),
                vec2(screen.width(), FILMSTRIP_H + 12.0),
            );
            if p.is_dark {
                theme::paint_vertical_scrim(ui.painter(), scrim_rect, 0, 210);
            } else {
                ui.painter().rect_filled(
                    scrim_rect,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(p.base_rgb[0], p.base_rgb[1], p.base_rgb[2], 225),
                );
            }
            egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    out = paint_filmstrip_contents(
                        ui,
                        all_items,
                        filtered_indices,
                        selected_idx,
                        scroll_to_selected,
                        thumbnails,
                    );
                });
        });
    out
}
