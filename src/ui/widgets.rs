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
    icon_button_colored(ui, icon, tooltip, active, theme::ACCENT, vec2(32.0, 32.0), 18.0)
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
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let bg = if active {
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 44)
        } else if resp.is_pointer_button_down_on() {
            theme::PRESSED
        } else if resp.hovered() {
            theme::HOVER
        } else {
            Color32::TRANSPARENT
        };
        let fg = if !ui.is_enabled() {
            theme::TEXT_DISABLED
        } else if active {
            accent
        } else if resp.hovered() {
            theme::TEXT_HI
        } else {
            theme::TEXT_MID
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
    let font = theme::font_medium(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, theme::TEXT_HI);
    let size = vec2(galley.size().x + 20.0, 26.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let bg = if active {
            theme::ACCENT_TINT
        } else if resp.hovered() {
            theme::HOVER
        } else {
            theme::SURFACE_2
        };
        let stroke = if active {
            Stroke::new(1.0, theme::ACCENT_RING)
        } else {
            Stroke::new(1.0, theme::HAIRLINE)
        };
        let fg = if active { theme::ACCENT_HOVER } else { theme::TEXT_MID };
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

/// Animated 36×20 toggle switch replacing stock checkboxes in Settings.
pub fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> Response {
    let size = vec2(36.0, 20.0);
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
        let bg = theme::lerp_color(theme::SURFACE_3, theme::ACCENT, t);
        let border = theme::lerp_color(theme::HAIRLINE_STRONG, theme::ACCENT_HOVER, t);
        ui.painter().rect(
            rect,
            CornerRadius::same(10),
            bg,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        let r = 7.0;
        let x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, t);
        ui.painter()
            .circle_filled(pos2(x, rect.center().y), r, theme::TEXT_HI);
    }
    resp
}

/// Animated horizontal segmented control pill (`28 px` tall).
pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id_salt: &str,
    value: &mut T,
    items: &[(T, &str)],
) -> bool {
    let mut changed = false;
    let h = 28.0;
    let font = theme::font_medium(12.0);
    let galleys: Vec<_> = items
        .iter()
        .map(|(_, lbl)| {
            ui.painter()
                .layout_no_wrap((*lbl).to_string(), font.clone(), theme::TEXT_HI)
        })
        .collect();
    let mut widths = Vec::with_capacity(items.len());
    let mut total_w = 6.0;
    for g in &galleys {
        let w = (g.size().x + 20.0).max(52.0);
        widths.push(w);
        total_w += w;
    }

    let (outer, _) = ui.allocate_exact_size(vec2(total_w, h), Sense::hover());
    if ui.is_rect_visible(outer) {
        ui.painter().rect(
            outer,
            CornerRadius::same(9),
            theme::SURFACE_1,
            Stroke::new(1.0, theme::HAIRLINE),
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
            theme::SURFACE_3,
            Stroke::new(1.0, theme::HAIRLINE_STRONG),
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
                theme::TEXT_HI
            } else {
                theme::TEXT_MID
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

/// Keyboard keycap chip for shortcut hints and Settings.
pub fn keycap(ui: &mut egui::Ui, text: &str) {
    let font = theme::font_mono(11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font, theme::TEXT_HI);
    let w = (galley.size().x + 12.0).max(24.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            CornerRadius::same(5),
            theme::SURFACE_3,
            Stroke::new(1.0, theme::HAIRLINE_STRONG),
            StrokeKind::Inside,
        );
        ui.painter().galley(
            pos2(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            theme::TEXT_HI,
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
    painter.circle_stroke(center, radius, Stroke::new(stroke_w, theme::HAIRLINE));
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

/// Paints a horizontal AI gradient bar (violet `#A78BFA` -> cyan `#38BDF8`).
pub fn paint_ai_gradient_bar(painter: &Painter, rect: Rect, frac: f32) {
    painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_white_alpha(24));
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
    theme::card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        if !heading.is_empty() {
            ui.label(
                RichText::new(heading)
                    .font(theme::font_semibold(14.0))
                    .color(theme::TEXT_HI),
            );
            ui.add_space(6.0);
        }
        add_contents(ui);
    });
}

/// Standard >= 52 px setting row: title + caption help left, control right.
pub fn setting_row(
    ui: &mut egui::Ui,
    title: &str,
    caption: &str,
    right_ctrl: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        let total_w = ui.available_width();
        let left_w = (total_w * 0.62).max(160.0);
        ui.allocate_ui_with_layout(
            vec2(left_w, 42.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.label(
                    RichText::new(title)
                        .font(theme::font_medium(13.0))
                        .color(theme::TEXT_HI),
                );
                if !caption.is_empty() {
                    ui.label(
                        RichText::new(caption)
                            .font(egui::FontId::proportional(11.5))
                            .color(theme::TEXT_MID),
                    );
                }
            },
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right_ctrl);
    });
}

/// Renders a mono badge chip.
pub fn mono_badge(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, theme::HAIRLINE))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).font(theme::font_mono(11.0)).color(fg));
        });
}
