//! Borderless virtualized square-tile Gallery view with hover zoom & duration chips.

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Popup, PopupCloseBehavior, Rect,
    RichText, ScrollArea, Sense, Stroke, StrokeKind,
};

use crate::i18n::{Language, Texts};
use crate::media::{format_time, Filter, MediaItem, SortKey};
use crate::theme::{self, Icon};
use crate::thumbnails::ThumbnailManager;
use crate::ui::widgets::{middle_ellipsis, pill_chip};

pub struct GalleryActions {
    pub clicked_idx: Option<usize>,
    pub back_to_viewer: bool,
    pub filter_changed: bool,
    pub sort_changed: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn render_gallery(
    ui: &mut egui::Ui,
    lang: Language,
    t: &Texts,
    all_items: &[MediaItem],
    filtered_indices: &[usize],
    selected_idx: Option<usize>,
    filter: &mut Filter,
    sort_key: &mut SortKey,
    sort_asc: &mut bool,
    thumb_size: &mut f32,
    thumbnails: &mut ThumbnailManager,
    empty_fallback: impl FnOnce(&mut egui::Ui, Rect),
) -> GalleryActions {
    let mut act = GalleryActions {
        clicked_idx: None,
        back_to_viewer: false,
        filter_changed: false,
        sort_changed: false,
    };

    let p = theme::palette();
    let total = filtered_indices.len();

    // 48 px header
    let header_resp = egui::Frame::new()
        .fill(p.canvas)
        .inner_margin(egui::Margin::symmetric(20, 10))
        .show(ui, |ui| {
            ui.set_min_height(28.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(t.gallery_heading)
                        .font(theme::font_semibold(15.0))
                        .color(p.text_hi),
                );
                ui.label(
                    RichText::new(format!("{total} {}", t.items_suffix))
                        .font(theme::font_mono(11.5))
                        .color(p.text_lo),
                );
                ui.add_space(10.0);
                for f in Filter::ALL {
                    if pill_chip(ui, f.label(lang), *filter == f).clicked() && *filter != f {
                        *filter = f;
                        act.filter_changed = true;
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill_chip(ui, t.back_to_viewer_btn, false).clicked() {
                        act.back_to_viewer = true;
                    }
                    ui.add_space(4.0);
                    ui.spacing_mut().slider_width = 110.0;
                    ui.add(egui::Slider::new(thumb_size, 120.0..=320.0).show_value(false));
                    ui.label(
                        RichText::new(t.size_label)
                            .font(egui::FontId::proportional(11.5))
                            .color(p.text_mid),
                    );
                    ui.add_space(6.0);

                    let sort_label = format!(
                        "{}: {}",
                        sort_key.label(lang),
                        if *sort_asc { "↑" } else { "↓" }
                    );
                    let sort_resp = pill_chip(ui, &sort_label, false);
                    Popup::from_toggle_button_response(&sort_resp)
                        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                        .frame(theme::popover_frame())
                        .show(|ui| {
                            ui.set_min_width(180.0);
                            for k in SortKey::ALL {
                                if pill_chip(ui, k.label(lang), *sort_key == k).clicked()
                                    && *sort_key != k
                                {
                                    *sort_key = k;
                                    act.sort_changed = true;
                                }
                            }
                            ui.separator();
                            let dir_lbl = if *sort_asc { t.sort_asc } else { t.sort_desc };
                            if pill_chip(ui, dir_lbl, false).clicked() {
                                *sort_asc = !*sort_asc;
                                act.sort_changed = true;
                            }
                        });
                });
            });
        });
    theme::paint_bottom_hairline(ui.painter(), header_resp.response.rect, ui.ctx().pixels_per_point());

    if total == 0 {
        let rect = ui.available_rect_before_wrap();
        empty_fallback(ui, rect);
        return act;
    }

    let outer_pad = 20.0;
    let gap = 12.0;
    let tile_s = *thumb_size;
    let caption_h = 26.0;
    let row_h = tile_s + caption_h;
    let avail_w = (ui.available_width() - outer_pad * 2.0).max(tile_s);
    let cols = ((avail_w + gap) / (tile_s + gap)).floor().max(1.0) as usize;
    let total_rows = total.div_ceil(cols);

    ui.spacing_mut().item_spacing = vec2(gap, gap);
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, row_h, total_rows, |ui, row_range| {
            ui.add_space(12.0);
            for row in row_range {
                ui.horizontal(|ui| {
                    ui.add_space(outer_pad);
                    for col in 0..cols {
                        let idx = row * cols + col;
                        if idx >= total {
                            break;
                        }
                        let raw_idx = filtered_indices[idx];
                        let item = &all_items[raw_idx];
                        let (cell_rect, resp) =
                            ui.allocate_exact_size(vec2(tile_s, row_h), Sense::click());
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            act.clicked_idx = Some(idx);
                        }

                        let thumb_rect = Rect::from_min_size(cell_rect.min, vec2(tile_s, tile_s));
                        let is_sel = selected_idx == Some(idx);
                        let hover_t = ui
                            .ctx()
                            .animate_bool_with_time(resp.id.with("hov"), resp.hovered(), 0.12);
                        let uv_zoom = egui::lerp(1.0..=1.02, hover_t);

                        if let Some(tex) = thumbnails.get(item) {
                            theme::paint_cover_tex(
                                ui,
                                thumb_rect,
                                tex.id(),
                                tex.resolution_vec2(),
                                uv_zoom,
                                10,
                                Color32::WHITE,
                            );
                        } else {
                            theme::paint_shimmer(ui, thumb_rect, 10);
                        }

                        // Borderless hover / selection ring.
                        if is_sel {
                            ui.painter().rect_stroke(
                                thumb_rect,
                                CornerRadius::same(10),
                                Stroke::new(2.0, p.accent),
                                StrokeKind::Outside,
                            );
                            let check_c = pos2(thumb_rect.right() - 14.0, thumb_rect.top() + 14.0);
                            ui.painter().circle_filled(check_c, 9.0, p.accent);
                            theme::paint_icon(
                                ui.painter(),
                                Rect::from_center_size(check_c, vec2(12.0, 12.0)),
                                Icon::Check,
                                Color32::WHITE,
                            );
                        } else if hover_t > 0.02 {
                            let ha = (p.hairline_strong.a() as f32 * hover_t).round() as u8;
                            let hc = Color32::from_rgba_unmultiplied(
                                p.hairline_strong.r(),
                                p.hairline_strong.g(),
                                p.hairline_strong.b(),
                                ha,
                            );
                            ui.painter().rect_stroke(
                                thumb_rect,
                                CornerRadius::same(10),
                                Stroke::new(1.5, hc),
                                StrokeKind::Inside,
                            );
                        }

                        // Video duration pill bottom-right.
                        if item.is_video() {
                            if let Some(dur) = thumbnails.duration(&item.path) {
                                let dstr = format_time(dur);
                                let g = ui.painter().layout_no_wrap(
                                    dstr,
                                    theme::font_mono(10.5),
                                    p.pill_dark_text,
                                );
                                let pw = g.size().x + 12.0;
                                let pill_r = Rect::from_min_size(
                                    pos2(
                                        thumb_rect.right() - pw - 6.0,
                                        thumb_rect.bottom() - 24.0,
                                    ),
                                    vec2(pw, 18.0),
                                );
                                ui.painter().rect_filled(
                                    pill_r,
                                    CornerRadius::same(9),
                                    p.pill_dark,
                                );
                                ui.painter().galley(
                                    pos2(
                                        pill_r.center().x - g.size().x * 0.5,
                                        pill_r.center().y - g.size().y * 0.5,
                                    ),
                                    g,
                                    p.pill_dark_text,
                                );
                            } else {
                                let badge_c =
                                    pos2(thumb_rect.right() - 16.0, thumb_rect.bottom() - 16.0);
                                ui.painter()
                                    .circle_filled(badge_c, 11.0, p.pill_dark);
                                theme::paint_icon(
                                    ui.painter(),
                                    Rect::from_center_size(badge_c, vec2(12.0, 12.0)),
                                    Icon::Play,
                                    p.pill_dark_text,
                                );
                            }
                        }

                        // Single-line middle-ellipsized caption in TEXT_MID / TEXT_HI.
                        let cap_rect = Rect::from_min_max(
                            pos2(cell_rect.left() + 2.0, thumb_rect.bottom() + 4.0),
                            pos2(cell_rect.right() - 2.0, cell_rect.bottom()),
                        );
                        let cap = middle_ellipsis(&item.name, (tile_s / 7.2) as usize);
                        let col = if is_sel || resp.hovered() {
                            p.text_hi
                        } else {
                            p.text_mid
                        };
                        ui.painter().with_clip_rect(cap_rect).text(
                            pos2(cap_rect.left(), cap_rect.center().y),
                            Align2::LEFT_CENTER,
                            cap,
                            theme::font_medium(12.0),
                            col,
                        );

                        if resp.hovered() {
                            resp.on_hover_text(&item.name);
                        }
                    }
                });
            }
        });

    act
}
