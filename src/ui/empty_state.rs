//! Studio empty state with centered mark, dashed drop zone & keyboard keycaps.

use std::path::Path;

use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, CursorIcon, Rect, RichText, Sense, Shape, Stroke,
};

use crate::i18n::Texts;
use crate::theme::{self, Icon};
use crate::ui::widgets::keycap;

pub struct EmptyStateActions {
    pub open_folder: bool,
    pub open_file: bool,
    pub clear_filters: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn render_empty_state(
    ui: &mut egui::Ui,
    rect: Rect,
    t: &Texts,
    scanning: bool,
    has_dir: Option<&Path>,
    has_any_items: bool,
) -> EmptyStateActions {
    let mut act = EmptyStateActions {
        open_folder: false,
        open_file: false,
        clear_filters: false,
    };

    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.centered_and_justified(|ui| {
            let box_w = (rect.width() - 48.0).clamp(280.0, 520.0);
            let box_h = 310.0;
            let (drop_rect, _) = ui.allocate_exact_size(vec2(box_w, box_h), Sense::hover());

            // Subtle dashed drop-zone rounded rectangle.
            if !scanning && has_dir.is_none() {
                let cr = 18.0;
                let r = drop_rect;
                let pts = rounded_rect_outline(r, cr);
                ui.painter().add(Shape::dashed_line(
                    &pts,
                    Stroke::new(1.2, theme::HAIRLINE_STRONG),
                    7.0,
                    6.0,
                ));
            }

            ui.scope_builder(egui::UiBuilder::new().max_rect(drop_rect), |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(34.0);

                    // Soft radial accent glow behind a 72 px studio icon badge.
                    let (mark_r, _) = ui.allocate_exact_size(vec2(72.0, 72.0), Sense::hover());
                    ui.painter().circle_filled(
                        mark_r.center(),
                        46.0,
                        Color32::from_rgba_unmultiplied(theme::ACCENT.r(), theme::ACCENT.g(), theme::ACCENT.b(), 20),
                    );
                    ui.painter().rect_filled(
                        mark_r,
                        CornerRadius::same(18),
                        theme::SURFACE_2,
                    );
                    theme::paint_icon(
                        ui.painter(),
                        mark_r.shrink(18.0),
                        Icon::Slideshow,
                        theme::ACCENT_HOVER,
                    );

                    ui.add_space(18.0);
                    if scanning {
                        ui.label(
                            RichText::new(t.scanning_folder)
                                .font(theme::font_semibold(18.0))
                                .color(theme::TEXT_HI),
                        );
                    } else if has_dir.is_some() && has_any_items {
                        ui.label(
                            RichText::new(t.no_filter_matches)
                                .font(theme::font_semibold(16.0))
                                .color(theme::TEXT_HI),
                        );
                        ui.add_space(14.0);
                        if primary_button(ui, t.clear_filters_btn).clicked() {
                            act.clear_filters = true;
                        }
                    } else if let Some(dir) = has_dir {
                        ui.label(
                            RichText::new(t.no_media_found_prefix)
                                .font(theme::font_semibold(16.0))
                                .color(theme::TEXT_HI),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(dir.display().to_string())
                                .font(theme::font_mono(11.5))
                                .color(theme::TEXT_MID),
                        );
                        ui.add_space(16.0);
                        if primary_button(ui, t.open_another_folder_btn).clicked() {
                            act.open_folder = true;
                        }
                    } else {
                        ui.label(
                            RichText::new(t.empty_headline)
                                .font(theme::font_semibold(22.0))
                                .color(theme::TEXT_HI),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(t.tagline)
                                .font(egui::FontId::proportional(13.0))
                                .color(theme::TEXT_MID),
                        );
                        ui.add_space(20.0);

                        ui.horizontal(|ui| {
                            let avail = ui.available_width();
                            ui.add_space(((avail - 245.0) * 0.5).max(0.0));
                            if primary_button(ui, t.open_folder_ellipsis).clicked() {
                                act.open_folder = true;
                            }
                            ui.add_space(8.0);
                            if ghost_button(ui, t.open_file_ellipsis).clicked() {
                                act.open_file = true;
                            }
                        });

                        ui.add_space(18.0);
                        ui.horizontal(|ui| {
                            let avail = ui.available_width();
                            ui.add_space(((avail - 230.0) * 0.5).max(0.0));
                            keycap(ui, "Ctrl O");
                            ui.label(RichText::new("·").color(theme::TEXT_LO));
                            keycap(ui, "Ctrl ⇧ O");
                            ui.label(
                                RichText::new(format!("· {}", t.drop_hint))
                                    .font(egui::FontId::proportional(11.5))
                                    .color(theme::TEXT_LO),
                            );
                        });
                    }
                });
            });
        });
    });

    act
}

fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let font = theme::font_semibold(13.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, Color32::WHITE);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 28.0, 36.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let bg = if resp.is_pointer_button_down_on() {
        theme::ACCENT_PRESSED
    } else if resp.hovered() {
        theme::ACCENT_HOVER
    } else {
        theme::ACCENT
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(9), bg);
    ui.painter().galley(
        pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        Color32::WHITE,
    );
    resp
}

fn ghost_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let font = theme::font_medium(13.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, theme::TEXT_HI);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 24.0, 36.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let bg = if resp.hovered() {
        theme::SURFACE_3
    } else {
        theme::SURFACE_2
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(9),
        bg,
        Stroke::new(1.0, theme::HAIRLINE_STRONG),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(
        pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        theme::TEXT_HI,
    );
    resp
}

fn rounded_rect_outline(r: Rect, cr: f32) -> Vec<egui::Pos2> {
    let mut pts = Vec::with_capacity(40);
    let corners = [
        (pos2(r.right() - cr, r.top() + cr), -std::f32::consts::FRAC_PI_2, 0.0),
        (pos2(r.right() - cr, r.bottom() - cr), 0.0, std::f32::consts::FRAC_PI_2),
        (
            pos2(r.left() + cr, r.bottom() - cr),
            std::f32::consts::FRAC_PI_2,
            std::f32::consts::PI,
        ),
        (
            pos2(r.left() + cr, r.top() + cr),
            std::f32::consts::PI,
            std::f32::consts::PI + std::f32::consts::FRAC_PI_2,
        ),
    ];
    for (c, a0, a1) in corners {
        for i in 0..=6 {
            let a = a0 + (a1 - a0) * (i as f32 / 6.0);
            pts.push(pos2(c.x + cr * a.cos(), c.y + cr * a.sin()));
        }
    }
    if let Some(&first) = pts.first() {
        pts.push(first);
    }
    pts
}
