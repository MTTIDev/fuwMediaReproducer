//! First-run Windows default media viewer installation & setup popup.

use eframe::egui::{
    self, pos2, vec2, Align, Color32, CornerRadius, CursorIcon, Id, Layout, Margin, Modal, Rect,
    RichText, Sense, Stroke, UiBuilder, Vec2,
};

use crate::i18n::Texts;
use crate::theme::{self, Icon};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupModalState {
    Prompt,
    Done {
        formats: usize,
        auto_defaults: usize,
    },
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupModalAction {
    None,
    InstallAndRegister,
    Dismiss,
    CloseDone,
}

#[derive(Debug, Clone, Copy)]
pub struct SetupModalLayoutMetrics {
    pub modal_rect: Rect,
    pub content_rect: Rect,
    pub primary_btn_rect: Option<Rect>,
    pub secondary_btn_rect: Option<Rect>,
}

pub struct SetupModalResult {
    pub action: SetupModalAction,
    pub layout: Option<SetupModalLayoutMetrics>,
}

impl Default for SetupModalResult {
    fn default() -> Self {
        Self {
            action: SetupModalAction::None,
            layout: None,
        }
    }
}

pub fn render_setup_modal(
    ctx: &egui::Context,
    open: &mut bool,
    state: &SetupModalState,
    t: &Texts,
) -> SetupModalResult {
    let mut res = SetupModalResult::default();
    if !*open {
        return res;
    }

    let p = theme::palette();
    let screen = ctx.viewport_rect();
    let compact = screen.height() < 560.0;
    let max_w = (screen.width() - 36.0).max(360.0);
    let modal_w = (screen.width() - 48.0).clamp(400.0_f32.min(max_w), 496.0_f32.min(max_w));
    let pad_x = 22.0_f32;
    let pad_y: i8 = if compact { 14 } else { 18 };
    let inner_w = (modal_w - pad_x * 2.0 - 4.0).max(300.0);

    let mut content_rect = Rect::NOTHING;
    let mut primary_btn_rect = None;
    let mut secondary_btn_rect = None;

    let m_resp = Modal::new(Id::unique("studio_setup_modal"))
        .backdrop_color(p.backdrop)
        .frame(theme::modal_frame())
        .show(ctx, |ui| {
            let frame_resp = egui::Frame::new()
                .inner_margin(Margin::symmetric(pad_x as i8, pad_y))
                .show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, if compact { 4.0 } else { 6.0 });

                        // Centered Crystal Shutter app icon with top-right close button
                        let icon_sz = if compact { 48.0 } else { 56.0 };
                        let (icon_row_r, _) =
                            ui.allocate_exact_size(vec2(inner_w, icon_sz), Sense::hover());
                        let cr = Rect::from_min_size(pos2(icon_row_r.right() - 26.0, icon_row_r.top()), vec2(26.0, 26.0));
                        let cresp = ui.interact(cr, Id::unique("setup_modal_close_btn"), Sense::click());
                        if cresp.hovered() {
                            ctx.set_cursor_icon(CursorIcon::PointingHand);
                            ui.painter().rect_filled(cr, CornerRadius::same(6), p.hover);
                        }
                        theme::paint_icon(
                            ui.painter(),
                            cr.shrink(6.0),
                            Icon::Close,
                            if cresp.hovered() { p.text_hi } else { p.text_mid },
                        );
                        if cresp.clicked() {
                            res.action = match state {
                                SetupModalState::Done { .. } => SetupModalAction::CloseDone,
                                _ => SetupModalAction::Dismiss,
                            };
                        }
                        let icon_r = Rect::from_center_size(icon_row_r.center(), Vec2::splat(icon_sz));
                        ui.painter().circle_filled(
                            icon_r.center(),
                            icon_sz * 0.64,
                            Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 28),
                        );
                        theme::paint_app_icon(ui, icon_r);

                        ui.add_space(if compact { 2.0 } else { 6.0 });
                        ui.scope_builder(
                            UiBuilder::new().layout(Layout::top_down(Align::Center)),
                            |ui| {
                                ui.set_width(inner_w);
                                let headline = match state {
                                    SetupModalState::Done { .. } => t.setup_done_title,
                                    _ => t.setup_title,
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(headline)
                                            .font(theme::font_semibold(17.0))
                                            .color(p.text_hi),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(2.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(t.setup_subtitle)
                                            .font(egui::FontId::proportional(12.0))
                                            .color(p.text_mid),
                                    )
                                    .wrap(),
                                );
                            },
                        );

                        ui.add_space(if compact { 4.0 } else { 8.0 });
                        let card_inner_w = (inner_w - 34.0).max(220.0);
                        egui::Frame::new()
                            .fill(p.card_fill)
                            .stroke(Stroke::new(1.0, p.hairline))
                            .corner_radius(CornerRadius::same(theme::R_CARD))
                            .inner_margin(Margin::symmetric(16, if compact { 11 } else { 14 }))
                            .show(ui, |ui| {
                                ui.vertical(|ui| {
                                    ui.set_width(card_inner_w);
                                    let bullet_icons = [Icon::Download, Icon::Gallery, Icon::Shield];
                                    for (idx, (title, desc)) in t.setup_bullets.iter().enumerate() {
                                        if idx > 0 {
                                            ui.add_space(if compact { 5.0 } else { 7.0 });
                                        }
                                        ui.horizontal_top(|ui| {
                                            ui.spacing_mut().item_spacing.x = 10.0;
                                            let (ir, _) = ui
                                                .allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                                            ui.painter().rect_filled(
                                                ir,
                                                CornerRadius::same(6),
                                                p.accent_tint,
                                            );
                                            theme::paint_icon(
                                                ui.painter(),
                                                ir.shrink(4.0),
                                                bullet_icons[idx],
                                                if p.is_dark { p.accent_hover } else { p.accent },
                                            );
                                            let text_w = (card_inner_w - 32.0).max(140.0);
                                            ui.vertical(|ui| {
                                                ui.set_width(text_w);
                                                ui.spacing_mut().item_spacing.y = 1.0;
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(*title)
                                                            .font(theme::font_semibold(12.5))
                                                            .color(p.text_hi),
                                                    )
                                                    .wrap(),
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(*desc)
                                                            .font(egui::FontId::proportional(11.5))
                                                            .color(p.text_mid),
                                                    )
                                                    .wrap(),
                                                );
                                            });
                                        });
                                    }
                                });
                            });

                        ui.add_space(if compact { 4.0 } else { 8.0 });
                        match state {
                            SetupModalState::Prompt => {
                                egui::Frame::new()
                                    .fill(p.surface_2)
                                    .stroke(Stroke::new(1.0, p.hairline))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::symmetric(12, if compact { 6 } else { 8 }))
                                    .show(ui, |ui| {
                                        ui.set_width((inner_w - 26.0).max(160.0));
                                        ui.horizontal_top(|ui| {
                                            ui.spacing_mut().item_spacing.x = 8.0;
                                            let (ir, _) = ui.allocate_exact_size(
                                                vec2(15.0, 15.0),
                                                Sense::hover(),
                                            );
                                            theme::paint_icon(
                                                ui.painter(),
                                                ir,
                                                Icon::Info,
                                                p.text_mid,
                                            );
                                            ui.vertical(|ui| {
                                                ui.set_width(ui.available_width().max(120.0));
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(t.setup_win_hint)
                                                            .font(egui::FontId::proportional(11.5))
                                                            .color(p.text_mid),
                                                    )
                                                    .wrap(),
                                                );
                                            });
                                        });
                                    });
                            }
                            SetupModalState::Done {
                                formats,
                                auto_defaults,
                            } => {
                                let msg = if *auto_defaults > 0 {
                                    format!(
                                        "{formats}{} (+{auto_defaults} auto)",
                                        t.setup_done_summary_suffix
                                    )
                                } else {
                                    format!("{formats}{}", t.setup_done_summary_suffix)
                                };
                                egui::Frame::new()
                                    .fill(Color32::from_rgba_unmultiplied(
                                        p.success.r(),
                                        p.success.g(),
                                        p.success.b(),
                                        26,
                                    ))
                                    .stroke(Stroke::new(1.0, p.success))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::symmetric(12, if compact { 6 } else { 8 }))
                                    .show(ui, |ui| {
                                        ui.set_width((inner_w - 26.0).max(160.0));
                                        ui.horizontal_top(|ui| {
                                            ui.spacing_mut().item_spacing.x = 8.0;
                                            let (ir, _) = ui.allocate_exact_size(
                                                vec2(15.0, 15.0),
                                                Sense::hover(),
                                            );
                                            theme::paint_icon(
                                                ui.painter(),
                                                ir,
                                                Icon::Check,
                                                p.success,
                                            );
                                            ui.vertical(|ui| {
                                                ui.set_width(ui.available_width().max(120.0));
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(msg)
                                                            .font(egui::FontId::proportional(11.5))
                                                            .color(p.text_hi),
                                                    )
                                                    .wrap(),
                                                );
                                            });
                                        });
                                    });
                            }
                            SetupModalState::Error(err) => {
                                egui::Frame::new()
                                    .fill(Color32::from_rgba_unmultiplied(
                                        p.danger.r(),
                                        p.danger.g(),
                                        p.danger.b(),
                                        28,
                                    ))
                                    .stroke(Stroke::new(1.0, p.danger))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::symmetric(12, if compact { 6 } else { 8 }))
                                    .show(ui, |ui| {
                                        ui.set_width((inner_w - 26.0).max(160.0));
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!(
                                                    "{} {err}",
                                                    t.setup_error_prefix
                                                ))
                                                .font(egui::FontId::proportional(11.5))
                                                .color(p.danger),
                                            )
                                            .wrap(),
                                        );
                                    });
                            }
                        }

                        ui.add_space(if compact { 6.0 } else { 12.0 });
                        ui.horizontal(|ui| {
                            ui.set_width(inner_w);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                match state {
                                    SetupModalState::Done { .. } => {
                                        let btn = paint_primary_cta(ui, t.setup_start_btn);
                                        primary_btn_rect = Some(btn.rect);
                                        if btn.clicked() {
                                            res.action = SetupModalAction::CloseDone;
                                        }
                                    }
                                    SetupModalState::Prompt | SetupModalState::Error(_) => {
                                        let primary_lbl = if matches!(state, SetupModalState::Error(_))
                                        {
                                            t.setup_retry_btn
                                        } else {
                                            t.setup_install_btn
                                        };
                                        let p_btn = paint_primary_cta(ui, primary_lbl);
                                        primary_btn_rect = Some(p_btn.rect);
                                        if p_btn.clicked() {
                                            res.action = SetupModalAction::InstallAndRegister;
                                        }
                                        let s_btn = paint_secondary_btn(ui, t.setup_not_now_btn);
                                        secondary_btn_rect = Some(s_btn.rect);
                                        if s_btn.clicked() {
                                            res.action = SetupModalAction::Dismiss;
                                        }
                                    }
                                }
                            });
                        });
                    });
                });
            content_rect = frame_resp.response.rect;
        });

    if m_resp.should_close() && res.action == SetupModalAction::None {
        res.action = match state {
            SetupModalState::Done { .. } => SetupModalAction::CloseDone,
            _ => SetupModalAction::Dismiss,
        };
    }

    res.layout = Some(SetupModalLayoutMetrics {
        modal_rect: m_resp.response.rect,
        content_rect,
        primary_btn_rect,
        secondary_btn_rect,
    });
    res
}

fn paint_primary_cta(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let p = theme::palette();
    let font = theme::font_semibold(13.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, Color32::WHITE);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 28.0, 34.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let bg = if resp.is_pointer_button_down_on() {
        p.accent_pressed
    } else if resp.hovered() {
        p.accent_hover
    } else {
        p.accent
    };
    ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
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

fn paint_secondary_btn(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let p = theme::palette();
    let font = theme::font_medium(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, p.text_hi);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 24.0, 34.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let bg = if resp.is_pointer_button_down_on() {
        p.pressed
    } else if resp.hovered() {
        p.surface_3
    } else {
        p.surface_2
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(8),
        bg,
        Stroke::new(1.0, p.hairline_strong),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(
        pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        if resp.hovered() { p.text_hi } else { p.text_mid },
    );
    resp
}
