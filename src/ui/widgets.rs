//! Reusable modern UI controls built on `theme.rs` tokens and vector icons.

use std::f32::consts::{FRAC_PI_2, TAU};

use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, CursorIcon, Painter, Pos2, Rect, Response,
    RichText, Sense, Shape, Stroke, StrokeKind, Vec2,
};

use crate::theme::{self, Icon};

/// Crisp 32×32 (by default) hover/active icon button with emulated vector glyph.
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    tooltip: &str,
    active: bool,
) -> Response {
    icon_button_colored(
        ui,
        icon,
        tooltip,
        active,
        theme::palette().accent,
        vec2(32.0, 32.0),
        18.0,
    )
}

pub fn icon_button_colored(
    ui: &mut egui::Ui,
    icon: Icon,
    tooltip: &str,
    active: bool,
    accent: Color32,
    size: Vec2,
    glyph_side: f32,
) -> Response {
    let p = theme::palette();
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let bg = if active {
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 44)
        } else if resp.is_pointer_button_down_on() {
            p.pressed
        } else if resp.hovered() {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        let fg = if !ui.is_enabled() {
            p.text_disabled
        } else if active {
            accent
        } else if resp.hovered() {
            p.text_hi
        } else {
            p.text_mid
        };
        let cr = if size.x >= 35.0 {
            CornerRadius::same(18)
        } else {
            CornerRadius::same(theme::R_CTRL)
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, cr, bg);
        }
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(glyph_side));
        theme::paint_icon(ui.painter(), icon_rect, icon, fg);
    }
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Compact pill toggle / filter chip.
pub fn pill_chip(ui: &mut egui::Ui, label: &str, active: bool) -> Response {
    let p = theme::palette();
    let font = theme::font_medium(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, p.text_hi);
    let size = vec2(galley.size().x + 20.0, 26.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let bg = if active {
            p.accent_tint
        } else if resp.hovered() {
            p.hover
        } else {
            p.surface_2
        };
        let stroke = if active {
            Stroke::new(1.0, p.accent_ring)
        } else {
            Stroke::new(1.0, p.hairline)
        };
        let fg = if active {
            if p.is_dark { p.accent_hover } else { p.accent }
        } else {
            p.text_mid
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(13),
            bg,
            stroke,
            StrokeKind::Inside,
        );
        ui.painter().galley(
            pos2(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            fg,
        );
    }
    resp
}

/// Animated 38×20 toggle switch replacing stock checkboxes in Settings.
pub fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> Response {
    let p = theme::palette();
    let size = vec2(38.0, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.14);
        let bg = theme::lerp_color(p.surface_3, p.accent, t);
        let border = theme::lerp_color(p.hairline_strong, p.accent_hover, t);
        ui.painter().rect(
            rect,
            CornerRadius::same(10),
            bg,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        let r = 7.0;
        let x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, t);
        let knob_c = pos2(x, rect.center().y);
        ui.painter().circle(
            knob_c,
            r,
            Color32::WHITE,
            Stroke::new(1.0, Color32::from_black_alpha(36)),
        );
    }
    resp
}

/// Animated horizontal segmented control pill (`30 px` tall).
pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id_salt: &str,
    value: &mut T,
    items: &[(T, &str)],
) -> bool {
    let p = theme::palette();
    let mut changed = false;
    let h = 30.0;
    let font = theme::font_medium(12.0);
    let galleys: Vec<_> = items
        .iter()
        .map(|(_, lbl)| {
            ui.painter()
                .layout_no_wrap((*lbl).to_string(), font.clone(), p.text_hi)
        })
        .collect();
    let mut widths = Vec::with_capacity(items.len());
    let mut total_w = 6.0;
    for g in &galleys {
        let w = (g.size().x + 22.0).max(58.0);
        widths.push(w);
        total_w += w;
    }

    let (outer, _) = ui.allocate_exact_size(vec2(total_w, h), Sense::hover());
    if ui.is_rect_visible(outer) {
        ui.painter().rect(
            outer,
            CornerRadius::same(9),
            p.surface_2,
            Stroke::new(1.0, p.hairline),
            StrokeKind::Inside,
        );

        let sel_idx = items.iter().position(|(v, _)| *v == *value).unwrap_or(0);
        let mut x = outer.left() + 3.0;
        let mut target_min_x = x;
        let mut target_w = widths[0];
        let mut btn_rects = Vec::with_capacity(items.len());
        for (idx, &w) in widths.iter().enumerate() {
            let r = Rect::from_min_size(pos2(x, outer.top() + 3.0), vec2(w, h - 6.0));
            if idx == sel_idx {
                target_min_x = r.min.x;
                target_w = r.width();
            }
            btn_rects.push(r);
            x += w;
        }

        let anim_x = ui
            .ctx()
            .animate_value_with_time(ui.scope_id().with((id_salt, "x")), target_min_x, 0.14);
        let anim_w = ui
            .ctx()
            .animate_value_with_time(ui.scope_id().with((id_salt, "w")), target_w, 0.14);
        let pill_rect = Rect::from_min_size(pos2(anim_x, outer.top() + 3.0), vec2(anim_w, h - 6.0));
        ui.painter().rect(
            pill_rect,
            CornerRadius::same(6),
            p.surface_1,
            Stroke::new(1.0, p.hairline_strong),
            StrokeKind::Inside,
        );

        for (idx, ((item_val, _), (r, galley))) in items
            .iter()
            .zip(btn_rects.into_iter().zip(galleys))
            .enumerate()
        {
            let resp = ui.interact(r, ui.scope_id().with((id_salt, idx)), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if resp.clicked() && *value != *item_val {
                *value = *item_val;
                changed = true;
            }
            let fg = if *value == *item_val || resp.hovered() {
                p.text_hi
            } else {
                p.text_mid
            };
            ui.painter().galley(
                pos2(
                    r.center().x - galley.size().x * 0.5,
                    r.center().y - galley.size().y * 0.5,
                ),
                galley,
                fg,
            );
        }
    }
    changed
}

/// Measures exact pixel width required for a `keycap` with `text`.
pub fn keycap_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = theme::font_mono(11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font, theme::palette().text_hi);
    (galley.size().x + 14.0).max(26.0)
}

/// Keyboard keycap chip for shortcut hints and Settings.
pub fn keycap(ui: &mut egui::Ui, text: &str) {
    let p = theme::palette();
    let font = theme::font_mono(11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font, p.text_hi);
    let w = (galley.size().x + 14.0).max(26.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            CornerRadius::same(5),
            p.surface_3,
            Stroke::new(1.0, p.hairline_strong),
            StrokeKind::Inside,
        );
        ui.painter().galley(
            pos2(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            p.text_hi,
        );
    }
}

/// Middle ellipsis helper preserving extension / end of filenames.
pub fn middle_ellipsis(s: &str, max_chars: usize) -> String {
    let max_chars = max_chars.max(8);
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        return s.to_string();
    }
    let keep_left = (max_chars - 1) / 2;
    let keep_right = max_chars - 1 - keep_left;
    let left: String = chars[..keep_left].iter().collect();
    let right: String = chars[chars.len() - keep_right..].iter().collect();
    format!("{left}…{right}")
}

/// Paints a smooth violet -> cyan circular progress arc around `center`.
pub fn paint_progress_ring(painter: &Painter, center: Pos2, radius: f32, frac: f32, stroke_w: f32) {
    painter.circle_stroke(center, radius, Stroke::new(stroke_w, theme::palette().hairline));
    let frac = frac.clamp(0.02, 1.0);
    let steps = ((frac * 36.0).ceil() as usize).max(4);
    let a0 = -FRAC_PI_2;
    let a1 = a0 + frac * TAU;
    for i in 0..steps {
        let t0 = i as f32 / steps as f32;
        let t1 = (i + 1) as f32 / steps as f32;
        let p0 = pos2(
            center.x + radius * (a0 + (a1 - a0) * t0).cos(),
            center.y + radius * (a0 + (a1 - a0) * t0).sin(),
        );
        let p1 = pos2(
            center.x + radius * (a0 + (a1 - a0) * t1).cos(),
            center.y + radius * (a0 + (a1 - a0) * t1).sin(),
        );
        let col = theme::lerp_color(theme::AI, theme::AI_2, (t0 + t1) * 0.5);
        painter.line_segment([p0, p1], Stroke::new(stroke_w, col));
    }
}

/// Paints a horizontal gradient progress bar.
pub fn paint_ai_gradient_bar(painter: &Painter, rect: Rect, frac: f32) {
    painter.rect_filled(rect, CornerRadius::ZERO, theme::palette().track_rail);
    let w = rect.width() * frac.clamp(0.0, 1.0);
    if w <= 1.0 {
        return;
    }
    let fill = Rect::from_min_max(rect.min, pos2(rect.left() + w, rect.bottom()));
    let mut mesh = eframe::epaint::Mesh::default();
    mesh.colored_vertex(fill.left_top(), theme::AI);
    mesh.colored_vertex(fill.right_top(), theme::AI_2);
    mesh.colored_vertex(fill.right_bottom(), theme::AI_2);
    mesh.colored_vertex(fill.left_bottom(), theme::AI);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// Clean card wrapper for Settings / Info sections.
pub fn section_card(ui: &mut egui::Ui, heading: &str, add_contents: impl FnOnce(&mut egui::Ui)) {
    let p = theme::palette();
    theme::card_frame().show(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            if !heading.is_empty() {
                ui.label(
                    RichText::new(heading)
                        .font(theme::font_semibold(13.5))
                        .color(p.text_hi),
                );
                ui.add_space(10.0);
            }
            add_contents(ui);
        });
    });
}

/// Crisp full-width hairline separator with balanced vertical padding.
pub fn row_divider(ui: &mut egui::Ui) {
    ui.add_space(10.0);
    let avail = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(avail, 1.0), Sense::hover());
    ui.painter().line_segment(
        [pos2(rect.left(), rect.center().y), pos2(rect.right(), rect.center().y)],
        Stroke::new(1.0, theme::palette().hairline),
    );
    ui.add_space(10.0);
}

/// Responsive inline setting row: wrapped text left, compact control aligned right.
/// Automatically falls back to `setting_row_stacked` if width is too tight for both.
pub fn setting_row_inline(
    ui: &mut egui::Ui,
    title: &str,
    caption: &str,
    right_reserve_w: f32,
    right_ctrl: impl FnOnce(&mut egui::Ui),
) {
    let avail_w = ui.available_width();
    if avail_w < right_reserve_w + 145.0 {
        setting_row_stacked(ui, title, caption, right_ctrl);
        return;
    }

    let p = theme::palette();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let left_w = (avail_w - right_reserve_w - 12.0).max(120.0);
        let left_resp = ui.vertical(|ui| {
            ui.set_width(left_w);
            ui.add(
                egui::Label::new(
                    RichText::new(title)
                        .font(theme::font_medium(13.0))
                        .color(p.text_hi),
                )
                .wrap(),
            );
            if !caption.is_empty() {
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(caption)
                            .font(egui::FontId::proportional(11.5))
                            .color(p.text_mid),
                    )
                    .wrap(),
                );
            }
        });
        let row_h = left_resp.response.rect.height().max(30.0);
        ui.allocate_ui_with_layout(
            vec2(right_reserve_w, row_h),
            egui::Layout::right_to_left(egui::Align::Center),
            right_ctrl,
        );
    });
}

/// Stacked setting row: wrapped title + caption above, full-width control below.
pub fn setting_row_stacked(
    ui: &mut egui::Ui,
    title: &str,
    caption: &str,
    ctrl: impl FnOnce(&mut egui::Ui),
) {
    let p = theme::palette();
    ui.vertical(|ui| {
        ui.set_width(ui.available_width());
        ui.add(
            egui::Label::new(
                RichText::new(title)
                    .font(theme::font_medium(13.0))
                    .color(p.text_hi),
            )
            .wrap(),
        );
        if !caption.is_empty() {
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new(caption)
                        .font(egui::FontId::proportional(11.5))
                        .color(p.text_mid),
                )
                .wrap(),
            );
        }
        ui.add_space(10.0);
        ctrl(ui);
    });
}

/// Custom rounded studio horizontal slider with crisp white thumb & monospace badge.
pub fn studio_slider(
    ui: &mut egui::Ui,
    id_salt: &str,
    value: &mut f32,
    min: f32,
    max: f32,
    badge: &str,
) -> bool {
    let p = theme::palette();
    let span = (max - min).max(1e-5);
    let mut changed = false;

    ui.horizontal(|ui| {
        let badge_w = if badge.is_empty() { 0.0 } else { 52.0 };
        let track_w = (ui.available_width() - badge_w - if badge_w > 0.0 { 10.0 } else { 0.0 })
            .max(100.0);
        let (hit, resp) = ui.allocate_exact_size(vec2(track_w, 26.0), Sense::click_and_drag());
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        let r_inner = hit.shrink2(vec2(7.0, 0.0));
        if (resp.clicked() || resp.dragged()) && r_inner.width() > 2.0 {
            if let Some(pos) = resp.interact_pointer_pos() {
                let frac = ((pos.x - r_inner.left()) / r_inner.width()).clamp(0.0, 1.0);
                let new_v = min + frac * span;
                if (new_v - *value).abs() > 1e-4 {
                    *value = new_v;
                    changed = true;
                }
            }
        }

        let active = resp.hovered() || resp.dragged();
        let anim = ui
            .ctx()
            .animate_bool_with_time(ui.scope_id().with(id_salt), active, 0.10);
        let rail_h = egui::lerp(5.0..=6.5, anim);
        let rail_r = CornerRadius::same((rail_h * 0.5).ceil() as u8);
        let rail_rect = Rect::from_center_size(r_inner.center(), vec2(r_inner.width(), rail_h));
        ui.painter().rect_filled(rail_rect, rail_r, p.track_rail);

        let frac = ((*value - min) / span).clamp(0.0, 1.0);
        let kx = rail_rect.left() + rail_rect.width() * frac;
        if frac > 0.002 {
            let fill_rect = Rect::from_min_max(rail_rect.min, pos2(kx, rail_rect.bottom()));
            ui.painter().rect_filled(fill_rect, rail_r, p.accent);
        }

        let kr = egui::lerp(6.5..=8.0, anim);
        let c = pos2(kx, rail_rect.center().y);
        ui.painter().circle_filled(c, kr + 1.5, Color32::from_black_alpha(64));
        ui.painter().circle(
            c,
            kr,
            Color32::WHITE,
            Stroke::new(1.0, Color32::from_black_alpha(40)),
        );

        if !badge.is_empty() {
            mono_badge(ui, badge, p.surface_2, p.text_hi);
        }
    });

    changed
}

/// Renders a mono badge chip.
pub fn mono_badge(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, theme::palette().hairline))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).font(theme::font_mono(11.5)).color(fg));
        });
}
